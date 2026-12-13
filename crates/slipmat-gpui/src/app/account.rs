// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Signing in, and the account once signed in.
//!
//! **Apple's page does the signing in; this says so before it happens.** A
//! web window appearing out of a native app is alarming as a surprise, so the
//! signed-out screen explains it first: a subscription is needed, the sign-in
//! is Apple's own, in a window of Apple's, and the password never passes
//! through Slipmat. The button then asks the daemon, which asks MusicKit.
//!
//! The account page shows only what is known without asking anyone for more:
//! signed in or not, the storefront, and the library. Apple gives a web
//! player's token no name or email, and nothing here pretends otherwise.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, StyledImage, div, px,
};
use slipmat_core::ipc::{Request, Transport};
use slipmat_core::player::fairplay::Quality;

use super::Slipmat;
use super::parts::{OneLine, label_button};
use crate::state::Place;
use crate::theme::{self, Background};
use crate::theme::{accent, base, bright, dim, muted, panel, rule, surface};

const COLUMN: f32 = 440.;

impl Slipmat {
    pub(super) fn sign_in_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let step = |n: &'static str, text: &'static str| {
            div()
                .flex()
                .gap_4()
                .child(
                    div()
                        .w(px(20.))
                        .flex_shrink_0()
                        .text_color(dim())
                        .font_weight(FontWeight::BOLD)
                        .child(n),
                )
                .child(div().text_color(muted()).child(text))
        };

