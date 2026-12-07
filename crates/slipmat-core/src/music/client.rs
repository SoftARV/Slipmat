// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Thin async wrapper over `api.music.apple.com`.
//!
//! Both tokens come from the sidecar (CLAUDE.md rule 7) — the developer token
//! as a bearer, the Music User Token in `Music-User-Token`. Neither is ever
//! logged or persisted to the config file.
//!
//! M5 fills in the library and catalog calls. What exists now is the client
//! itself plus the error diagnosis, because "errors name the fix" is easier to
//! honour if it's there from the first request rather than retrofitted.

use anyhow::{Context, Result};
use reqwest::{Client as HttpClient, StatusCode};
use std::collections::HashMap;

use serde::Deserialize;

use super::types::{
    Album, AlbumAttributes, AlbumResource, Artist, ArtistAttributes, ArtistResource,
    LibraryArtistResource, Playlist, PlaylistAttributes, RelationshipData, RelationshipRef,
    Resource, Response, SongAttributes, SongContainers, Track,
};

/// What a catalog search turned up. Apple returns each kind in its own array;
/// this keeps them apart rather than flattening, because the UI shows them as
/// different things.
#[derive(Debug, Default)]
pub struct SearchResults {
    pub songs: Vec<Track>,
    pub albums: Vec<Album>,
    pub artists: Vec<Artist>,
    pub playlists: Vec<Playlist>,
}

const API_BASE: &str = "https://api.music.apple.com/v1";
/// The host `music.apple.com` itself asks for lyrics. The token is the same
/// one; the public API host does not serve every endpoint the web player uses.
const AMP_BASE: &str = "https://amp-api.music.apple.com/v1";
/// The origin the harvested developer token is minted for — see `get()`.
const WEB_ORIGIN: &str = "https://music.apple.com";
const WEB_REFERER: &str = "https://music.apple.com/";
/// A playlist long enough to hit this is a playlist nobody scrolls. Bounded so
/// one enormous one cannot spin through fifty requests.
const PLAYLIST_MAX: usize = 1_000;

/// Apple's hard cap for a library page. Asking for more is silently clamped.
const LIBRARY_PAGE: usize = 100;
/// How many library pages to fetch at once. The pages are independent, so
/// fetching them serially spent most of the load waiting on round trips.
const LIBRARY_CONCURRENCY: usize = 6;

/// Clone is cheap: `reqwest::Client` is an `Arc` internally, and the tokens are
/// small strings. Cloning per concurrent page keeps the connection pool shared.
#[derive(Clone)]
pub struct Client {
    http: HttpClient,
    developer_token: String,
    music_user_token: Option<String>,
    storefront: String,
}

/// Failures the UI has a distinct response to. Anything else is a toast.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("not signed in to Apple Music")]
    Unauthorized,
    /// 401 while holding a live user token — the request was rejected, not the
    /// session. In practice: a missing/wrong `Origin`, or a rotated token.
    #[error("Apple Music rejected the request (401) despite a valid session")]
    Rejected,
    #[error("no active Apple Music subscription")]
    Forbidden,
    #[error("not found")]
    NotFound,
    #[error("offline — check your connection")]
    Offline,
    #[error("Apple Music error ({0})")]
    Other(StatusCode),
}

impl Client {
    pub fn new(
        developer_token: String,
        music_user_token: Option<String>,
        storefront: String,
    ) -> Self {
        Self {
            http: HttpClient::new(),
            developer_token,
            music_user_token,
            storefront,
        }
    }

