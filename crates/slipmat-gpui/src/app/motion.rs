// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Moving between pages: the old one leaves, then the new one arrives.
//!
//! **Both halves, and in a direction.** A page that only fades in still
//! *vanishes* — the last one is gone in a frame — and that cut is what read as
//! abrupt. So a change of place is two short moves: the page on screen leaves
//! (a fade and a slide away), and only then is the change made and the next
//! page arrives from the other side. Opening an album goes forward, to the
//! right; going back reverses it; the sidebar's places swap in place.
//!
//! Short on purpose, and paid only while moving: the leaving half asks for
//! frames until it is done, the arriving half is gpui's own animation, and
//! nothing runs once a page has settled.

use std::time::{Duration, Instant};

use gpui::{
    AnimationExt, AnyElement, Context, IntoElement, ParentElement, Styled, Window, div, px,
};
use slipmat_core::entry::Entry;

use super::Slipmat;
use crate::state::Place;

/// How long the page on screen takes to leave, and the next to arrive.
const LEAVE: Duration = Duration::from_millis(90);
const ARRIVE: Duration = Duration::from_millis(200);
/// How far a page travels sideways when moving forward or back.
const TRAVEL: f32 = 28.;
/// How far it settles vertically when swapping in place.
const SETTLE: f32 = 12.;

/// Which way the window is moving.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(super) enum Way {
    /// Into something: an album, a playlist, an artist.
    Forward,
    /// Out of it again.
    Back,
    /// From one place in the sidebar to another.
    #[default]
    Across,
}

/// Where the window is going once the page on screen has left.
pub(super) enum Nav {
    Place(Place),
    Open(Box<Entry>),
    Back,
}

pub(super) struct Leaving {
    began: Instant,
    way: Way,
    then: Nav,
}

impl Slipmat {
    /// Go somewhere, by way of the page on screen leaving first. A second
    /// request while one is leaving takes its place: the last click wins,
    /// without waiting for a queue of transitions to play out.
    pub(super) fn navigate(&mut self, then: Nav, way: Way, cx: &mut Context<Self>) {
        match &mut self.leaving {
            Some(leaving) => {
                leaving.then = then;
                leaving.way = way;
            }
            None => {
                self.leaving = Some(Leaving {
                    began: Instant::now(),
                    way,
                    then,
                })
            }
        }
        cx.notify();
    }

    /// Called as the window draws: once the leaving half is over, make the
    /// change and let the next page arrive; until then, ask for frames.
    pub(super) fn step_leaving(&mut self, window: &mut Window, cx: &mut Context<Self>) -> f32 {
        let Some(leaving) = &self.leaving else {
            return 0.;
        };
        let t = (leaving.began.elapsed().as_secs_f32() / LEAVE.as_secs_f32()).min(1.);
        if t < 1. {
            window.request_animation_frame();
            return t;
        }
        let Some(Leaving { way, then, .. }) = self.leaving.take() else {
            return 0.;
        };
        self.arriving = way;
        self.arrival += 1;
        match then {
            Nav::Place(place) => self.go_now(place, cx),
            Nav::Open(entry) => self.open_now(*entry, cx),
            Nav::Back => self.state.close_page(),
        }
        0.
    }

    /// The page on screen, leaving: `t` of the way out, eased **out**.
    ///
    /// It used to ease in, starting gently — and a click whose first frames
    /// barely move reads as a click that was not heard. The answer to a click
    /// has to be visible in the first frame after it.
    pub(super) fn leaving_style(&self, page: AnyElement, t: f32) -> AnyElement {
        let way = self.leaving.as_ref().map_or(Way::Across, |l| l.way);
        let eased = 1. - (1. - t) * (1. - t);
        let (dx, dy) = match way {
            Way::Forward => (-TRAVEL * 0.6 * eased, 0.),
            Way::Back => (TRAVEL * 0.6 * eased, 0.),
            Way::Across => (0., -SETTLE * 0.6 * eased),
        };
        div()
            .size_full()
            .opacity(1. - eased)
            .ml(px(dx))
            .mt(px(dy))
            .child(page)
            .into_any_element()
    }

    /// The page arriving, from the side the window is moving towards. Keyed
    /// by each arrival, so it plays once per change and never on a redraw.
    pub(super) fn arriving_style(&self, page: AnyElement) -> impl IntoElement {
        let way = self.arriving;
        div().size_full().child(page).with_animation(
            gpui::ElementId::Name(format!("arrive-{}", self.arrival).into()),
            gpui::Animation::new(ARRIVE).with_easing(gpui::ease_out_quint()),
            move |page, t| {
                let rest = 1. - t;
                let (dx, dy) = match way {
                    Way::Forward => (TRAVEL * rest, 0.),
                    Way::Back => (-TRAVEL * rest, 0.),
                    Way::Across => (0., SETTLE * rest),
                };
                page.opacity(t).ml(px(dx)).mt(px(dy))
            },
        )
    }
}