        let action = if self.state.signing_in {
            div()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(div().size(px(8.)).bg(accent()))
                        .child("Waiting for Apple's sign-in window…"),
                )
                .child(
                    div()
                        .text_color(dim())
                        .text_size(px(12.))
                        .child("Finish signing in there; this screen follows on its own."),
                )
                .child(div().flex().child(label_button(
                    "sign-in-again",
                    None,
                    "Show it again",
                    false,
                    cx,
                    |this, _| this.send(Request::SignIn),
                )))
                .into_any_element()
        } else {
            div()
                .flex()
                .child(label_button(
                    "sign-in",
                    None,
                    "Sign in with Apple ID",
                    true,
                    cx,
                    |this, _| {
                        this.state.signing_in = true;
                        this.send(Request::SignIn);
                    },
                ))
                .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(COLUMN))
                    .flex()
                    .flex_col()
                    .gap_6()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(div().w(px(48.)).h(px(4.)).bg(accent()))
                            .child(
                                div()
                                    .pt_4()
                                    .text_size(px(44.))
                                    .line_height(px(48.))
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .child("Slipmat"),
                            )
                            .child(
                                div()
                                    .text_color(muted())
                                    .text_size(px(16.))
                                    .child("Apple Music, drawn natively."),
                            ),
                    )
                    .child(
                        div()
                            .py_5()
                            .border_t_1()
                            .border_b_1()
                            .border_color(rule())
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(step("1", "An active Apple Music subscription is needed."))
                            .child(step(
                                "2",
                                "Sign-in happens on Apple's own page, in a small window of Apple's.",
                            ))
                            .child(step(
                                "3",
                                "Your password goes to Apple and never through Slipmat.",
                            )),
                    )
                    .child(action),
            )
            .into_any_element()
    }

    pub(super) fn fairplay_auth_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let body = if let Some(ref prompt) = self.state.fairplay_challenge {
            div()
                .flex()
                .flex_col()
                .gap_4()
                .child(div().text_color(muted()).child(prompt.clone()))
                .child(
                    div()
                        .h(px(40.))
                        .px_4()
                        .bg(surface())
                        .flex()
                        .items_center()
                        .border_1()
                        .border_color(rule())
                        .child(self.fp_code.clone()),
                )
                .child(div().flex().child(label_button(
                    "fp-submit-code",
                    None,
                    "Submit",
                    true,
                    cx,
                    |this, cx| this.fairplay_submit_code(cx),
                )))
                .into_any_element()
        } else if self.state.fairplay_authenticating {
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().size(px(8.)).bg(accent()))
                .child("Authenticating with Apple…")
                .into_any_element()
        } else {
            let mut form = div()
                .flex()
                .flex_col()
                .gap_4()
                .child(div().text_color(muted()).child(
                    "FairPlay playback needs your Apple ID. \
                             The credentials go to Apple and are not stored.",
                ));

            if let Some(ref err) = self.state.fairplay_error {
                form = form.child(
                    div()
                        .px_3()
                        .py_2()
                        .bg(surface())
                        .text_color(accent())
                        .child(err.clone()),
                );
            }

            form.child(
                div()
                    .h(px(40.))
                    .px_4()
                    .bg(surface())
                    .flex()
                    .items_center()
                    .border_1()
                    .border_color(rule())
                    .child(self.fp_username.clone()),
            )
            .child(
                div()
                    .h(px(40.))
                    .px_4()
                    .bg(surface())
                    .flex()
                    .items_center()
                    .border_1()
                    .border_color(rule())
                    .child(self.fp_password.clone()),
            )
            .child(div().flex().child(label_button(
                "fp-sign-in",
                None,
                "Sign in",
                true,
                cx,
                |this, cx| this.fairplay_submit(cx),
            )))
            .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(COLUMN))
                    .flex()
                    .flex_col()
                    .gap_6()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(div().w(px(48.)).h(px(4.)).bg(accent()))
                            .child(
                                div()
                                    .pt_4()
                                    .text_size(px(28.))
                                    .line_height(px(32.))
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .child("FairPlay Sign In"),
                            ),
                    )
                    .child(body),
            )
            .into_any_element()
    }

    pub(super) fn account_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let account = self.state.account.clone().unwrap_or_default();
        let region = match (&account.region, &account.storefront) {
            (Some(name), Some(code)) => format!("{name} ({})", code.to_uppercase()),
            (None, Some(code)) => code.to_uppercase(),
            _ => "—".into(),
        };
        let status = if account.signed_in {
            "Signed in · subscription active"
        } else {
            "Not signed in"
        };

        let section = |title: &'static str| {
            div()
                .pt_7()
                .pb_3()
                .text_size(px(11.))
                .font_weight(FontWeight::BOLD)
                .text_color(dim())
                .child(title)
        };
        let row = |label: &'static str, value: String, marked: bool| {
            div()
                .h(px(44.))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(rule())
                .child(div().w(px(140.)).text_color(muted()).child(label))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .when(marked, |d| d.child(div().size(px(8.)).bg(accent())))
                        .child(value),
                )
        };
        let stat = |n: usize, what: &'static str| {
            div()
                .flex_1()
                .p_4()
                .bg(panel())
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(28.))
                        .font_weight(FontWeight::EXTRA_BOLD)
                        .child(n.to_string()),
                )
                .child(div().text_color(muted()).text_size(px(12.)).child(what))
        };

        let confirming = self.confirm_sign_out;
        let sign_out = div()
            .flex()
            .gap_3()
            .child(
                div()
                    .id("sign-out")
                    .h(px(36.))
                    .px_5()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(confirming, |d| d.bg(accent()).text_color(base()))
                    .when(!confirming, |d| d.bg(surface()).text_color(accent()))
                    .child(if confirming {
                        "Click again to sign out"
                    } else {
                        "Sign out"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.confirm_sign_out {
                            this.confirm_sign_out = false;
                            this.send(Request::SignOut);
                        } else {
                            this.confirm_sign_out = true;
                        }
                        cx.notify();
                    })),
            )
            .when(confirming, |d| {
                d.child(
                    div()
                        .id("sign-out-cancel")
                        .h(px(36.))
                        .px_4()
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .text_color(muted())
                        .hover(|d| d.bg(surface()))
                        .child("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_sign_out = false;
                            cx.notify();
                        })),
                )
            });

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.heading(
                "APPLE MUSIC",
                "Account".into(),
                "Subscription, library and appearance".into(),
                None,
            ))
            .child(
                div()
                    .id("account-body")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_7()
                    .pb_8()
                    .max_w(px(760.))
                    .child(section("APPLE MUSIC"))
                    .child(row("Status", status.into(), account.signed_in))
                    .child(row("Region", region, false))
                    .child(section("LIBRARY"))
                    .child(
                        div()
                            .flex()
                            .gap_3()
                            .child(stat(account.songs, "songs"))
                            .child(stat(account.albums, "albums"))
                            .child(stat(account.artists, "artists"))
                            .child(stat(account.playlists, "playlists")),
                    )
                    .when_some(self.state.snap.quality, |d, chosen| {
                        d.child(section("PLAYBACK"))
                            .child(self.qualities(chosen, cx))
                    })
                    .child(section("APPEARANCE"))
                    .child(self.backgrounds(cx))
                    .child(self.app_icon_row(cx))
                    .child(section("SESSION"))
                    .child(div().pb_4().text_color(muted()).child(
                        "Your sign-in lives in the playback engine's own session, the way \
                                 a browser keeps one. Slipmat stores no password and no token. \
                                 Signing out forgets the library on this computer too.",
                    ))
                    .child(sign_out),
            )
            .into_any_element()
    }

    /// The four renditions, the chosen one marked. Applies from the next
    /// track: restarting the current one to change it would be a skip back.
    fn qualities(&self, chosen: Quality, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div().flex().flex_col();
        for quality in Quality::ALL {
            let on = quality == chosen;
            let (what, why) = match quality {
                Quality::Lossless => (
                    "ALAC, up to 24-bit/48 kHz · about 2 Mbps",
                    "Steps down to AAC by itself while the network cannot keep up.",
                ),
                Quality::High => ("AAC 256 kbps", "What the web player streams."),
                Quality::Standard => ("AAC 128 kbps", ""),
                Quality::Efficient => ("HE-AAC 64 kbps", "For a slow or metered connection."),
            };
            list = list.child(
                div()
                    .id(quality.as_str())
                    .py_3()
                    .flex()
                    .items_center()
                    .gap_3()
                    .border_b_1()
                    .border_color(rule())
                    .cursor_pointer()
                    .hover(|d| d.bg(surface()))
                    .child(
                        div()
                            .size(px(8.))
                            .when(on, |d| d.bg(accent()))
                            .when(!on, |d| d.border_1().border_color(rule())),
                    )
                    .child(
                        div()
                            .w(px(110.))
                            .text_color(if on { bright() } else { muted() })
                            .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(quality.label()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(what)
                            .when(!why.is_empty(), |d| {
                                d.child(div().text_size(px(12.)).text_color(dim()).child(why))
                            }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send(Request::Transport(Transport::SetQuality { quality }));
                        cx.notify();
                    })),
            );
        }
        div().flex().flex_col().gap_2().child(list).child(
            div()
                .text_size(px(12.))
                .text_color(dim())
                .child("A change applies from the next track."),
        )
    }

    /// The backgrounds as swatches, each a small picture of itself: its
    /// ground, its panel down the side, and the accent. The chosen one is
    /// outlined in the accent.
    fn backgrounds(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let chosen = theme::background();
        let mut row = div().flex().flex_wrap().gap_3();
        for background in Background::ALL {
            let on = background == chosen;
            row = row.child(
                div()
                    .id(background.name())
                    .flex()
                    .flex_col()
                    .gap_2()
                    .cursor_pointer()
                    .child(
                        div()
                            .w(px(88.))
                            .h(px(60.))
                            .p(px(2.))
                            .border_2()
                            .border_color(if on { accent() } else { rule() })
                            .child(self.swatch_face(background)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(if on { bright() } else { muted() })
                            .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(background.name()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // A picture has to be chosen before it can be shown.
                        if background == Background::Image && this.settings.image.is_none() {
                            this.choose_image(cx);
                        } else {
                            this.set_background(background, cx);
                        }
                    })),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(row)
            .when(chosen == Background::Image, |d| {
                d.child(
                    div().flex().child(
                        div()
                            .id("choose-image")
                            .h(px(32.))
                            .px_4()
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .bg(surface())
                            .child("Choose another picture…")
                            .on_click(cx.listener(|this, _, _, cx| this.choose_image(cx))),
                    ),
                )
            })
    }

    /// The app's icon: what it is now, and the way to change it or go back.
    fn app_icon_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self
            .app_icon
            .clone()
            .or_else(|| {
                slipmat_core::paths::dev_icons().map(|d| {
                    d.join(format!(
                        "hicolor/scalable/apps/{}.svg",
                        slipmat_core::APP_ID
                    ))
                })
            })
            .filter(|p| p.is_file());
        let face = match shown {
            Some(path) => gpui::img(path).size_full().into_any_element(),
            None => div().size_full().bg(surface()).into_any_element(),
        };
        let mut buttons = div().flex().gap_2().child(label_button(
            "choose-icon",
            None,
            "Choose an icon…",
            false,
            cx,
            |this, cx| this.choose_app_icon(cx),
        ));
        if self.app_icon.is_some() {
            buttons = buttons.child(label_button(
                "reset-icon",
                None,
                "Use the original",
                false,
                cx,
                |this, cx| this.reset_app_icon(cx),
            ));
        }
        div()
            .pt_2()
            .flex()
            .items_center()
            .gap_4()
            .child(div().size(px(56.)).flex_shrink_0().child(face))
            .child(
                div().flex().flex_col().gap_2().child(buttons).child(
                    div()
                        .text_size(px(12.))
                        .text_color(dim())
                        .child(match &self.icon_failed {
                            Some(why) => why.clone(),
                            None => "A square PNG or JPEG. Shown in the launcher, the taskbar \
                                     and the tray."
                                .to_string(),
                        }),
                ),
            )
    }

    /// What a swatch shows: the picture for `Image`, else a small drawing of
    /// the background's ground, panel and accent.
    fn swatch_face(&self, background: Background) -> AnyElement {
        match (background, &self.backdrop) {
            (Background::Image, Some(path)) => gpui::img(path.clone())
                .size_full()
                .object_fit(gpui::ObjectFit::Cover)
                .into_any_element(),
            (Background::Image, None) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(surface())
                .text_color(muted())
                .text_size(px(18.))
                .child("+")
                .into_any_element(),
            _ => {
                let (ground, side) = theme::swatch(background);
                div()
                    .size_full()
                    .flex()
                    .bg(ground)
                    .child(div().w(px(18.)).h_full().bg(side))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .items_end()
                            .p_2()
                            .child(div().size(px(10.)).bg(accent())),
                    )
                    .into_any_element()
            }
        }
    }

    /// The foot of the sidebar: who is signed in, and the way to the account.
    pub(super) fn account_chip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let account = self.state.account.clone().unwrap_or_default();
        let on = self.state.place == Place::Account;
        let mark = account
            .storefront
            .as_deref()
            .map_or("—".to_string(), str::to_uppercase);
        div()
            .id("account-chip")
            .flex_shrink_0()
            .px_4()
            .py_3()
            .flex()
            .items_center()
            .gap_3()
            .border_t_1()
            .border_color(rule())
            .cursor_pointer()
            .when(on, |d| d.bg(surface()))
            .hover(|d| d.bg(surface()))
            .child(
                div()
                    .size(px(32.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if account.signed_in {
                        accent()
                    } else {
                        surface()
                    })
                    .text_color(if account.signed_in { base() } else { dim() })
                    .text_size(px(11.))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .child(mark),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(
                        div()
                            .text_color(if on { bright() } else { muted() })
                            .font_weight(FontWeight::SEMIBOLD)
                            .one_line()
                            .child("Apple Music"),
                    )
                    .child(div().text_color(dim()).text_size(px(11.)).child(
                        if account.signed_in {
                            "Signed in"
                        } else {
                            "Not signed in"
                        },
                    )),
            )
            .on_click(cx.listener(|this, _, _, cx| this.go(Place::Account, cx)))
    }
}
