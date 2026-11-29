// SPDX-License-Identifier: AGPL-3.0-or-later
//! Subtitle and audio timing in the player's tracks panel: − / + by 50 ms, remembered per film
//! or episode by the core (`sync_offsets`: the subtitle offset follows the viewer to their
//! other devices, the audio offset stays on this computer).

use std::time::Duration;

use alwywatch_core::SyncOffsets;
use i18n::tr;

use super::{APP, App};

/// One press of − / + (and ← / → on the panel's line).
const STEP_MS: i32 = 50;
/// The core's limit either way.
const MAX_MS: i32 = 10_000;
/// Saved this long after the last press (a run of presses is one write, one sync).
const SAVE_AFTER: Duration = Duration::from_secs(1);

/// The playing item's offsets.
pub(super) struct Playing {
    account: String,
    item: String,
    now: SyncOffsets,
    /// Changed since the last save.
    unsaved: bool,
}

/// "+150 ms", "0 ms", "−1.25 s" ("−1,25 s" in French): under a second in milliseconds, else
/// in seconds with the decimals needed (steps are 50 ms: two at most).
pub(super) fn offset_label(ms: i32) -> String {
    let sign = match ms.signum() {
        1 => "+",
        -1 => "\u{2212}",
        _ => "",
    };
    let abs = ms.unsigned_abs();
    if abs < 1000 {
        return tr!("{value} ms", value = format!("{sign}{abs}"));
    }
    let places = if abs.is_multiple_of(1000) {
        0
    } else if abs.is_multiple_of(100) {
        1
    } else {
        2
    };
    let secs = i18n::decimal(f64::from(abs) / 1000.0, places);
    tr!("{value} s", value = format!("{sign}{secs}"))
}

/// `now` after a press: "50" / "-50" add, "reset" goes back to zero; within the limits.
fn stepped(now: i32, arg: &str) -> Option<i32> {
    if arg == "reset" {
        return Some(0);
    }
    let step: i32 = arg.parse().ok()?;
    Some((now + step.clamp(-STEP_MS, STEP_MS)).clamp(-MAX_MS, MAX_MS))
}

impl App {
    /// A title starts playing with `offsets` (already given to mpv): the panel shows them.
    pub(super) fn player_offsets_start(&self, account: &str, item: &str, offsets: SyncOffsets) {
        self.state.borrow_mut().player_offsets = Some(Playing {
            account: account.to_owned(),
            item: item.to_owned(),
            now: offsets,
            unsaved: false,
        });
        self.show_offsets(offsets);
    }

    /// The player closes (or the next episode follows): a change not saved yet is, now.
    pub(super) fn player_offsets_end(&self) {
        self.offsets_timer.stop();
        self.save_offsets();
        self.state.borrow_mut().player_offsets = None;
    }

    /// − / + / Reset of the subtitle (`sub`) or audio offset: mpv follows at once, the value
    /// is saved a second after the last press.
    pub(super) fn player_offset(&self, sub: bool, arg: &str) {
        let now = {
            let mut st = self.state.borrow_mut();
            let Some(p) = st.player_offsets.as_mut() else {
                return;
            };
            let field = if sub {
                &mut p.now.subtitle_ms
            } else {
                &mut p.now.audio_ms
            };
            let Some(v) = stepped(*field, arg).filter(|v| v != field) else {
                return;
            };
            *field = v;
            p.unsaved = true;
            p.now
        };
        if let Some(m) = self.state.borrow().player_mpv.clone() {
            let (prop, ms) = if sub {
                ("sub-delay", now.subtitle_ms)
            } else {
                ("audio-delay", now.audio_ms)
            };
            let _ = m.command(&["set", prop, &crate::player::delay_secs(ms)]);
        }
        self.show_offsets(now);
        self.offsets_timer
            .start(slint::TimerMode::SingleShot, SAVE_AFTER, || {
                if let Some(t) = APP.with(|a| a.borrow().upgrade()) {
                    t.save_offsets();
                }
            });
    }

    fn save_offsets(&self) {
        let Some((account, item, now)) =
            self.state
                .borrow_mut()
                .player_offsets
                .as_mut()
                .and_then(|p| {
                    std::mem::take(&mut p.unsaved)
                        .then(|| (p.account.clone(), p.item.clone(), p.now))
                })
        else {
            return;
        };
        let _ = self.core.set_sync_offsets(account, item, now);
    }

    fn show_offsets(&self, o: SyncOffsets) {
        let ui = self.ui();
        ui.set_player_sub_offset(o.subtitle_ms);
        ui.set_player_audio_offset(o.audio_ms);
        ui.set_player_sub_offset_label(offset_label(o.subtitle_ms).into());
        ui.set_player_audio_offset_label(offset_label(o.audio_ms).into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_in_milliseconds_then_seconds() {
        assert_eq!(offset_label(0), "0 ms");
        assert_eq!(offset_label(150), "+150 ms");
        assert_eq!(offset_label(-950), "\u{2212}950 ms");
        assert_eq!(offset_label(1000), "+1 s");
        assert_eq!(offset_label(-1500), "\u{2212}1.5 s");
        assert_eq!(offset_label(-1250), "\u{2212}1.25 s");
        assert_eq!(offset_label(10_000), "+10 s");
    }

    #[test]
    fn steps_stay_within_the_limits() {
        assert_eq!(stepped(0, "50"), Some(50));
        assert_eq!(stepped(0, "-50"), Some(-50));
        assert_eq!(stepped(1200, "reset"), Some(0));
        assert_eq!(stepped(9_980, "50"), Some(MAX_MS));
        assert_eq!(stepped(-MAX_MS, "-50"), Some(-MAX_MS));
        // One press is one step, whatever is asked.
        assert_eq!(stepped(0, "5000"), Some(50));
        assert_eq!(stepped(0, "x"), None);
    }
}
