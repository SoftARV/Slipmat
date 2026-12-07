// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Drawing. The screen is laid out like a desktop player: a sidebar of
//! places down the left with the cover at its foot, the list in the open space
//! beside it, and the player across the bottom.
//!
//! **Regions by fill, not by rules.** The sidebar and the player sit on one
//! flat step off the terminal's own ground and the list sits on the ground
//! itself — no borders, no boxes, no blends. Weight and brightness carry the
//! hierarchy, and the accent is kept for what is *current*: the place you are,
//! the row you are on, and the music.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use slipmat_core::ipc::{Snapshot, Stage, View as Section};
use slipmat_core::player::protocol::RepeatMode;

use crate::browser::{self, Browser, SECTIONS};
use crate::cover;
use crate::lyrics::{self, LyricsView};
use crate::queue::{self, Queue};
use crate::theme::{
    accent as ACCENT, bright as BRIGHT, dim as DIM, muted as MUTED, panel as PANEL,
    surface as SURFACE,
};

/// Which list the one pane is showing.
///
/// **One pane, not two.** A permanently visible queue costs rows every moment
/// it is not being read, and on a short window it and the library were both too
/// small to use. The queue is somewhere you go — a place in the sidebar,
/// reachable in one key and left the same way — which is how the GNOME client
/// treats it too.
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Pane {
    /// Where a fresh client starts: the library is what you came to look at.
    #[default]
    Browser,
    Queue,
    /// The words of what is playing. Read-only: nothing here sends anything.
    Lyrics,
    /// Who is signed in, the library's size, and signing out.
    Account,
}

/// The sidebar's width, and the narrowest window that gets one. Below that the
/// list needs every column, and the heading still says where you are.
const SIDEBAR: u16 = 28;
const SIDEBAR_FROM: u16 = 84;
/// The player: a line of air, three of text, a line of air.
const PLAYER: u16 = 5;
/// The spectrum's width in the player, at most; it shrinks with the window.
const SPECTRUM: usize = 40;
/// The smallest cover worth drawing. Under this it is a coloured smudge.
const COVER_MIN: u16 = 10;
/// Left margin of every text region, so the cursor bar has a column of its
/// own outside the text.
const PAD: u16 = 2;
/// The player's text starts after the glyph column, so title, artist and the
/// seek line all hang from the same edge.
const HANG: &str = "   ";

pub struct View<'a> {
    pub snap: &'a Snapshot,
    pub stage: &'a Stage,
    pub browser: &'a mut Browser,
    pub queue: &'a mut Queue,
    pub lyrics: &'a mut LyricsView,
    pub pane: Pane,
    pub typing: bool,
    /// Whether the pane is showing Apple Music rather than the library, which
    /// changes what typing costs and therefore what the hints promise.
    pub catalog: bool,
    /// Whether it is showing Recently Added, which has no filter or order.
    pub recent: bool,
    /// The list on screen is a grid of covers, where the arrows walk tiles.
    pub grid: bool,
    pub bars: &'a [f32],
    pub message: Option<(&'a str, bool)>,
    pub account: Option<&'a slipmat_core::ipc::Account>,
    /// Sign out was pressed once; the next press is the one that counts.
    pub confirm_sign_out: bool,
}

/// The places in the sidebar, and which one is lit.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Recent,
    Section(Section),
    Catalog,
    Queue,
    Lyrics,
    Account,
}

pub fn draw(frame: &mut Frame, mut view: View) {
    let whole = frame.area();
    let [body, player, hints] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(PLAYER),
        Constraint::Length(1),
    ])
    .areas(whole);
    let side = if whole.width >= SIDEBAR_FROM {
        SIDEBAR
    } else {
        0
    };
    let [sidebar, content] =
        Layout::horizontal([Constraint::Length(side), Constraint::Fill(1)]).areas(body);

    let fill = Block::new().style(Style::new().bg(PANEL()));
    frame.render_widget(fill.clone(), player);
    if side > 0 {
        frame.render_widget(fill, sidebar);
        draw_sidebar(frame, sidebar, &view);
    }
    if view.pane == Pane::Lyrics {
        draw_lyrics(frame, content, &mut view);
    } else if view.pane == Pane::Account {
        draw_account(frame, content, &view);
    } else {
        draw_content(frame, content, view.browser, view.pane, view.queue);
    }
    draw_player(frame, inset(player, PAD, 1), &view);

    let foot = match view.message {
        // Rule 4 reaching the terminal: a request the daemon refused says so
        // rather than looking like a key that did not register. A confirmation
        // is not that, and drawing both in the accent would teach the accent to
        // mean "something happened" instead of "something is wrong". It takes
        // the hints' row while it lasts, so the layout never jumps.
        Some((message, bad)) => Line::from(Span::styled(
            fit(message, hints.width.saturating_sub(PAD * 2) as usize),
            Style::from(if bad { ACCENT() } else { BRIGHT() }),
        )),
        None => key_hints(
            hints.width.saturating_sub(PAD * 2) as usize,
            view.pane,
            view.typing,
            view.catalog,
            view.recent,
            view.grid,
        ),
    };
    frame.render_widget(Paragraph::new(foot), inset(hints, PAD, 0));
}

