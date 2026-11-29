// SPDX-License-Identifier: AGPL-3.0-or-later
//! The subtitle offset of a film or episode, the same as in the apps (core `offsets.rs`):
//! `suboffset.<sign-in>.<item>` = milliseconds (> 0: subtitles later), ±10 s at most, shared
//! through the AlwyWatch server's synced settings. No audio offset here: a browser can't delay
//! the sound of a video on its own.

use std::collections::HashMap;

use i18n::tr;
use media_api::Session;

use crate::state;

/// Every `suboffset.*` value known here: "change time ␟ value", as the server keeps them.
pub const STORE: &str = "aw.suboffset";
/// Key prefix of the synced subtitle offsets.
pub const PREFIX: &str = "suboffset.";
/// Largest offset either way, in milliseconds.
pub const MAX_MS: i32 = 10_000;
/// One press of − or +.
pub const STEP_MS: i32 = 50;
const SEP: char = '\u{1f}';

fn key(s: &Session, item_id: &str) -> String {
    format!("{PREFIX}{}.{item_id}", crate::tracks::account_id(s))
}

/// A stored value ("time ␟ ms") as milliseconds; zero when unreadable.
fn read(v: &str) -> i32 {
    v.split_once(SEP)
        .and_then(|(_, ms)| ms.parse::<i32>().ok())
        .map_or(0, |ms| ms.clamp(-MAX_MS, MAX_MS))
}

/// The item's subtitle offset (ms); zero when none.
pub fn get(s: &Session, item_id: &str) -> i32 {
    state::load::<HashMap<String, String>>(STORE)
        .unwrap_or_default()
        .get(&key(s, item_id))
        .map_or(0, |v| read(v))
}

/// Remembers the item's subtitle offset (clamped), and shares it a moment later. Zero keeps a
/// "0" when one was set, so the reset reaches the other devices too.
pub fn set(s: &Session, item_id: &str, ms: i32) -> i32 {
    let ms = ms.clamp(-MAX_MS, MAX_MS);
    let mut store = state::load::<HashMap<String, String>>(STORE).unwrap_or_default();
    let k = key(s, item_id);
    if ms == 0 && !store.contains_key(&k) {
        return 0;
    }
    store.insert(k, format!("{}{SEP}{ms}", js_sys::Date::now() as i64));
    state::save(STORE, &store);
    leptos::task::spawn_local(async {
        state::sleep(1500).await;
        let _ = crate::sync::sync().await;
    });
    ms
}

/// The offset as shown: "+150 ms", "−1,25 s" (the app language's decimal separator).
pub fn label(ms: i32) -> String {
    let sign = match ms.signum() {
        1 => "+",
        -1 => "\u{2212}",
        _ => "",
    };
    let abs = ms.unsigned_abs();
    if abs < 1000 {
        let value = format!("{sign}{abs}");
        tr!("{value} ms", value = value)
    } else {
        let places = if abs.is_multiple_of(1000) {
            0
        } else if abs.is_multiple_of(100) {
            1
        } else {
            2
        };
        let value = format!("{sign}{}", state::decimal(f64::from(abs) / 1000.0, places));
        tr!("{value} s", value = value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_values_read_clamped() {
        assert_eq!(read("1\u{1f}250"), 250);
        assert_eq!(read("1\u{1f}-99999"), -MAX_MS);
        assert_eq!(read("1\u{1f}x"), 0);
        assert_eq!(read("250"), 0);
    }
}