    pub fn storefront(&self) -> &str {
        &self.storefront
    }

    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.get_at(API_BASE, path)
    }

    fn get_at(&self, base: &str, path: &str) -> reqwest::RequestBuilder {
        let req = self
            .http
            .get(format!("{base}{path}"))
            .bearer_auth(&self.developer_token)
            // The harvested developer token is ORIGIN-LOCKED. Its JWT payload
            // carries `"root_https_origin": ["apple.com"]`, and the API
            // enforces it: without these two headers every request comes back
            // 401 even with a perfectly valid token and user token. A browser
            // sets them automatically, which is why this only bites a native
            // client. Do not remove them.
            .header("Origin", WEB_ORIGIN)
            .header("Referer", WEB_REFERER);
        match &self.music_user_token {
            Some(t) => req.header("Music-User-Token", t.as_str()),
            None => req,
        }
    }

    /// GET, and once more after a pause if Apple answers 5xx. Its library
    /// endpoints fail now and then on a request that works a moment later, and
    /// an error page for that is worse than a short wait.
    async fn read(&self, base: &str, path: &str, what: &'static str) -> Result<reqwest::Response> {
        let send = || async {
            self.get_at(base, path)
                .send()
                .await
                .map_err(Self::transport_error)
                .context(what)
        };
        let mut res = send().await?;
        if res.status().is_server_error() {
            tracing::warn!(status = %res.status(), what, "server error; retrying once");
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            res = send().await?;
        }
        if !res.status().is_success() {
            return Err(self.explain(res).await);
        }
        Ok(res)
    }

    /// As [`Client::get`], for the endpoints that write. Same origin-locked
    /// headers — they are enforced on every method, not just reads — and the
    /// user token is not optional here: every write is on behalf of a person.
    fn post(&self, path: &str) -> reqwest::RequestBuilder {
        self.post_at(API_BASE, path)
    }

    fn post_at(&self, base: &str, path: &str) -> reqwest::RequestBuilder {
        let req = self
            .http
            .post(format!("{base}{path}"))
            .bearer_auth(&self.developer_token)
            .header("Origin", WEB_ORIGIN)
            .header("Referer", WEB_REFERER)
            // Apple rejects a POST with no body outright; an empty JSON object
            // is the smallest thing it accepts.
            .header("Content-Length", "0");
        match &self.music_user_token {
            Some(t) => req.header("Music-User-Token", t.as_str()),
            None => req,
        }
    }

    /// As [`Client::post`], for the one write that removes something.
    fn delete(&self, path: &str) -> reqwest::RequestBuilder {
        let req = self
            .http
            .delete(format!("{API_BASE}{path}"))
            .bearer_auth(&self.developer_token)
            .header("Origin", WEB_ORIGIN)
            .header("Referer", WEB_REFERER);
        match &self.music_user_token {
            Some(t) => req.header("Music-User-Token", t.as_str()),
            None => req,
        }
    }

    /// Map a response status to something the UI can act on.
    ///
    /// `signed_in` matters: a 401 while holding a live user token is not a
    /// sign-in problem, it is a rejected *request*. Telling someone to sign in
    /// again when they already are sends them in circles — which is exactly
    /// what the first version of this did.
    fn diagnose(status: StatusCode, signed_in: bool) -> ApiError {
        match status {
            StatusCode::UNAUTHORIZED if signed_in => ApiError::Rejected,
            StatusCode::UNAUTHORIZED => ApiError::Unauthorized,
            StatusCode::FORBIDDEN => ApiError::Forbidden,
            StatusCode::NOT_FOUND => ApiError::NotFound,
            other => ApiError::Other(other),
        }
    }

    fn signed_in(&self) -> bool {
        self.music_user_token.is_some()
    }

    /// Turn a failed response into an error that carries Apple's own words.
    ///
    /// Apple returns a JSON body like
    /// `{"errors":[{"title":"Unauthorized","detail":"…"}]}`, and that detail is
    /// usually the difference between an hour of guessing and a one-line fix.
    /// The status alone is not enough — a bare 401 was what sent us chasing a
    /// sign-in problem that did not exist.
    async fn explain(&self, res: reqwest::Response) -> anyhow::Error {
        let status = res.status();
        let err = Self::diagnose(status, self.signed_in());
        match res.text().await {
            Ok(body) if !body.trim().is_empty() => {
                let mut detail = body.trim().replace('\n', " ");
                detail.truncate(400);
                tracing::warn!(%status, %detail, "apple music api error");
                anyhow::anyhow!("{err} — {detail}")
            }
            _ => {
                tracing::warn!(%status, "apple music api error with no body");
                err.into()
            }
        }
    }

    /// The user's whole saved-songs library.
    ///
    /// Apple caps a page at 100 and returns a `next` cursor, so this walks
    /// until the cursor runs out. `max` bounds it so a very large library
    /// cannot spin forever on a first run — the count is reported so the UI can
    /// say the list is partial rather than quietly truncating it.
    /// Fetches in **batches of concurrent pages** rather than one at a time.
    ///
    /// The pages are independent, so serial fetching spent the whole load
    /// waiting on round trips — six sequential requests for a 539-track
    /// library. Each round now issues `LIBRARY_CONCURRENCY` requests at once and
    /// stops as soon as a round comes back short, which is the same termination
    /// condition with far fewer waits.
    pub async fn all_library_songs(&self, max: usize) -> Result<Vec<Track>> {
        // `extend=inFavorites` is what puts the star on a row: it is listed in
        // `LibrarySongs.Attributes` but omitted from the response unless asked
        // for. Measured against a real library: 41 of 541 came back starred.
        //
        // `dateAdded` is **not** obtainable this way. It is not in that
        // dictionary and `extend` does not produce it — measured as 0 of 541 —
        // which is why there is no "Recently Added" sort. If a route to it
        // turns up, that is the sort to add back.
        let mut songs = self
            .all_library::<Resource<SongAttributes>, Track>("songs", "&extend=inFavorites", max)
            .await?;
        for song in &mut songs {
            song.in_library = true;
            // Its own id is the library id, so removal has what it needs
            // without a second request.
            song.library_id = Some(song.id.0.clone());
        }

        // Kept: this is how the `dateAdded` question got settled, and it is
        // how the next one will be.
        let starred = songs.iter().filter(|s| s.favorite).count();
        tracing::info!(total = songs.len(), starred, "library attributes present");

        Ok(songs)
    }

    /// Every album in the user's library.
    pub async fn all_library_albums(&self, max: usize) -> Result<Vec<Album>> {
        let mut albums = self
            .all_library::<Resource<AlbumAttributes>, Album>("albums", "", max)
            .await?;
        // Marked here rather than guessed from the id's shape later: these ids
        // only work against `/me/library/albums`, and the page that opens one
        // has to know which endpoint to ask.
        for album in &mut albums {
            album.library = true;
        }
        // The same counter that settled `dateAdded` for songs, asking it of
        // albums. Documented on `LibraryAlbums.Attributes` — and so was the
        // songs one, which arrived 0 times out of 541. A "Recently Added" sort
        // that silently orders by nothing is worse than not offering one.
        let dated = albums.iter().filter(|a| !a.date_added.is_empty()).count();
        let with_year = albums.iter().filter(|a| !a.year.is_empty()).count();
        tracing::info!(
            total = albums.len(),
            dated,
            with_year,
            "library album attributes present"
        );
        Ok(albums)
    }

    /// Every artist in the user's library.
    ///
    /// `include=catalog` is what gets the pictures. A library artist carries
    /// only a name — no artwork, no genres; the portrait the web player shows
    /// belongs to the *catalog* artist, and asking for it as a relationship
    /// costs no extra requests. If Apple ever stops honouring it the
    /// relationship comes back absent and the grid falls back to avatar
    /// placeholders, which is no worse than not having asked.
    pub async fn all_library_artists(&self, max: usize) -> Result<Vec<Artist>> {
        // `From<LibraryArtistResource>` already marks these as library-owned.
        self.all_library::<LibraryArtistResource, Artist>("artists", "&include=catalog", max)
            .await
    }

    /// Add catalog resources to the user's library.
    ///
    /// **202 Accepted with an empty body** is success, and Apple's own wording
    /// for it is "although the modification request was acceptable, it may not
    /// have completed". So this returning `Ok` means *accepted*, not *done* —
    /// nothing may call it and then claim the item is in the library.
    pub async fn add_to_library(&self, kind: &str, id: &str) -> Result<()> {
        self.accepted(
            self.post(&format!("/me/library?ids[{kind}]={id}")),
            "adding to library",
        )
        .await
    }

    /// Favourite a resource — the star, not the older love/dislike rating.
    pub async fn add_to_favorites(&self, kind: &str, id: &str) -> Result<()> {
        self.accepted(
            self.post(&format!("/me/favorites?ids[{kind}]={id}")),
            "favouriting",
        )
        .await
    }

    /// Make a library playlist, with `songs` (catalog ids) already in it.
    /// Apple answers with the new playlist, whose `p.…` id is returned.
    pub async fn create_playlist(&self, name: &str, songs: &[String]) -> Result<String> {
        let body = serde_json::json!({
            "attributes": { "name": name },
            "relationships": { "tracks": { "data": song_refs(songs) } },
        });
        let res = self
            .post_json("/me/library/playlists", &body)
            .send()
            .await
            .map_err(Self::transport_error)
            .context("creating playlist")?;
        if !res.status().is_success() {
            return Err(self.explain(res).await);
        }
        let parsed: Response<Resource<PlaylistAttributes>> =
            res.json().await.context("decoding the new playlist")?;
        parsed
            .data
            .into_iter()
            .next()
            .map(|p| p.id)
            .context("Apple made the playlist but did not say which")
    }

    /// Append songs (catalog ids) to a library playlist. 204, no body.
    pub async fn add_to_playlist(&self, playlist: &str, songs: &[String]) -> Result<()> {
        let body = serde_json::json!({ "data": song_refs(songs) });
        self.accepted(
            self.post_json(&format!("/me/library/playlists/{playlist}/tracks"), &body),
            "adding to playlist",
        )
        .await
    }

    /// As [`Client::post`], with a JSON body.
    fn post_json(&self, path: &str, body: &serde_json::Value) -> reqwest::RequestBuilder {
        let req = self
            .http
            .post(format!("{API_BASE}{path}"))
            .bearer_auth(&self.developer_token)
            .header("Origin", WEB_ORIGIN)
            .header("Referer", WEB_REFERER)
            .json(body);
        match &self.music_user_token {
            Some(t) => req.header("Music-User-Token", t.as_str()),
            None => req,
        }
    }

    // There is deliberately no `remove_from_favorites`.
    //
    // Apple documents "Add resource to favorites" and publishes no counterpart.
    // `DELETE /v1/me/favorites?ids[songs]=…` — the obvious REST inverse — was
    // tried against a real account and answered:
    //
    //   400 Insufficient Permissions
    //   'Favorites:DELETE:IdsQuery' entities require permissions that are not
    //   in the request
    //
    // The harvested web-player token does not carry that permission, and there
    // is no way to ask for it from here. So favouriting is **add-only** in
    // Slipmat, and the menu does not offer a removal it cannot perform.

    /// The shared POST-and-check for both. Neither returns a body worth
    /// parsing; what matters is that Apple accepted it.
    async fn accepted(&self, request: reqwest::RequestBuilder, what: &'static str) -> Result<()> {
        let res = request
            .send()
            .await
            .map_err(Self::transport_error)
            .context(what)?;

        if !res.status().is_success() {
            return Err(self.explain(res).await);
        }
        Ok(())
    }

    /// Every playlist in the user's library.
    pub async fn all_library_playlists(&self, max: usize) -> Result<Vec<Playlist>> {
        let mut playlists = self
            .all_library::<Resource<PlaylistAttributes>, Playlist>("playlists", "", max)
            .await?;
        for playlist in &mut playlists {
            playlist.library = true;
        }
        let dated = playlists
            .iter()
            .filter(|p| !p.date_added.is_empty())
            .count();
        let modified = playlists
            .iter()
            .filter(|p| !p.last_modified.is_empty())
            .count();
        // **Named, not just counted**, because a count answered the wrong
        // question: this is the *list* endpoint, and a page is built from
        // `/me/library/playlists/{id}` — a different request, which can carry
        // different attributes. The names are what let the two be compared.
        let with_art: Vec<&str> = playlists
            .iter()
            .filter(|p| p.artwork.is_some())
            .map(|p| p.name.as_str())
            .collect();
        let without_art: Vec<&str> = playlists
            .iter()
            .filter(|p| p.artwork.is_none())
            .map(|p| p.name.as_str())
            .collect();
        tracing::info!(
            total = playlists.len(),
            dated,
            modified,
            ?with_art,
            ?without_art,
            "library playlist attributes present"
        );
        Ok(playlists)
    }

    /// One library playlist, with its tracks.
    ///
    /// Two requests, unlike [`Client::library_album`]: `include=tracks` caps at
    /// 100 and playlists routinely run longer, so the tracks come from the
    /// relationship endpoint through the ordinary paginator. Silently showing
    /// the first 100 of a 400-track playlist is the kind of wrong answer that
    /// looks right.
    pub async fn library_playlist(&self, id: &str) -> Result<(Playlist, Vec<Track>)> {
        // **Overlapped.** A small details request in front of the track walk is
        // still a round trip of nothing on screen, and joining costs no tokio
        // feature `all_pages` does not already use below.
        let details = self.clone();
        let for_details = id.to_owned();
        let spawned =
            tokio::spawn(async move { details.library_playlist_details(&for_details).await });
        let tracks = self
            .all_library::<Resource<SongAttributes>, Track>(
                &format!("playlists/{id}/tracks"),
                "&extend=inFavorites",
                PLAYLIST_MAX,
            )
            .await?;
        let playlist = spawned.await.context("playlist details task panicked")??;
        Ok((playlist, tracks))
    }

    async fn library_playlist_details(&self, id: &str) -> Result<Playlist> {
        let mut playlist = self
            .playlist_details(&format!("/me/library/playlists/{id}"))
            .await?;
        playlist.library = true;
        Ok(playlist)
    }

    /// One playlist resource, from either id space — the caller supplies the
    /// path and owns the `library` flag, which is the rule everywhere else too.
    async fn playlist_details(&self, path: &str) -> Result<Playlist> {
        let res = self
            .get(path)
            .send()
            .await
            .map_err(Self::transport_error)
            .context("requesting playlist")?;

        if !res.status().is_success() {
            return Err(self.explain(res).await);
        }

        let parsed: Response<Resource<PlaylistAttributes>> =
            res.json().await.context("decoding playlist")?;
        let mut playlist: Playlist = parsed
            .data
            .into_iter()
            .next()
            .context("playlist not found")?
            .into();
        playlist.library = true;
        Ok(playlist)
    }

    /// Walk a `/me/library/{kind}` collection to its end, or to `max`.
    ///
    /// `kind` is interpolated straight into the path, so it can be a collection
    /// (`songs`) or a relationship (`playlists/p.123/tracks`). That is what
    /// gives playlist tracks real pagination rather than the 100 that
    /// `include=tracks` caps out at.
    async fn all_library<R, T>(
        &self,
        kind: &str,
        extra_query: &'static str,
        max: usize,
    ) -> Result<Vec<T>>
    where
        R: serde::de::DeserializeOwned + Send + 'static,
        T: From<R> + Send + 'static,
    {
        self.all_pages("/me/library", kind, extra_query, max).await
    }

    /// The paginator, over any collection that takes `limit` and `offset`.
    ///
    /// Generic over Apple's wire shape `R` and our type `T` because songs,
    /// albums, artists and playlists paginate identically — four copies of this
    /// loop would drift, and the concurrency and short-page logic below is the
    /// fiddly part worth having once.
    ///
    /// `base` is the endpoint root: `/me/library` or `/catalog/{storefront}`.
    /// It is a parameter rather than a constant because those are the two id
    /// spaces (see CLAUDE.md) and a path from one 404s against the other — so
    /// the caller, which knows which kind of id it holds, picks.
    async fn all_pages<R, T>(
        &self,
        base: &str,
        kind: &str,
        extra_query: &'static str,
        max: usize,
    ) -> Result<Vec<T>>
    where
        R: serde::de::DeserializeOwned + Send + 'static,
        T: From<R> + Send + 'static,
    {
        let mut all: Vec<T> = Vec::new();
        let mut offset = 0usize;

        while all.len() < max {
            let offsets: Vec<usize> = (0..LIBRARY_CONCURRENCY)
                .map(|i| offset + i * LIBRARY_PAGE)
                .collect();

            let mut tasks = tokio::task::JoinSet::new();
            for (slot, at) in offsets.iter().copied().enumerate() {
                let client = self.clone();
                // Cloned per task: `kind` may be a borrowed path built from an
                // id, and the tasks outlive this loop iteration.
                let kind = kind.to_owned();
                let base = base.to_owned();
                tasks.spawn(async move {
                    (
                        slot,
                        client.page::<R, T>(&base, &kind, extra_query, at).await,
                    )
                });
            }

            // Collect by slot so the library keeps Apple's ordering regardless
            // of which request finishes first.
            let mut pages: Vec<Option<Vec<T>>> = (0..LIBRARY_CONCURRENCY).map(|_| None).collect();
            while let Some(joined) = tasks.join_next().await {
                let (slot, page) = joined.context("library page task panicked")?;
                pages[slot] = Some(page?);
            }

            let mut round = 0usize;
            let mut short = false;
            for page in pages.into_iter().flatten() {
                round += page.len();
                if page.len() < LIBRARY_PAGE {
                    short = true;
                }
                all.extend(page);
            }

            // A short page anywhere in the round means we have reached the end.
            if short || round == 0 {
                break;
            }
            offset += round;
        }

        all.truncate(max);
        Ok(all)
    }

    async fn page<R, T>(
        &self,
        base: &str,
        kind: &str,
        extra_query: &str,
        offset: usize,
    ) -> Result<Vec<T>>
    where
        R: serde::de::DeserializeOwned,
        T: From<R>,
    {
        let res = self
            .get(&format!(
                "{base}/{kind}?limit={LIBRARY_PAGE}&offset={offset}{extra_query}"
            ))
            .send()
            .await
            .map_err(Self::transport_error)
            .with_context(|| format!("requesting {kind}"))?;

        // A **relationship** past its end 404s with "No related resources"
        // rather than returning an empty page, unlike a collection, which
        // returns `{"data": []}`. Since a round fires LIBRARY_CONCURRENCY
        // offsets at once, every playlist shorter than
        // LIBRARY_PAGE * LIBRARY_CONCURRENCY had five of its six requests come
        // back 404 and take the whole page down with them.
        //
        // Treat it as the empty page it means. The caller stops on a short
        // round anyway, so this cannot mask a real gap: offset 0 returning
        // nothing for a resource that exists is indistinguishable from a
        // resource with no tracks, and both should render as "no tracks".
        if res.status() == StatusCode::NOT_FOUND {
            tracing::debug!(kind, offset, "library page past the end");
            return Ok(Vec::new());
        }

        if !res.status().is_success() {
            return Err(self.explain(res).await);
        }

        let parsed: Response<R> = res
            .json()
            .await
            .with_context(|| format!("decoding {kind}"))?;
        Ok(parsed.data.into_iter().map(T::from).collect())
    }

    /// What was added to the library lately, newest first: **albums and
    /// playlists**, never songs. That is the shape of Apple's endpoint, not a
    /// choice — `dateAdded` does not exist per library song (see CLAUDE.md) —
    /// and it is the same list Apple Music's own "Recently Added" shows.
    pub async fn recently_added(&self) -> Result<Vec<crate::entry::Entry>> {
        // Apple's page for this endpoint is 25 at most; two is a screenful
        // of tiles and more than anyone scrolls a "recent" list for.
        const PAGE: usize = 25;
        let mut entries = Vec::new();
        for offset in [0, PAGE] {
            let res = self
                .get(&format!(
                    "/me/library/recently-added?limit={PAGE}&offset={offset}"
                ))
                .send()
                .await
                .map_err(Self::transport_error)
                .context("requesting recently added")?;
            if res.status() == StatusCode::NOT_FOUND {
                break;
            }
            if !res.status().is_success() {
                return Err(self.explain(res).await);
            }
            let body: serde_json::Value = res.json().await.context("decoding recently added")?;
            let items = body["data"].as_array().cloned().unwrap_or_default();
            let full = items.len() == PAGE;
            entries.extend(items.into_iter().filter_map(recent_entry));
            if !full {
                break;
            }
        }
        Ok(entries)
    }

    /// The storefront's name as Apple writes it — `Taiwan` for `tw`.
    pub async fn storefront_name(&self) -> Result<Option<String>> {
        let res = self
            .get(&format!("/storefronts/{}", urlencode(&self.storefront)))
            .send()
            .await
            .context("fetching the storefront")?;
        if !res.status().is_success() {
            return Err(self.explain(res).await);
        }
        let body: serde_json::Value = res.json().await.context("decoding the storefront")?;
        Ok(body["data"][0]["attributes"]["name"]
            .as_str()
            .map(str::to_owned))
    }

    /// A song's lyrics as Apple's TTML, or `None` when it has none.
    ///
    /// **Word-timed first.** `syllable-lyrics` times every word, which is what
    /// lets a client light a line up as it is sung; `lyrics` times only lines.
    /// Each is tried on the web player's own host and then the public one, and
    /// a refusal is not the end — the next combination may well answer. Every
    /// attempt is logged with its status: this is the one call whose failure
    /// is otherwise invisible, because LRCLIB quietly fills the gap.
    pub async fn lyrics(&self, catalog_id: &str) -> Result<Option<String>> {
        let mut last_err = None;
        for kind in ["syllable-lyrics", "lyrics"] {
            for base in [AMP_BASE, API_BASE] {
                match self.lyrics_of(base, kind, catalog_id).await {
                    Ok(Some(ttml)) => return Ok(Some(ttml)),
                    Ok(None) => {}
                    Err(err) => last_err = Some(err),
                }
            }
        }
        match last_err {
            Some(err) => Err(err),
            None => Ok(None),
        }
    }

    async fn lyrics_of(&self, base: &str, kind: &str, catalog_id: &str) -> Result<Option<String>> {
        let path = format!(
            "/catalog/{}/songs/{}/{kind}",
            self.storefront,
            urlencode(catalog_id)
        );
        let res = self
            .get_at(base, &path)
            .send()
            .await
            .context("fetching lyrics")?;
        let status = res.status();
        let host = base
            .trim_start_matches("https://")
            .split('/')
            .next()
            .unwrap_or(base);
        if status == StatusCode::NOT_FOUND || status == StatusCode::NO_CONTENT {
            tracing::info!(host, kind, %status, "Apple has no lyrics here");
            return Ok(None);
        }
        if !status.is_success() {
            tracing::info!(host, kind, %status, "Apple refused lyrics");
            return Err(self.explain(res).await);
        }
        let body: serde_json::Value = res.json().await.context("decoding lyrics")?;
        // The TTML has moved between attribute names across API versions;
        // whichever is present and non-empty is the one.
        let attributes = &body["data"][0]["attributes"];
        let ttml = ["ttml", "ttmlLocalizations"]
            .iter()
            .find_map(|key| attributes[*key].as_str())
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
        tracing::info!(host, kind, found = ttml.is_some(), "Apple lyrics");
        Ok(ttml)
    }

    /// Catalog search. Needs only the developer token — no user token, no
    /// subscription — which makes it the cheapest way to prove the harvested
    /// token actually works before any playback is involved.
    /// `offset` walks further into the results. Apple caps `limit` at 25 per
    /// request for search, so anything past the first 25 needs paging.
    ///
    /// `types` is a comma-separated list of kinds — see `CatalogFilter::types`.
    /// It is not merely a filter: **`offset` walks one cursor shared by every
    /// kind named**, so paging is only coherent when a single kind is asked
    /// for. A key is omitted entirely from the response when its kind matched
    /// nothing, so the caller cannot tell "no results" from "not requested"
    /// without knowing what it asked for.
    pub async fn search(
        &self,
        term: &str,
        types: &str,
        limit: u32,
        offset: usize,
    ) -> Result<SearchResults> {
        let query = urlencode(term);
        let res = self
            .get(&format!(
                "/catalog/{}/search?types={types}&limit={limit}&offset={offset}&term={query}",
                self.storefront
            ))
            .send()
            .await
            .map_err(|err| {
                if err.is_connect() {
                    ApiError::Offline
                } else {
                    ApiError::Other(StatusCode::BAD_GATEWAY)
                }
            })
            .context("searching the catalog")?;

        if !res.status().is_success() {
            return Err(self.explain(res).await);
        }

        // Search nests its payload differently to every other endpoint:
        // results -> songs -> data, and `songs` is absent (not empty) when
        // nothing matched.
        let parsed: SearchResponse = res.json().await.context("decoding search results")?;
        let mut songs: Vec<Track> = parsed
            .results
            .songs
            .map(|s| s.data.into_iter().map(Track::from).collect())
            .unwrap_or_default();

        // Ask, in one extra request, which of these are already saved — so the
        // row menu can offer "Remove from Library" instead of an "Add" that
        // would do nothing.
        let ids: Vec<String> = songs.iter().filter_map(|t| t.catalog_id.clone()).collect();
        let members = self.library_membership(&ids).await;
        if !members.is_empty() {
            for song in &mut songs {
                if let Some(catalog_id) = song.catalog_id.as_deref()
                    && let Some(library_id) = members.get(catalog_id)
                {
                    song.in_library = true;
                    song.library_id = Some(library_id.clone());
                }
            }
        }
        tracing::debug!(
            songs = songs.len(),
            in_library = members.len(),
            "search membership"
        );

        Ok(SearchResults {
            songs,
            albums: parsed
                .results
                .albums
                .map(|a| a.data.into_iter().map(Album::from).collect())
                .unwrap_or_default(),
            artists: parsed
                .results
                .artists
                .map(|a| a.data.into_iter().map(Artist::from).collect())
                .unwrap_or_default(),
            // `library` stays false, which is what the parse site owes every
            // Album/Artist/Playlist: these came from `/catalog`, so a
            // `/me/library` id would 404 against them.
            playlists: parsed
                .results
                .playlists
                .map(|p| p.data.into_iter().map(Playlist::from).collect())
                .unwrap_or_default(),
        })
    }

    /// Which of these catalog songs are already in the library, and under what
    /// library id.
    ///
    /// A second request, because **catalog search does not honour
    /// `include=library`** — measured: the relationship comes back absent on
    /// every result, while the same include on album and playlist track
    /// relationships works. So those get membership free and search pays for it.
    ///
    /// Best-effort by design. This decides whether a menu item is offered, and
    /// a search that failed because the *decoration* failed would be a bad
    /// trade — so every error yields an empty map and the rows simply behave as
    /// they did before.
    async fn library_membership(&self, ids: &[String]) -> HashMap<String, String> {
        let mut found = HashMap::new();
        if ids.is_empty() {
            return found;
        }
        // Well under the limit Apple accepts, and a search page is 25 anyway.
        for chunk in ids.chunks(100) {
            let joined = chunk.join(",");
            let res = self
                .get(&format!(
                    "/catalog/{}/songs?ids={joined}&include=library",
                    self.storefront
                ))
                .send()
                .await;
            let Ok(res) = res else { continue };
            if !res.status().is_success() {
                tracing::debug!(status = %res.status(), "library membership lookup failed");
                continue;
            }
            let Ok(parsed) = res.json::<Response<Resource<SongAttributes>>>().await else {
                continue;
            };
            for resource in parsed.data {
                if let Some(library_id) = resource.library_id() {
                    found.insert(resource.id, library_id);
                }
            }
        }
        found
    }

    /// A catalog playlist and its tracks.
    ///
    /// The tracks come from the relationship endpoint rather than
    /// `include=tracks`, for the same reason library playlists do: `include`
    /// caps at 100, and Apple's editorial playlists routinely run longer.
    /// Showing the first 100 of 400 is a wrong answer that looks right.
    pub async fn playlist(&self, id: &str) -> Result<(Playlist, Vec<Track>)> {
        let playlist = self
            .playlist_details(&format!("/catalog/{}/playlists/{id}", self.storefront))
            .await?;
        let tracks = self
            .all_pages::<Resource<SongAttributes>, Track>(
                &format!("/catalog/{}", self.storefront),
                &format!("playlists/{id}/tracks"),
                // Free membership: the tracks relationship honours it, so every
                // row knows whether it is already saved without a second call.
                "&include=library",
                PLAYLIST_MAX,
            )
            .await?;
        Ok((playlist, tracks))
    }

    /// The album and artist a **catalog** song belongs to.
    ///
    /// Exists because a queue item is not a `Track`: MusicKit reports a title,
    /// an artist name and an album name, and no ids for either. So walking from
    /// a queue row to its album page needs one lookup, which is why it happens
    /// on a menu click rather than for every row.
    ///
    /// Catalog only, and that is safe here rather than lucky: a queue is loaded
    /// by `setQueue` from catalog ids, so a queue item's id is always one.
    /// Either relationship may be absent, and `None` is a real answer — a
    /// single that belongs to no album is not an error.
    pub async fn song_containers(&self, id: &str) -> Result<(Option<String>, Option<String>)> {
        let res = self
            .get(&format!(
                "/catalog/{}/songs/{id}?include=albums,artists",
                self.storefront
            ))
            .send()
            .await
            .map_err(Self::transport_error)
            .context("requesting song")?;

        if !res.status().is_success() {
            return Err(self.explain(res).await);
        }

        let parsed: Response<SongContainers> = res.json().await.context("decoding song")?;
        let song = parsed.data.into_iter().next().context("song not found")?;
        let (albums, artists) = match song.relationships {
            Some(rel) => (rel.albums, rel.artists),
            None => (None, None),
        };
        let first = |data: Option<RelationshipData>| {
            data.and_then(|d| d.data.into_iter().next()).map(|r| r.id)
        };
        Ok((first(albums), first(artists)))
    }

    /// Catalog songs by id, in whatever order Apple returns them. Chunked at
    /// 300, Apple's cap on `ids`.
    pub async fn songs(&self, ids: &[String]) -> Result<Vec<Track>> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(300) {
            let path = format!("/catalog/{}/songs?ids={}", self.storefront, chunk.join(","));
            let res = self.read(API_BASE, &path, "requesting songs").await?;
            let parsed: Response<Resource<SongAttributes>> =
                res.json().await.context("decoding songs")?;
            out.extend(parsed.data.into_iter().map(Track::from));
        }
        Ok(out)
    }

    /// Songs to carry on with once a queue runs out, and where they came from.
    ///
    /// First the song's own station, which is what the web player's autoplay
    /// draws on; that endpoint is undocumented, so when it refuses, the song's
    /// artist's top songs, which are documented and always there.
    pub async fn autoplay_after(&self, song_id: &str) -> Result<(Vec<Track>, &'static str)> {
        let station = format!("/me/stations/next-tracks/ra.{song_id}?limit=10");
        match self.station_tracks(&station).await {
            Ok(tracks) if !tracks.is_empty() => return Ok((tracks, "station")),
            Ok(_) => tracing::debug!("the song's station had nothing to offer"),
            Err(err) => tracing::debug!(?err, "the song's station refused"),
        }
        let (_, artist) = self.song_containers(song_id).await?;
        let artist = artist.context("the song has no artist to draw from")?;
        let path = format!(
            "/catalog/{}/artists/{artist}/view/top-songs?limit=20",
            self.storefront
        );
        let res = self.read(API_BASE, &path, "requesting top songs").await?;
        let parsed: Response<Resource<SongAttributes>> =
            res.json().await.context("decoding top songs")?;
        Ok((
            parsed.data.into_iter().map(Track::from).collect(),
            "artist's top songs",
        ))
    }

    async fn station_tracks(&self, path: &str) -> Result<Vec<Track>> {
        let res = self
            .post_at(AMP_BASE, path)
            .send()
            .await
            .map_err(Self::transport_error)
            .context("requesting station tracks")?;
        if !res.status().is_success() {
            return Err(self.explain(res).await);
        }
        let parsed: Response<Resource<SongAttributes>> =
            res.json().await.context("decoding station tracks")?;
        Ok(parsed.data.into_iter().map(Track::from).collect())
    }

    /// An album and its tracks, in one request.
    ///
    /// `include=tracks` saves a round trip: the relationship comes back inside
    /// the album resource rather than needing a second call.
    pub async fn album(&self, id: &str) -> Result<(Album, Vec<Track>)> {
        // Only amp-api answers `extend=popularity`; the public host accepts it
        // and leaves the field out. Measured 2026-12-04.
        let path = format!(
            "/catalog/{}/albums/{id}?include=tracks,library&extend=popularity",
            self.storefront
        );
        let resource = match self.album_resource(AMP_BASE, &path).await {
            Ok(resource) => resource,
            Err(err) => {
                tracing::warn!(?err, album = %id, "amp-api album failed; trying the public host");
                self.album_resource(API_BASE, &path).await?
            }
        };
        let tracks = album_tracks(&resource);
        let popular = tracks.iter().filter(|t| t.popular).count();
        tracing::debug!(album = %id, tracks = tracks.len(), popular, "catalog album");
        Ok((Album::from(resource.into_album()), tracks))
    }

    /// Fetch one album resource, whichever collection it lives in. The catalog
    /// and library responses have the same shape; only the URL differs.
    async fn album_resource(&self, base: &str, path: &str) -> Result<AlbumResource> {
        let res = self.read(base, path, "requesting album").await?;

        let parsed: Response<AlbumResource> = res.json().await.context("decoding album")?;
        parsed.data.into_iter().next().context("album not found")
    }

    /// One album from the user's library, with the tracks they saved.
    ///
    /// Distinct from [`Client::album`] only in the URL: library ids 404 against
    /// `/catalog`. The response shape is identical, so the parsing is shared.
    pub async fn library_album(&self, id: &str) -> Result<(Album, Vec<Track>)> {
        // The twin is its own request, alongside: `include=catalog` here is
        // what made Apple answer 500 for every library album.
        let path = format!("/me/library/albums/{id}?include=tracks");
        let (resource, twin) =
            tokio::join!(self.album_resource(API_BASE, &path), self.catalog_twin(id));
        let resource = resource?;
        let mut tracks = album_tracks(&resource);
        for track in &mut tracks {
            track.in_library = true;
            track.library_id = Some(track.id.0.clone());
        }
        if let Some(twin) = twin {
            self.mark_popular(&twin, &mut tracks).await;
        }
        let mut album = Album::from(resource.into_album());
        album.library = true;
        Ok((album, tracks))
    }

    /// The catalog id of a library album, or `None` for an upload, a delisted
    /// album, or a request that failed: all of which only cost the dots.
    async fn catalog_twin(&self, id: &str) -> Option<String> {
        let path = format!("/me/library/albums/{id}/catalog");
        let twin = match self.read(API_BASE, &path, "requesting catalog twin").await {
            Ok(res) => res
                .json::<Response<RelationshipRef>>()
                .await
                .map_err(Into::into),
            Err(err) => Err(err),
        };
        match twin {
            Ok(twin) => twin.data.into_iter().next().map(|r| r.id),
            Err(err) => {
                tracing::warn!(?err, album = %id, "no catalog twin for library album");
                None
            }
        }
    }

    /// Borrow the catalog twin's popularity for a library album, whose own
    /// tracks never carry it.
    async fn mark_popular(&self, twin: &str, tracks: &mut [Track]) {
        let popular: Vec<String> = match self.album(twin).await {
            Ok((_, catalog)) => catalog
                .into_iter()
                .filter(|t| t.popular)
                .filter_map(|t| t.catalog_id)
                .collect(),
            Err(err) => {
                tracing::warn!(?err, %twin, "no popularity for library album");
                return;
            }
        };
        for track in tracks.iter_mut() {
            track.popular = track
                .catalog_id
                .as_ref()
                .is_some_and(|id| popular.contains(id));
        }
        let matched = tracks.iter().filter(|t| t.popular).count();
        tracing::debug!(%twin, popular = popular.len(), matched, "library album");
    }

    /// One artist from the user's library, with the albums they saved.
    pub async fn library_artist_albums(&self, id: &str) -> Result<(Artist, Vec<Album>)> {
        // `catalog` alongside `albums`: the portrait belongs to the catalog
        // artist, exactly as in `all_library_artists`, so the page header
        // matches the tile that opened it.
        let resource = self
            .artist_resource(&format!("/me/library/artists/{id}?include=albums,catalog"))
            .await?;
        let portrait = resource
            .relationships
            .as_ref()
            .and_then(|r| r.catalog.as_ref())
            .and_then(|c| c.data.first())
            .cloned()
            .map(Artist::from);

        let mut albums = artist_albums_of(&resource);

        // `include=` is documented for catalog resources and merely *works* for
        // library ones. If Apple ever stops honouring it the relationship comes
        // back absent, which would render as an artist who owns no albums —
        // a silent wrong answer. Ask the relationship endpoint directly instead.
        if albums.is_empty() {
            tracing::debug!(%id, "library artist had no included albums; asking directly");
            albums = self
                .library_pageless_albums(&format!("/me/library/artists/{id}/albums"))
                .await
                .unwrap_or_default();
        }

        for album in &mut albums {
            album.library = true;
        }

        let mut artist = Artist::from(resource.into_artist());
        artist.library = true;
        if let Some(portrait) = portrait {
            artist.artwork = portrait.artwork;
            artist.genres = portrait.genres;
        }
        Ok((artist, albums))
    }

    /// A one-shot relationship fetch — no paging. Used only as the fallback
    /// above, where a first page of albums is better than none.
    async fn library_pageless_albums(&self, path: &str) -> Result<Vec<Album>> {
        let res = self
            .read(API_BASE, path, "requesting library artist albums")
            .await?;

        let parsed: Response<Resource<AlbumAttributes>> =
            res.json().await.context("decoding library artist albums")?;
        Ok(parsed.data.into_iter().map(Album::from).collect())
    }

    /// An artist's albums, newest first as Apple orders them.
    pub async fn artist_albums(&self, id: &str) -> Result<(Artist, Vec<Album>)> {
        let resource = self
            .artist_resource(&format!(
                "/catalog/{}/artists/{id}?include=albums",
                self.storefront
            ))
            .await?;
        let albums = artist_albums_of(&resource);
        Ok((Artist::from(resource.into_artist()), albums))
    }

    /// As [`Client::album_resource`], for artists.
    async fn artist_resource(&self, path: &str) -> Result<ArtistResource> {
        let res = self.read(API_BASE, path, "requesting artist").await?;

        let parsed: Response<ArtistResource> = res.json().await.context("decoding artist")?;
        parsed.data.into_iter().next().context("artist not found")
    }

    fn transport_error(err: reqwest::Error) -> ApiError {
        if err.is_connect() {
            ApiError::Offline
        } else {
            ApiError::Other(StatusCode::BAD_GATEWAY)
        }
    }
}