/// `r` less `x` columns either side and `y` lines above and below.
fn inset(r: Rect, x: u16, y: u16) -> Rect {
    Rect {
        x: r.x + x.min(r.width),
        y: r.y + y.min(r.height),
        width: r.width.saturating_sub(x * 2),
        height: r.height.saturating_sub(y * 2),
    }
}

fn draw_sidebar(frame: &mut Frame, area: Rect, view: &View) {
    let here = if view.pane == Pane::Lyrics {
        Place::Lyrics
    } else if view.pane == Pane::Account {
        Place::Account
    } else if view.pane == Pane::Queue {
        Place::Queue
    } else if view.recent {
        Place::Recent
    } else if view.catalog {
        Place::Catalog
    } else {
        Place::Section(view.browser.view)
    };
    let width = area.width.saturating_sub(PAD) as usize;

    let label = |text: &str| {
        Line::from(Span::styled(
            format!("  {text}"),
            Style::from(DIM()).add_modifier(Modifier::BOLD),
        ))
    };
    let item = |name: &str, place: Place, count: Option<usize>| {
        let on = place == here;
        let mut spans = vec![
            Span::styled(if on { "▌ " } else { "  " }, Style::from(ACCENT())),
            Span::styled(
                name.to_string(),
                if on {
                    Style::from(BRIGHT()).add_modifier(Modifier::BOLD)
                } else {
                    Style::from(MUTED())
                },
            ),
        ];
        if let Some(n) = count.filter(|n| *n > 0) {
            let n = n.to_string();
            let gap = width.saturating_sub(2 + name.chars().count() + n.len());
            spans.push(Span::raw(" ".repeat(gap.max(1))));
            spans.push(Span::styled(n, Style::from(DIM())));
        }
        Line::from(spans)
    };

    let mut lines = vec![
        Line::default(),
        Line::from(Span::styled(
            "  climat",
            Style::from(BRIGHT()).add_modifier(Modifier::BOLD),
        )),
        Line::default(),
        label("LIBRARY"),
        item("Recently Added", Place::Recent, None),
    ];
    for (section, name) in SECTIONS {
        lines.push(item(name, Place::Section(section), None));
    }
    lines.push(Line::default());
    lines.push(label("APPLE MUSIC"));
    lines.push(item("Search", Place::Catalog, None));
    lines.push(Line::default());
    lines.push(label("PLAYING"));
    lines.push(item("Queue", Place::Queue, Some(view.queue.items.len())));
    lines.push(item("Lyrics", Place::Lyrics, None));
    lines.push(Line::default());
    lines.push(label("ACCOUNT"));
    lines.push(item(
        if view.account.is_some_and(|a| a.signed_in) {
            "Signed in"
        } else {
            "Signed out"
        },
        Place::Account,
        None,
    ));
    let used = lines.len() as u16;
    frame.render_widget(Paragraph::new(lines), area);

    // The cover takes whatever the places leave, at the foot of the sidebar.
    // Not on the lyrics page, which shows it large instead — there is one
    // picture, and it goes where it is biggest.
    if !matches!(view.stage, Stage::Ready)
        || view.snap.title.is_empty()
        || view.pane == Pane::Lyrics
    {
        return;
    }
    let room = Rect {
        x: area.x + PAD,
        y: area.y + used + 1,
        width: area.width.saturating_sub(PAD * 2),
        height: area.height.saturating_sub(used + 2),
    };
    if let Some(size) = cover_size(room) {
        let at = Rect {
            y: room.y + room.height - size.height,
            ..size
        };
        draw_cover(frame, at, view.snap.art_path.as_deref());
    }
}

/// The largest square cover that fits in `room`, at its top-left; None when
/// it would be too small to be worth drawing.
fn cover_size(room: Rect) -> Option<Rect> {
    let rows_for = |cols: u16| {
        if cover::graphics() {
            cover::rows_for(cols)
        } else {
            cols / 2
        }
    };
    let mut cols = room.width;
    let mut rows = rows_for(cols);
    if rows > room.height {
        cols = cols * room.height / rows.max(1);
        rows = rows_for(cols);
    }
    (cols >= COVER_MIN && rows <= room.height).then_some(Rect {
        width: cols,
        height: rows,
        ..room
    })
}

/// The cover in `at`: the picture itself where the terminal can show one,
/// else half-block cells.
fn draw_cover(frame: &mut Frame, at: Rect, path: Option<&str>) {
    if cover::graphics() {
        cover::want(path, at.x, at.y, at.width, at.height);
    } else {
        frame.render_widget(Paragraph::new(cover::lines(path, at.width)), at);
    }
}

