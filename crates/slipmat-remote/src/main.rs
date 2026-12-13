// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! `slipmat-remote` — Slipmat over HTTP, for an iPhone Shortcut or Siri.
//!
//! **Another client of `slipmatd`, not part of it.** The network surface is a
//! separate process, off unless somebody runs it, and when it fails the music
//! does not. It speaks the daemon's socket protocol on one side and plain
//! JSON on the other; every decision about playback stays in the daemon.
//!
//! **Guarded twice:** only addresses on the local network are answered, and
//! every request carries `Authorization: Bearer <token>`. The token lives in
//! `~/.config/slipmat/remote.token` (0600) and is never logged. Plain HTTP:
//! anyone on the same network can read the traffic, which is the price of a
//! LAN remote with no certificate to install on the phone.
//!
//! Never exposed: sign-in, sign-out, quitting, and FairPlay authentication,
//! which carries an Apple ID password.

mod link;
mod routes;
mod shape;

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use axum::Router;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use tracing_subscriber::EnvFilter;

const DEFAULT_PORT: u16 = 7789;

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("slipmat_remote=info")),
        )
        // stdout belongs to --show-token, which scripts capture whole.
        .with_writer(std::io::stderr)
        .init();

    let mut port = DEFAULT_PORT;
    let mut show_token = false;
    let mut leashed = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                port = args
                    .next()
                    .context("--port needs a number")?
                    .parse()
                    .context("--port needs a number")?;
            }
            "--show-token" => show_token = true,
            "--leashed" => leashed = true,
            "--help" | "-h" => {
                println!(
                    "slipmat-remote [--port N] [--show-token]\n\n\
                     Serves Slipmat's controls on the local network (default port {DEFAULT_PORT}).\n\
                     slipmatd starts it when ~/.config/slipmat/slipmatd.ini says remote=on.\n\
                     --show-token  print the token a Shortcut sends, and exit"
                );
                return Ok(());
            }
            other => bail!("unknown argument {other}; try --help"),
        }
    }

    let token = token()?;
    if show_token {
        println!("{token}");
        return Ok(());
    }

    let app = Arc::new(routes::App {
        token,
        daemon: daemon_path(),
        http: reqwest::Client::builder()
            .user_agent("Slipmat")
            .build()
            .context("building the HTTP client")?,
        last: Mutex::new(Vec::new()),
    });

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("building the runtime")?;
    runtime.block_on(serve(app, port, leashed))
}

async fn serve(app: Arc<routes::App>, port: u16, leashed: bool) -> Result<()> {
    let router = Router::new()
        .route("/v1/status", get(routes::status))
        .route("/v1/artwork", get(routes::artwork))
        .route("/v1/play", post(routes::play))
        .route("/v1/pause", post(routes::pause))
        .route("/v1/toggle", post(routes::toggle))
        .route("/v1/next", post(routes::next))
        .route("/v1/previous", post(routes::previous))
        .route("/v1/seek", post(routes::seek))
        .route("/v1/volume", post(routes::volume))
        .route("/v1/mode", post(routes::mode))
        .route("/v1/queue", get(routes::queue))
        .route("/v1/queue/jump", post(routes::jump))
        .route("/v1/queue/add", post(routes::add))
        .route("/v1/queue/play", post(routes::queue_play))
        .route("/v1/search", get(routes::search))
        .route("/v1/library/{view}", get(routes::library))
        .route("/v1/open/{kind}/{id}", get(routes::open))
        .route("/v1/play/search", post(routes::play_search))
        .route("/v1/play/pick", post(routes::pick))
        .route("/v1/play/collection", post(routes::play_collection_route))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app);

    // `[::]` takes IPv4 too on Linux, as v4-mapped addresses.
    let addr = SocketAddr::from(([0u16; 8], port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding port {port}"))?;
    tracing::info!(%addr, "listening; `slipmat-remote --show-token` prints the token");
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = parent_gone(leashed) => tracing::info!("slipmatd is gone; leaving with it"),
        }
    })
    .await
    .context("serving")
}

/// Started by slipmatd, stdin is a pipe only the daemon holds: it closes when
/// the daemon leaves, however it leaves. Run by hand, this never fires.
async fn parent_gone(leashed: bool) {
    if !leashed {
        return std::future::pending().await;
    }
    use tokio::io::AsyncReadExt;
    let mut stdin = tokio::io::stdin();
    let mut buf = [0u8; 64];
    while let Ok(n) = stdin.read(&mut buf).await {
        if n == 0 {
            break;
        }
    }
}

async fn guard(
    State(app): State<Arc<routes::App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    if !nearby(peer.ip()) {
        tracing::warn!(%peer, "refused: not on the local network");
        return StatusCode::FORBIDDEN.into_response();
    }
    let offered = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);
    if !offered.is_some_and(|t| same(t.as_bytes(), app.token.as_bytes())) {
        tracing::warn!(%peer, path = %req.uri().path(), "refused: bad or missing token");
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({
                "ok": false,
                "error": "unauthorized",
                "speech": "遙控密碼不對，請檢查捷徑裡的 Authorization 標頭",
            })),
        )
            .into_response();
    }
    tracing::info!(%peer, method = %req.method(), path = %req.uri().path(), "request");
    next.run(req).await
}

/// Loopback, private, link-local and unique-local — the networks a phone in
/// the same house is on. Not a firewall: the token is what keeps others out.
fn nearby(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return nearby(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            v6.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

/// Equal without saying how far the two agree, which a timing would.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Read the token, or make one on first run.
fn token() -> Result<String> {
    use std::io::Read;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let dir = slipmat_core::paths::config_dir().context("no home directory")?;
    let path = dir.join("remote.token");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let existing = existing.trim().to_owned();
        if !existing.is_empty() {
            // Tightened in case it was copied in with looser permissions.
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            return Ok(existing);
        }
    }

    let mut bytes = [0u8; 24];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .context("reading /dev/urandom")?;
    let fresh: String = bytes.iter().map(|b| format!("{b:02x}")).collect();

    std::fs::create_dir_all(&dir).with_context(|| format!("creating {dir:?}"))?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)
        .with_context(|| format!("writing {path:?}"))?;
    std::io::Write::write_all(&mut file, fresh.as_bytes())?;
    tracing::info!(file = %path.display(), "made a remote token");
    Ok(fresh)
}

/// Where `slipmatd` is: beside this binary, true of an install and of
/// `target/`, else on `PATH`.
fn daemon_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("slipmatd")))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("slipmatd"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_local_network_is_nearby() {
        for near in [
            "127.0.0.1",
            "192.168.1.20",
            "10.0.0.5",
            "172.20.1.1",
            "fe80::1",
            "fd00::1",
            "::ffff:192.168.0.2",
        ] {
            assert!(nearby(near.parse().unwrap()), "{near}");
        }
        for far in ["8.8.8.8", "2001:4860::8888", "::ffff:1.1.1.1"] {
            assert!(!nearby(far.parse().unwrap()), "{far}");
        }
    }

    #[test]
    fn tokens_compare_whole() {
        assert!(same(b"abc", b"abc"));
        assert!(!same(b"abc", b"abd"));
        assert!(!same(b"abc", b"ab"));
    }
}
