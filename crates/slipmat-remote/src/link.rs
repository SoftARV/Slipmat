// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! One daemon connection per HTTP request.
//!
//! **Subscribed, because the answers are broadcast.** `search` and `open`
//! publish their results to every subscriber rather than replying on the
//! connection that asked, so a request is answered by waiting for the event
//! that matches it — `Results` by its query, `Page` by its id.
//!
//! `Error` events carry no request id, so one that arrives while we wait is
//! taken to be ours. Another client failing at the same instant would be
//! misreported here; a correlation tag on `Request` is the fix if it matters.

use std::path::Path;
use std::time::Duration;

use slipmat_core::ipc::{Event, Request, Snapshot, Stage};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

/// Why a request could not be done, in a form Siri can say.
#[derive(Debug)]
pub enum Failure {
    /// The daemon is not there and could not be started.
    Offline(String),
    /// Starting up, or signed out: nothing to do but wait or sign in.
    NotReady(&'static str),
    /// The daemon said no.
    Refused(String),
    /// The daemon did not answer in time.
    Slow,
    /// What was asked for could not be read.
    BadInput(String),
    /// A search or a pick that matched nothing.
    NotFound(String),
    /// A pick naming a row of a list that has since been replaced.
    Stale,
    /// Nothing is queued, so there is nothing to skip, jump to or resume.
    Idle,
}

impl Failure {
    pub fn speech(&self) -> String {
        match self {
            Self::Offline(_) => "連不上電腦上的 Slipmat".into(),
            Self::NotReady(why) => (*why).into(),
            Self::Refused(detail) => format!("Slipmat 回報錯誤：{detail}"),
            Self::Slow => "Slipmat 沒有及時回應，稍後再試".into(),
            Self::BadInput(detail) => format!("請求的格式不對：{detail}"),
            Self::NotFound(what) => format!("找不到「{what}」"),
            Self::Stale => "這首不在剛剛列出的清單裡，請重新搜尋".into(),
            Self::Idle => "目前沒有在播放，先點一首歌吧".into(),
        }
    }

    /// What the daemon or the system actually said, for a person debugging.
    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Offline(detail) | Self::BadInput(detail) => Some(detail),
            _ => None,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Offline(_) => "offline",
            Self::NotReady(_) => "notReady",
            Self::Refused(_) => "refused",
            Self::Slow => "timeout",
            Self::BadInput(_) => "badInput",
            Self::NotFound(_) => "notFound",
            Self::Stale => "stale",
            Self::Idle => "idle",
        }
    }
}

pub struct Conn {
    lines: Lines<BufReader<OwnedReadHalf>>,
    write: OwnedWriteHalf,
    /// The newest snapshot seen on this connection.
    pub snapshot: Snapshot,
}

/// How long an answer the daemon gives from memory may take.
pub const PROMPT: Duration = Duration::from_secs(3);
/// How long anything that goes to Apple may take. Below Siri's own patience.
pub const NETWORK: Duration = Duration::from_secs(8);

impl Conn {
    /// Connect, starting the daemon if it is not running — an iPhone asking
    /// for music is as good a reason to start it as a window opening.
    pub async fn open(daemon: &Path) -> Result<Self, Failure> {
        let daemon = daemon.to_owned();
        let std = tokio::task::spawn_blocking(move || slipmat_core::ipc::connect_or_spawn(&daemon))
            .await
            .map_err(|err| Failure::Offline(err.to_string()))?
            .map_err(|err| Failure::Offline(err.to_string()))?;
        std.set_nonblocking(true)
            .map_err(|err| Failure::Offline(err.to_string()))?;
        let stream = UnixStream::from_std(std).map_err(|err| Failure::Offline(err.to_string()))?;
        let (read, write) = stream.into_split();

        let mut conn = Self {
            lines: BufReader::new(read).lines(),
            write,
            snapshot: Snapshot::default(),
        };
        conn.send(&Request::Subscribe).await?;
        conn.snapshot = conn
            .wait(PROMPT, |event| match event {
                Event::Snapshot(s) => Some(s),
                _ => None,
            })
            .await?;
        Ok(conn)
    }

    pub async fn send(&mut self, request: &Request) -> Result<(), Failure> {
        let mut line =
            serde_json::to_vec(request).map_err(|err| Failure::BadInput(err.to_string()))?;
        line.push(b'\n');
        self.write
            .write_all(&line)
            .await
            .map_err(|err| Failure::Offline(err.to_string()))
    }

    async fn next(&mut self) -> Result<Event, Failure> {
        loop {
            let line = self
                .lines
                .next_line()
                .await
                .map_err(|err| Failure::Offline(err.to_string()))?
                .ok_or_else(|| Failure::Offline("the daemon hung up".into()))?;
            match serde_json::from_str(&line) {
                Ok(event) => return Ok(event),
                // A daemon newer than this bridge: skip what we cannot read
                // rather than fail a request that never asked for it.
                Err(err) => tracing::debug!(?err, "unreadable event skipped"),
            }
        }
    }

    /// Wait for the first event `pick` accepts. An `Error` ends the wait.
    pub async fn wait<T>(
        &mut self,
        within: Duration,
        mut pick: impl FnMut(Event) -> Option<T>,
    ) -> Result<T, Failure> {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            let event = tokio::time::timeout_at(deadline, self.next())
                .await
                .map_err(|_| Failure::Slow)??;
            if let Event::Snapshot(s) = &event {
                self.snapshot = s.clone();
            }
            if let Event::Error { detail } = event {
                return Err(Failure::Refused(detail));
            }
            if let Some(found) = pick(event) {
                return Ok(found);
            }
        }
    }

    /// The snapshot once `done` holds of it, or the latest one when time runs
    /// out — a command whose echo is slow has still been sent.
    pub async fn settle(
        &mut self,
        within: Duration,
        done: impl Fn(&Snapshot) -> bool,
    ) -> Result<Snapshot, Failure> {
        let waited = self
            .wait(within, |event| match event {
                Event::Snapshot(s) if done(&s) => Some(s),
                _ => None,
            })
            .await;
        match waited {
            Ok(snapshot) => Ok(snapshot),
            Err(Failure::Slow) => Ok(self.snapshot.clone()),
            Err(err) => Err(err),
        }
    }

    pub async fn stage(&mut self) -> Result<Stage, Failure> {
        self.send(&Request::Stage).await?;
        self.wait(PROMPT, |event| match event {
            Event::Stage(stage) => Some(stage),
            _ => None,
        })
        .await
    }

    /// Succeeds once the daemon can reach Apple, waiting out a startup.
    pub async fn ready(&mut self) -> Result<(), Failure> {
        let mut stage = self.stage().await?;
        if stage == Stage::Connecting {
            stage = self
                .wait(NETWORK, |event| match event {
                    Event::Stage(s) if s != Stage::Connecting => Some(s),
                    _ => None,
                })
                .await
                .map_err(|err| match err {
                    Failure::Slow => Failure::NotReady("Slipmat 還在啟動，稍後再試"),
                    other => other,
                })?;
        }
        match stage {
            Stage::Ready => Ok(()),
            Stage::SignedOut => Err(Failure::NotReady(
                "Slipmat 還沒登入 Apple Music，請先在電腦上登入",
            )),
            Stage::Broken { detail } => Err(Failure::Refused(detail)),
            Stage::Connecting => Err(Failure::NotReady("Slipmat 還在啟動，稍後再試")),
        }
    }
}