fn draw_content(
    frame: &mut Frame,
    area: Rect,
    browser: &mut Browser,
    pane: Pane,
    queue: &mut Queue,
) {
    // The rows start one column left of the text, where the cursor bar goes.
    let text = inset(area, PAD, 0);
    let rows_at = Rect {
        x: text.x - 1,
        width: text.width + 1,
        ..text
    };
    let width = rows_at.width as usize;
    let queued = (pane == Pane::Queue).then_some(queue.items.len());
    let head = browser::heading(browser, queued);

    let mut top = vec![Line::default()];
    let mut title = Vec::new();
    if head.back {
        title.push(Span::styled("‹ ", Style::from(DIM())));
    }
    title.push(Span::styled(
        head.title.clone(),
        Style::from(BRIGHT()).add_modifier(Modifier::BOLD),
    ));
    top.push(Line::from(ends(
        title,
        vec![Span::styled(head.meta.clone(), Style::from(MUTED()))],
        text.width.saturating_sub(2) as usize,
    )));
    if let Some(sub) = &head.subtitle {
        top.push(Line::from(Span::styled(sub.clone(), Style::from(MUTED()))));
    }
    top.push(Line::default());
    if pane == Pane::Browser && browser::search_height(browser) > 0 {
        top.push(browser::search_line(
            browser,
            text.width.saturating_sub(2) as usize,
        ));
        top.push(Line::default());
    }
    let header = match pane {
        Pane::Browser => browser::column_header(browser, width),
        Pane::Queue => (!queue.items.is_empty()).then(|| queue::column_header(width)),
        Pane::Lyrics | Pane::Account => None,
    };

    let [head_area, columns_area, _, list] = Layout::vertical([
        Constraint::Length(top.len() as u16),
        Constraint::Length(u16::from(header.is_some())),
        Constraint::Length(u16::from(header.is_some())),
        Constraint::Fill(1),
    ])
    .areas(rows_at);
    // The heading starts where the row text does, past the cursor's column
    // and the cell of air after it.
    let head_area = Rect {
        x: rows_at.x + 2,
        width: rows_at.width.saturating_sub(3),
        ..head_area
    };
    frame.render_widget(Paragraph::new(top), head_area);
    if let Some(header) = header {
        frame.render_widget(Paragraph::new(header), columns_area);
    }
    match pane {
        Pane::Browser => browser::render(frame, list, browser),
        Pane::Queue => queue::render(frame, list, queue),
        Pane::Lyrics | Pane::Account => {}
    }
}