#[derive(Debug, Deserialize)]
struct SearchResponse {
    #[serde(default)]
    results: SearchWire,
}

/// Apple omits a key entirely when a kind matched nothing, rather than sending
/// an empty array — so every field here is optional.
#[derive(Debug, Default, Deserialize)]
struct SearchWire {
    songs: Option<Response<Resource<SongAttributes>>>,
    albums: Option<Response<Resource<AlbumAttributes>>>,
    artists: Option<Response<Resource<ArtistAttributes>>>,
    playlists: Option<Response<Resource<PlaylistAttributes>>>,
}

/// One item of "recently added": an album or a playlist, library or catalog
/// as its `type` says, or `None` for a kind this does not draw.
fn recent_entry(item: serde_json::Value) -> Option<crate::entry::Entry> {
    use crate::entry::Entry;
    let kind = item["type"].as_str()?.to_owned();
    let library = kind.starts_with("library-");
    match kind.trim_start_matches("library-") {
        "albums" => {
            let mut album =
                Album::from(serde_json::from_value::<Resource<AlbumAttributes>>(item).ok()?);
            album.library = library;
            Some(Entry::Album(album))
        }
        "playlists" => {
            let mut playlist =
                Playlist::from(serde_json::from_value::<Resource<PlaylistAttributes>>(item).ok()?);
            playlist.library = library;
            Some(Entry::Playlist(playlist))
        }
        _ => None,
    }
}

