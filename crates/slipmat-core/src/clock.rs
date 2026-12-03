// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Where the track is, between the daemon's reports.
//!
//! **Real time, not reports.** The daemon passes MusicKit's position on a few
//! times a second, and adopting each one made the clock jump back and forth —
//! invisible on a seek bar, but lyrics lit word by word flickered and the
//! current line flipped between two. Here rather than in a client because
//! every client that draws a moving clock needs the same answer.
//!
//! **A report is a range, not a reading.** MusicKit rounds its position to
//! the whole second (`calculateTime(e){return Math.round(e)}` in its player),
//! so a report of 145s means the music is somewhere in 144.5–145.5s, and
//! anchoring on any single report was up to half a second off — behind or
//! ahead depending on which one won. So the clock runs on real time and is
//! only pushed back inside the range when it leaves it. Each time the reported
//! second ticks over, the music has just crossed a half second, which pins the
//! clock to within the gap between reports after a few seconds of playback.
//! A report far outside the range is a seek and is taken as it is.

use std::time::{Duration, Instant};

use crate::ipc::Snapshot;

/// More than MusicKit's rounding, less than the smallest seek a person makes
/// (the arrows move five seconds).
const DRIFT: Duration = Duration::from_millis(1_500);
/// Half the unit MusicKit rounds its position to.
const ROUNDING_MS: u64 = 500;

pub struct Clock {
    base_ms: u64,
    since: Instant,
    running: bool,
    track: Option<String>,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            base_ms: 0,
            since: Instant::now(),
            running: false,
            track: None,
        }
    }
}

impl Clock {
    pub fn now(&self) -> u64 {
        self.at(Instant::now())
    }

    fn at(&self, when: Instant) -> u64 {
        if self.running {
            self.base_ms + when.saturating_duration_since(self.since).as_millis() as u64
        } else {
            self.base_ms
        }
    }

    /// Take in a report, and say where the track is now.
    pub fn adopt(&mut self, snap: &Snapshot) -> u64 {
        self.adopt_at(snap, Instant::now())
    }

    fn adopt_at(&mut self, snap: &Snapshot, when: Instant) -> u64 {
        let running = snap.playing && !snap.busy;
        let ours = self.at(when);
        let reported = snap.position_ms;
        let (low, high) = (reported.saturating_sub(ROUNDING_MS), reported + ROUNDING_MS);
        let drift = DRIFT.as_millis() as u64;
        let continuing = running
            && self.running
            && snap.track_id == self.track
            && ours + drift >= low
            && ours <= high + drift;
        let anchor = if !continuing {
            Some(reported)
        } else if ours < low {
            Some(low)
        } else if ours > high {
            Some(high)
        } else {
            None
        };
        if let Some(ms) = anchor {
            self.base_ms = ms;
            self.since = when;
        }
        self.running = running;
        self.track = snap.track_id.clone();
        self.at(when)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(ms: u64, playing: bool) -> Snapshot {
        Snapshot {
            track_id: Some("t".into()),
            position_ms: ms,
            playing,
            ..Default::default()
        }
    }

    #[test]
    fn rounded_reports_pin_the_clock_to_the_music() {
        // The music starts at 10.3s. MusicKit reports Math.round(seconds)
        // about every 265ms; the clock must end up close to the music, not
        // half a second either side of it.
        let start = Instant::now();
        let truth = |ms: u64| 10_300 + ms;
        let mut clock = Clock::default();
        let mut worst_late = 0i64;
        for step in 0..60u64 {
            let elapsed = step * 265;
            let rounded = (truth(elapsed) + 500) / 1000 * 1000;
            let when = start + Duration::from_millis(elapsed);
            let shown = clock.adopt_at(&snap(rounded, true), when) as i64;
            let error = shown - truth(elapsed) as i64;
            // Never off by more than the rounding, from the first report.
            assert!(error.abs() <= 500, "error {error}ms at {elapsed}ms");
            if elapsed > 4_000 {
                worst_late = worst_late.max(error.abs());
            }
        }
        assert!(
            worst_late <= 265,
            "still {worst_late}ms off after four seconds"
        );
    }

    #[test]
    fn a_report_inside_its_rounding_does_not_move_the_clock() {
        let start = Instant::now();
        let mut clock = Clock::default();
        clock.adopt_at(&snap(10_000, true), start);
        let later = start + Duration::from_millis(1_000);
        // 11.0s is within half a second of where the clock is: kept.
        assert_eq!(clock.adopt_at(&snap(11_000, true), later), 11_000);
        assert_eq!(clock.adopt_at(&snap(10_600, true), later), 11_000);
    }

    #[test]
    fn a_seek_a_pause_or_a_new_track_is_adopted() {
        let start = Instant::now();
        let mut clock = Clock::default();
        clock.adopt_at(&snap(10_000, true), start);
        let t = start + Duration::from_millis(500);
        assert_eq!(clock.adopt_at(&snap(40_000, true), t), 40_000);
        assert_eq!(clock.adopt_at(&snap(40_100, false), t), 40_100);
        let mut other = snap(0, true);
        other.track_id = Some("u".into());
        assert_eq!(clock.adopt_at(&other, t), 0);
    }
}