/// The account: who is signed in and where, how much is in the library, and
/// signing out — which asks twice, since getting back in means Apple's login
/// window and whatever two-factor prompt comes with it.
fn draw_account(frame: &mut Frame, area: Rect, view: &View) {
    let text = inset(area, PAD + 1, 1);
    let width = text.width as usize;
    let account = view.account.cloned().unwrap_or_default();
    let label = |t: &str| {
        Line::from(Span::styled(
            t.to_string(),
            Style::from(DIM()).add_modifier(Modifier::BOLD),
        ))
    };
    let row = |name: &str, value: String, lit: bool| {
        Line::from(vec![
            Span::styled(format!("{name:<12}"), Style::from(MUTED())),
            Span::styled(
                if lit { "■ " } else { "" }.to_string(),
                Style::from(ACCENT()),
            ),
            Span::styled(value, Style::from(BRIGHT())),
        ])
    };
    let region = match (&account.region, &account.storefront) {
        (Some(name), Some(code)) => format!("{name} ({})", code.to_uppercase()),
        (None, Some(code)) => code.to_uppercase(),
        _ => "—".into(),
    };
    let count = |n: usize, what: &str| {
        vec![
            Span::styled(
                n.to_string(),
                Style::from(BRIGHT()).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" {what}     "), Style::from(MUTED())),
        ]
    };
    let mut library = Vec::new();
    library.extend(count(account.songs, "songs"));
    library.extend(count(account.albums, "albums"));
    library.extend(count(account.artists, "artists"));
    library.extend(count(account.playlists, "playlists"));

    let sign_out = if view.confirm_sign_out {
        Line::from(vec![
            Span::styled(
                " x ",
                Style::new()
                    .fg(PANEL())
                    .bg(ACCENT())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "  press x again to sign out · esc cancels",
                Style::from(ACCENT()),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(" x ", Style::from(BRIGHT()).add_modifier(Modifier::BOLD)),
            Span::styled("  sign out", Style::from(MUTED())),
        ])
    };

    let mut lines = vec![
        Line::from(Span::styled(
            "Account",
            Style::from(BRIGHT()).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled("Apple Music", Style::from(DIM()))),
        Line::default(),
        label("APPLE MUSIC"),
        row(
            "Status",
            if account.signed_in {
                "Signed in · subscription active".into()
            } else {
                "Not signed in".into()
            },
            account.signed_in,
        ),
        row("Region", region, false),
        Line::default(),
    ];
    // Only the FairPlay player offers a choice; the web player streams one.
    if let Some(chosen) = view.snap.quality {
        use slipmat_core::player::fairplay::Quality;
        lines.push(label("PLAYBACK"));
        let streaming = match (&view.snap.quality_codec, view.snap.quality_kbps) {
            (Some(codec), Some(kbps)) => format!("   now {codec} {kbps} kbps"),
            _ => String::new(),
        };
        let mut quality = vec![Span::styled(
            format!("{:<12}", "Quality"),
            Style::from(MUTED()),
        )];
        for q in Quality::ALL {
            let on = q == chosen;
            quality.push(Span::styled(
                format!("{}{}   ", if on { "■ " } else { "" }, q.label()),
                if on {
                    Style::from(BRIGHT()).add_modifier(Modifier::BOLD)
                } else {
                    Style::from(DIM())
                },
            ));
        }
        quality.push(Span::styled(streaming, Style::from(MUTED())));
        lines.push(Line::from(quality));
        lines.push(Line::from(vec![
            Span::styled(" c ", Style::from(BRIGHT()).add_modifier(Modifier::BOLD)),
            Span::styled(
                "  next quality · lossless steps down to AAC by itself on a slow network",
                Style::from(MUTED()),
            ),
        ]));
        lines.push(Line::default());
    }
    lines.extend([
        label("LIBRARY"),
        Line::from(library),
        Line::default(),
        label("SESSION"),
    ]);
    for piece in [
        "Your sign-in lives in the playback engine's own session, the way a",
        "browser keeps one. Slipmat stores no password and no token. Signing",
        "out forgets the library on this computer too.",
    ] {
        lines.push(Line::from(Span::styled(
            fit(piece, width).trim_end().to_string(),
            Style::from(MUTED()),
        )));
    }
    lines.push(Line::default());
    lines.push(sign_out);
    frame.render_widget(Paragraph::new(lines), text);
}

/// The lyrics page: the record large on the left with its name under it, the
/// words beside it, the two centred together. The cover grows with the
/// height it has; the words keep a width that reads as lines. On a window too
/// narrow for both, the words alone.
fn draw_lyrics(frame: &mut Frame, area: Rect, view: &mut View) {
    /// What the caption under the cover takes, and the widest the words get.
    const CAPTION: u16 = 6;
    const WORDS_MAX: u16 = 72;
    let inner = inset(area, PAD + 1, 1);
    let snap = view.snap;
    let wide = inner.width >= 72 && !snap.title.is_empty();
    let (left, gap) = if wide {
        // A cover a little over half the height, in this terminal's cells:
        // the words are one size of text, and a cover that fills the screen
        // beside them is all anyone sees.
        let tall = (inner.height * 11 / 20).min(inner.height.saturating_sub(CAPTION));
        let ratio = f32::from(cover::rows_for(100)) / 100.;
        let by_height = (f32::from(tall) / ratio.max(0.1)) as u16;
        let left = (inner.width * 3 / 10).min(by_height).max(24);
        (left, (inner.width / 18).clamp(6, 10))
    } else {
        (0, 0)
    };
    // At least as wide as the cover, so the two read as a pair.
    let words_w = inner
        .width
        .saturating_sub(left + gap)
        .min(WORDS_MAX.max(left));
    let used = left + gap + words_w;
    let centred = Rect {
        x: inner.x + inner.width.saturating_sub(used) / 2,
        width: used,
        ..inner
    };
    let [record, _, words] = Layout::horizontal([
        Constraint::Length(left),
        Constraint::Length(gap),
        Constraint::Length(words_w),
    ])
    .areas(centred);

    if wide {
        draw_record(frame, record, view);
    }

    // The lyrics follow the track the daemon named, and only that one: a
    // fetch for the last song must not scroll under the title of this one.
    let state = if !matches!(view.stage, Stage::Ready) || snap.title.is_empty() {
        lyrics::For::Nothing
    } else if view.lyrics.track_id.is_some() && view.lyrics.track_id == snap.track_id {
        lyrics::For::This(snap.position_ms)
    } else {
        lyrics::For::Another
    };
    lyrics::render(frame, words, view.lyrics, state);
}

/// The cover with the song's name under it, centred in its column.
fn draw_record(frame: &mut Frame, area: Rect, view: &View) {
    const CAPTION: u16 = 5;
    let snap = view.snap;
    let room = Rect {
        height: area.height.saturating_sub(CAPTION),
        ..area
    };
    let cover = cover_size(room);
    let used = cover.map_or(0, |c| c.height + 1) + CAPTION;
    let top = area.y + area.height.saturating_sub(used) / 2;
    let mut y = top;
    if let Some(c) = cover {
        draw_cover(frame, Rect { y, ..c }, snap.art_path.as_deref());
        y += c.height + 1;
    }
    let width = area.width as usize;
    let caption = vec![
        Line::from(Span::styled(
            fit(&snap.title, width).trim_end().to_string(),
            Style::from(BRIGHT()).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            fit(&snap.artist, width).trim_end().to_string(),
            Style::from(MUTED()),
        )),
        Line::from(Span::styled(
            fit(&snap.album, width).trim_end().to_string(),
            Style::from(DIM()),
        )),
        Line::default(),
        Line::from(Span::styled(view.lyrics.source(), Style::from(DIM()))),
    ];
    let at = Rect {
        y,
        height: CAPTION.min(area.bottom().saturating_sub(y)),
        ..area
    };
    frame.render_widget(Paragraph::new(caption), at);
}

fn draw_player(frame: &mut Frame, area: Rect, view: &View) {
    let width = area.width as usize;
    // Anything but Ready has nothing to say about a track, so it says what it
    // is doing instead — a blank player looks broken, a waiting one does not.
    if !matches!(view.stage, Stage::Ready) {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                stage_text(view.stage),
                Style::from(MUTED()),
            ))),
            area,
        );
        return;
    }

    // The right-hand column: the spectrum over the modes. It is as wide as
    // the modes at least, and gives way first when the window narrows.
    let modes = modes(view.snap);
    let modes_len: usize = modes.iter().map(|s| s.content.chars().count()).sum();
    let right = if width >= modes_len + 50 {
        SPECTRUM.min(width / 3).max(modes_len)
    } else {
        0
    };
    let left = width.saturating_sub(right + if right > 0 { 4 } else { 0 });

    let mut lines: Vec<Line> = if view.snap.title.is_empty() {
        vec![
            Line::from(Span::styled("Nothing playing", Style::from(DIM()))),
            Line::default(),
            Line::default(),
        ]
    } else {
        track_lines(view.snap, left)
    };

    if right > 0 {
        // Two rows: one row of block characters is only eight heights, and a
        // bar has to travel an eighth of its range before anything changes.
        let bars = if view.bars.iter().any(|v| *v > 0.0) {
            bars(view.bars, right, 2)
        } else {
            vec![Vec::new(); 2]
        };
        let gap = |line: &Line| " ".repeat(width.saturating_sub(line.width() + right).max(1));
        for (line, row) in lines.iter_mut().zip(bars) {
            let used: usize = row.iter().map(|s| s.content.chars().count()).sum();
            line.spans.push(Span::raw(gap(line)));
            line.spans.extend(row);
            line.spans.push(Span::raw(" ".repeat(right - used)));
        }
        if let Some(last) = lines.last_mut() {
            let pad = width.saturating_sub(last.width() + modes_len).max(1);
            last.spans.push(Span::raw(" ".repeat(pad)));
            last.spans.extend(modes);
        }
    }
    frame.render_widget(Paragraph::new(lines), area);
}