/// Percent-encode a search term. The full `url` crate is a lot of dependency
/// for one query parameter; this covers everything not unreserved per RFC 3986.
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// The tracks Apple attached to an album via `include=tracks`, or none.
fn album_tracks(resource: &AlbumResource) -> Vec<Track> {
    resource
        .relationships
        .as_ref()
        .and_then(|r| r.tracks.as_ref())
        .map(|t| t.data.iter().cloned().map(Track::from).collect())
        .unwrap_or_default()
}

/// The albums Apple attached to an artist via `include=albums`, or none.
fn artist_albums_of(resource: &ArtistResource) -> Vec<Album> {
    resource
        .relationships
        .as_ref()
        .and_then(|r| r.albums.as_ref())
        .map(|a| a.data.iter().cloned().map(Album::from).collect())
        .unwrap_or_default()
}

/// `{"id", "type": "songs"}` for each catalog id, as playlist writes take them.
fn song_refs(songs: &[String]) -> Vec<serde_json::Value> {
    songs
        .iter()
        .map(|id| serde_json::json!({ "id": id, "type": "songs" }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recently_added_reads_albums_and_playlists_and_skips_the_rest() {
        use crate::entry::Entry;
        let album = serde_json::json!({
            "id": "l.abc", "type": "library-albums",
            "attributes": { "name": "KICK BACK - Single", "artistName": "米津玄師",
                            "dateAdded": "2026-12-01T10:00:00Z", "trackCount": 1 }
        });
        let playlist = serde_json::json!({
            "id": "p.xyz", "type": "library-playlists",
            "attributes": { "name": "Night Drive", "dateAdded": "2026-11-28T08:00:00Z" }
        });
        let station = serde_json::json!({ "id": "ra.1", "type": "stations", "attributes": {} });
        let Some(Entry::Album(a)) = recent_entry(album) else {
            panic!("album not read")
        };
        assert!(a.library);
        assert_eq!(a.date_added, "2026-12-01T10:00:00Z");
        assert!(matches!(recent_entry(playlist), Some(Entry::Playlist(p)) if p.library));
        assert!(recent_entry(station).is_none());
    }

    #[test]
    fn search_results_are_nested_differently_to_every_other_endpoint() {
        let raw = r#"{"results":{"songs":{"data":[
            {"id":"1440857781","attributes":{"name":"Roundabout","artistName":"Yes"}}]}}}"#;
        let parsed: SearchResponse = serde_json::from_str(raw).unwrap();
        let songs = parsed.results.songs.expect("songs present");
        assert_eq!(songs.data[0].id, "1440857781");
    }

    #[test]
    fn a_search_that_matches_nothing_omits_the_key_entirely() {
        // Apple drops `songs` rather than returning an empty array — treating
        // that as an error would make every no-results search look broken.
        let parsed: SearchResponse = serde_json::from_str(r#"{"results":{}}"#).unwrap();
        assert!(parsed.results.songs.is_none());
    }

    #[test]
    fn search_terms_are_percent_encoded() {
        assert_eq!(urlencode("Sigur Rós & co"), "Sigur%20R%C3%B3s%20%26%20co");
        assert_eq!(urlencode("plain-term_1.0~x"), "plain-term_1.0~x");
    }

    #[test]
    fn statuses_map_to_errors_that_name_the_fix() {
        assert!(matches!(
            Client::diagnose(StatusCode::UNAUTHORIZED, false),
            ApiError::Unauthorized
        ));
        assert!(
            Client::diagnose(StatusCode::FORBIDDEN, true)
                .to_string()
                .contains("subscription")
        );
    }

    #[test]
    fn a_401_while_signed_in_does_not_tell_you_to_sign_in() {
        // The original bug report: signed in with a live user token, and the
        // app said "sign in again" — sending you round in a circle when the
        // real cause was a rejected request.
        let err = Client::diagnose(StatusCode::UNAUTHORIZED, true);
        assert!(matches!(err, ApiError::Rejected));
        let msg = err.to_string();
        assert!(!msg.contains("sign in"), "misleading message: {msg}");
        assert!(msg.contains("valid session"));
    }
}