/// Title, artist and album, and the seek line, in `width` columns.
fn track_lines(snap: &Snapshot, width: usize) -> Vec<Line<'static>> {
    let text = width.saturating_sub(HANG.len());
    let title = Line::from(vec![
        Span::styled(
            format!("{:<3}", snap.glyph()),
            Style::from(ACCENT()).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            fit(&snap.title, text).trim_end().to_string(),
            Style::from(BRIGHT()).add_modifier(Modifier::BOLD),
        ),
    ]);

    let mut by = vec![
        Span::raw(HANG),
        Span::styled(snap.artist.clone(), Style::from(MUTED())),
    ];
    if !snap.album.is_empty() {
        by.push(Span::styled("  ·  ", Style::from(DIM())));
        by.push(Span::styled(snap.album.clone(), Style::from(DIM())));
    }
    // Cut as a whole, so a long album name cannot push into the spectrum.
    let by_text: String = by.iter().map(|s| s.content.as_ref()).collect();
    let by = if by_text.chars().count() > width {
        Line::from(vec![
            Span::raw(HANG),
            Span::styled(
                fit(&by_text[HANG.len()..], text).trim_end().to_string(),
                Style::from(MUTED()),
            ),
        ])
    } else {
        Line::from(by)
    };

    // The clocks bracket the meter, so the two read as one instrument.
    let now = clock(snap.position_ms);
    let total = clock(snap.duration_ms);
    let track = text.saturating_sub(now.len() + total.len() + 2);
    let seek = Line::from(vec![
        Span::raw(HANG),
        Span::styled(format!("{now} "), Style::from(BRIGHT())),
        Span::styled(meter(progress(snap), track, '━'), Style::from(ACCENT())),
        Span::styled(rest(progress(snap), track, '─'), Style::from(DIM())),
        Span::styled(format!(" {total}"), Style::from(DIM())),
    ]);
    vec![title, by, seek]
}

/// The styles a list row is drawn in: the title, the second field, the rest.
///
/// **Selection is a band, not a reversal.** Reversing a red row turned it into
/// a red slab louder than the music; a step-lighter ground under the same text
/// says "here" and leaves "playing" to the accent.
pub fn row_styles(selected: bool, playing: bool) -> (Style, Style, Style) {
    let (mut strong, mut quiet, mut faint) = if playing {
        (
            Style::from(ACCENT()).add_modifier(Modifier::BOLD),
            Style::from(ACCENT()),
            Style::from(ACCENT()),
        )
    } else {
        (
            Style::from(BRIGHT()),
            Style::from(MUTED()),
            Style::from(DIM()),
        )
    };
    if selected {
        strong = strong.bg(SURFACE()).add_modifier(Modifier::BOLD);
        quiet = quiet.bg(SURFACE());
        faint = faint.bg(SURFACE());
    }
    (strong, quiet, faint)
}

/// The first column of a row: the cursor's accent edge, or nothing.
pub fn cursor(selected: bool) -> Span<'static> {
    if selected {
        Span::styled("▌", Style::new().fg(ACCENT()).bg(SURFACE()))
    } else {
        Span::raw(" ")
    }
}

/// Share `width` between columns by weight. The last column takes whatever
/// rounding left over, so the row always ends exactly at the edge.
pub fn split(width: usize, weights: &[usize]) -> Vec<usize> {
    let total: usize = weights.iter().sum::<usize>().max(1);
    let mut out: Vec<usize> = weights.iter().map(|w| width * w / total).collect();
    let used: usize = out.iter().sum();
    if let Some(last) = out.last_mut() {
        *last += width - used;
    }
    out
}

/// Shuffle, repeat, autoplay and volume, as words: lit when on, faint when off.
fn modes(snap: &Snapshot) -> Vec<Span<'static>> {
    let word = |text: &str, on: bool| {
        Span::styled(
            text.to_string(),
            if on {
                Style::from(BRIGHT()).add_modifier(Modifier::BOLD)
            } else {
                Style::from(DIM())
            },
        )
    };
    vec![
        word("shuffle", snap.shuffle),
        Span::raw("   "),
        word(repeat_text(snap), !matches!(snap.repeat, RepeatMode::None)),
        Span::raw("   "),
        word("autoplay", snap.autoplay),
        Span::raw("   "),
        Span::styled("vol ", Style::from(DIM())),
        Span::styled(
            format!(
                "{:>3}",
                (snap.volume.clamp(0.0, 1.0) * 100.0).round() as u32
            ),
            Style::from(BRIGHT()),
        ),
    ]
}

/// One line with `left` at one end and `right` at the other.
///
/// Falls back to a single space between them when the window cannot hold both,
/// because a negative pad is a panic and a truncated clock is worse than a
/// crowded one.
fn ends(left: Vec<Span<'static>>, right: Vec<Span<'static>>, width: usize) -> Vec<Span<'static>> {
    let used: usize = left
        .iter()
        .chain(&right)
        .map(|s| s.content.chars().count())
        .sum();
    let mut out = left;
    out.push(Span::raw(" ".repeat(width.saturating_sub(used).max(1))));
    out.extend(right);
    out
}

/// The always-there row. **Nothing has to be memorised**, which is the whole
/// reason it is always there rather than behind a key.
///
/// It changes with focus, because the keys do: only the queue reorders, only
/// the browser filters. And it is built by priority and stops when the window
/// runs out, so a narrow terminal loses the least useful hint rather than
/// losing the row. Leaving and quitting are pinned to the right edge from the
/// start — a player you cannot see how to leave is worse than one with no hints.
fn key_hints(
    width: usize,
    pane: Pane,
    typing: bool,
    catalog: bool,
    recent: bool,
    grid: bool,
) -> Line<'static> {
    // **What the terminal already means.** Ctrl+C is how everybody leaves a
    // program in a terminal, and it is the right key for the one that leaves
    // the music playing. `q` is the one that takes the player with it.
    const LEAVING: [(&str, &str); 2] = [("ctrl+c", "hide"), ("q", "quit")];

    // While typing, every letter goes into the filter, so advertising the
    // transport keys would be a lie about what the keyboard does.
    let keys: Vec<(&str, &str)> = if typing && catalog {
        // **Say that this one leaves the machine.** Over the library the list
        // narrows as you type; here nothing happens until `↵`, and a box that
        // looks identical while behaving differently has to announce it.
        vec![
            ("↵", "search Apple Music"),
            ("esc", "cancel"),
            ("⌫", "back"),
        ]
    } else if typing {
        vec![("↵", "done"), ("esc", "clear"), ("⌫", "back")]
    } else if pane == Pane::Account {
        vec![
            ("c", "quality"),
            ("x", "sign out"),
            ("⇥", "tabs"),
            ("space", "play/pause"),
        ]
    } else if pane == Pane::Lyrics {
        vec![
            ("space", "play/pause"),
            ("←→", "seek"),
            ("zb", "prev/next"),
            ("⇥", "tabs"),
            ("-=", "volume"),
        ]
    } else if pane == Pane::Browser && recent {
        vec![
            ("space", "play/pause"),
            (if grid { "arrows" } else { "↑↓" }, "move"),
            ("↵", "open"),
            ("⇥", "tabs"),
            ("v", if grid { "list" } else { "covers" }),
            ("-=", "volume"),
        ]
    } else if pane == Pane::Browser {
        vec![
            ("space", "play/pause"),
            (if grid { "arrows" } else { "↑↓" }, "move"),
            ("↵", "play/open"),
            // Right after play: queueing is the other half of choosing what
            // to hear, and at the end of the line it was cut off unseen.
            ("j", "play next"),
            ("l", "add to queue"),
            ("m", "more"),
            ("⇥", "tabs"),
            ("v", if grid { "list" } else { "covers" }),
            ("R", "refresh"),
            ("/", "filter"),
            ("oO", "order"),
            ("t", "types"),
            ("esc", "back"),
        ]
    } else {
        vec![
            ("space", "play/pause"),
            ("↑↓", "move"),
            ("↵", "play"),
            ("⇥", "tabs"),
            ("d", "remove"),
            ("ik", "reorder"),
            ("-=", "volume"),
        ]
    };

    let hint = |(key, what): (&str, &str)| {
        [
            Span::styled(
                key.to_string(),
                Style::from(BRIGHT()).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" {what}"), Style::from(DIM())),
        ]
    };
    // A hint is the key, a space and the label; hints are three spaces apart.
    let cost = |(key, what): &(&str, &str)| key.chars().count() + what.chars().count() + 4;
    let right: Vec<Span> = LEAVING
        .iter()
        .enumerate()
        .flat_map(|(i, pair)| {
            let gap = Span::raw(if i == 0 { "" } else { "   " });
            std::iter::once(gap).chain(hint(*pair))
        })
        .collect();
    let reserved: usize = LEAVING.iter().map(cost).sum::<usize>() + 2;

    let mut left = Vec::new();
    let mut used = 0;
    for pair in keys {
        if used + cost(&pair) + reserved > width {
            continue;
        }
        used += cost(&pair);
        left.extend(hint(pair));
        left.push(Span::raw("   "));
    }
    Line::from(ends(left, right, width))
}

/// Cut `text` to `width` and pad it out, so a column stays a column.
///
/// Counts characters rather than bytes: an accented artist name is one column
/// per `char` here, and slicing by byte would split it.
pub fn fit(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    // The last cell is always a gap, so a full column never runs into the
    // next one; a cut text ends in `…` and keeps that gap, at exactly `width`.
    let count = text.chars().count();
    if count < width {
        return format!("{text:<width$}");
    }
    if width < 2 {
        return " ".repeat(width);
    }
    let kept: String = text.chars().take(width - 2).collect();
    format!("{kept}… ")
}

/// One cell per column, `rows` tall, in one flat colour. Returned top row
/// first, the order they are drawn in.
fn bars(levels: &[f32], width: usize, rows: usize) -> Vec<Vec<Span<'static>>> {
    const STEPS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let total = rows * STEPS.len();
    let columns = fold(levels, width);
    let colour = Style::from(MUTED());
    // Bottom row first while filling, reversed at the end — a bar fills upward
    // and it is simpler to say so than to invert the arithmetic.
    let mut out: Vec<Vec<Span<'static>>> = Vec::with_capacity(rows);
    for row in 0..rows {
        let floor = row * STEPS.len();
        out.push(
            columns
                .iter()
                .map(|&v| {
                    let height = (v.clamp(0.0, 1.0) * total as f32).round() as usize;
                    match height.saturating_sub(floor).min(STEPS.len()) {
                        0 => Span::raw(" "),
                        n => Span::styled(STEPS[n - 1].to_string(), colour),
                    }
                })
                .collect(),
        );
    }
    out.reverse();
    out
}

/// Fold the analysed bands into the columns actually on screen.
///
/// **The peak, not the average.** Averaging a band into a wider window is what
/// turns a spectrum into a smooth hump: the loud thing is the one worth seeing,
/// and it is the one an average throws away.
fn fold(levels: &[f32], width: usize) -> Vec<f32> {
    if width == 0 || levels.is_empty() {
        return Vec::new();
    }
    (0..width)
        .map(|c| {
            let from = c * levels.len() / width;
            let to = ((c + 1) * levels.len() / width)
                .max(from + 1)
                .min(levels.len());
            levels[from..to].iter().fold(0f32, |m, v| m.max(*v))
        })
        .collect()
}

/// The transport key, as a glyph: what pressing it will do, as on every player.
///
/// `busy` is its own answer rather than a kind of paused: a track that is
/// loading has not failed to start, and showing "paused" while it works is the
/// small lie that makes people press the key again.
trait Transport {
    fn glyph(&self) -> &'static str;
}

impl Transport for Snapshot {
    fn glyph(&self) -> &'static str {
        if self.busy {
            "◌"
        } else if self.playing {
            "❚❚"
        } else {
            "▶"
        }
    }
}

fn repeat_text(snap: &Snapshot) -> &'static str {
    match snap.repeat {
        RepeatMode::None => "repeat",
        RepeatMode::All => "repeat all",
        RepeatMode::One => "repeat one",
    }
}

fn progress(snap: &Snapshot) -> f64 {
    if snap.duration_ms == 0 {
        return 0.0;
    }
    (snap.position_ms as f64 / snap.duration_ms as f64).clamp(0.0, 1.0)
}

fn meter(fraction: f64, width: usize, glyph: char) -> String {
    glyph.to_string().repeat(filled(fraction, width))
}

fn rest(fraction: f64, width: usize, glyph: char) -> String {
    glyph.to_string().repeat(width - filled(fraction, width))
}

fn filled(fraction: f64, width: usize) -> usize {
    ((fraction.clamp(0.0, 1.0) * width as f64).round() as usize).min(width)
}

/// `m:ss`, or `h:mm:ss` for the rare track that needs it.
pub fn clock(ms: u64) -> String {
    let total = ms / 1000;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn stage_text(stage: &Stage) -> String {
    match stage {
        Stage::Connecting => "Starting the playback engine…".into(),
        Stage::SignedOut => "[Enter] Sign in to Apple Music".into(),
        Stage::Broken { detail } => format!("Playback unavailable: {detail}"),
        Stage::Ready => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_out_status_names_the_sign_in_key() {
        assert_eq!(
            stage_text(&Stage::SignedOut),
            "[Enter] Sign in to Apple Music"
        );
    }

    #[test]
    fn other_stage_statuses_stay_the_same() {
        assert_eq!(
            stage_text(&Stage::Connecting),
            "Starting the playback engine…"
        );
        assert_eq!(stage_text(&Stage::Ready), "");
        assert_eq!(
            stage_text(&Stage::Broken {
                detail: "failed".into()
            }),
            "Playback unavailable: failed"
        );
    }

    #[test]
    fn browser_hints_advertise_manual_refresh() {
        let text = key_hints(300, Pane::Browser, false, false, false, false)
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();

        assert!(text.contains("R refresh"));
    }

    #[test]
    fn a_silent_bar_is_a_space_rather_than_a_stub() {
        // A row of ▁ across the whole width reads as a broken meter; silence
        // should read as nothing at all.
        let glyphs = |rows: Vec<Vec<Span>>| {
            rows.iter()
                .map(|r| r.iter().map(|s| s.content.to_string()).collect::<String>())
                .collect::<Vec<_>>()
        };
        assert_eq!(glyphs(bars(&[0.0, 0.0], 2, 2)), vec!["  ", "  "]);
        // Full height fills every row; half fills the lower half only.
        assert_eq!(glyphs(bars(&[1.0], 1, 2)), vec!["█", "█"]);
        assert_eq!(glyphs(bars(&[0.5], 1, 2)), vec![" ", "█"]);
        assert_eq!(glyphs(bars(&[0.5], 1, 4)), vec![" ", " ", "█", "█"]);
    }

    #[test]
    fn the_bars_take_the_width_they_are_given() {
        // Both directions: more columns than bands, and fewer.
        let bands = [0.1, 0.9, 0.2, 0.8];
        for width in [1usize, 3, 4, 12, 80] {
            for rows in [2usize, 4, 6] {
                let drawn = bars(&bands, width, rows);
                assert_eq!(drawn.len(), rows, "row count at {width}x{rows}");
                for row in &drawn {
                    assert_eq!(row.len(), width, "row width at {width}x{rows}");
                }
            }
        }
    }

    #[test]
    fn folding_bands_keeps_the_peak_rather_than_the_average() {
        // A loud band next to quiet ones must survive the fold, or every
        // spectrum flattens into the same hump as the window narrows.
        assert_eq!(fold(&[0.0, 1.0, 0.0, 0.0], 2), vec![1.0, 0.0]);
    }

    #[test]
    fn a_fitted_text_is_exactly_as_wide_as_its_column() {
        // One cell over pushed every column after it right, and the last one —
        // the track time — off the edge of the window.
        for text in ["", "abc", "abcdef", "Something Comforting - Single"] {
            for width in 0..12 {
                assert_eq!(
                    fit(text, width).chars().count(),
                    width,
                    "{text:?} at {width}"
                );
            }
        }
        assert_eq!(fit("abcdef", 5), "abc… ");
    }

    #[test]
    fn a_clock_grows_a_field_only_when_it_needs_one() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(63_000), "1:03");
        assert_eq!(clock(3_723_000), "1:02:03");
    }

    #[test]
    fn a_meter_and_its_remainder_always_fill_the_width() {
        // Drawn as two spans in different colours, so a rounding disagreement
        // between them would make the bar change length as it played. Checked
        // at several widths now that it grows with the window.
        for width in [8usize, 25, 60, 137] {
            for pct in 0..=100 {
                let f = pct as f64 / 100.0;
                assert_eq!(
                    meter(f, width, '━').chars().count() + rest(f, width, '─').chars().count(),
                    width,
                    "at {pct}% and width {width}"
                );
            }
        }
    }

    #[test]
    fn a_track_with_no_duration_reads_as_empty_rather_than_full() {
        // MusicKit reports zero before it knows, and dividing by it would give
        // a bar that starts full and shrinks.
        let snap = Snapshot {
            duration_ms: 0,
            position_ms: 5_000,
            ..Default::default()
        };
        assert_eq!(progress(&snap), 0.0);
    }
}
