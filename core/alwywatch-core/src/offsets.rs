// SPDX-License-Identifier: AGPL-3.0-or-later
//! Subtitle and audio timing offsets, remembered per film or episode (the drift belongs to the
//! file). The subtitle offset follows the viewer to their other devices; the audio offset stays
//! on this device (sound latency depends on the hardware: Bluetooth, an amplifier…).

use crate::app::AlwyWatch;
use crate::error::Result;

/// Largest offset either way, in milliseconds.
pub const MAX_OFFSET_MS: i32 = 10_000;

/// Key prefix of the synced subtitle offsets (`settings_sync::synced`).
pub(crate) const SUB_PREFIX: &str = "suboffset.";
const AUDIO_PREFIX: &str = "audiooffset.";

/// Timing offsets of one item, in milliseconds. `subtitle_ms` > 0: subtitles later;
/// `audio_ms` > 0: sound later than the picture.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, uniffi::Record)]
pub struct SyncOffsets {
    pub subtitle_ms: i32,
    pub audio_ms: i32,
}

fn clamp(ms: i32) -> i32 {
    ms.clamp(-MAX_OFFSET_MS, MAX_OFFSET_MS)
}

fn key(prefix: &str, account_id: &str, item_id: &str) -> String {
    format!("{prefix}{account_id}.{item_id}")
}

fn read(v: Option<String>) -> i32 {
    v.and_then(|s| s.parse().ok()).map_or(0, clamp)
}

#[uniffi::export]
impl AlwyWatch {
    /// The offsets remembered for an item (film or episode) of a sign-in; zero when none.
    pub fn sync_offsets(&self, account_id: String, item_id: String) -> Result<SyncOffsets> {
        let store = self.store();
        Ok(SyncOffsets {
            subtitle_ms: read(store.setting(&key(SUB_PREFIX, &account_id, &item_id))?),
            audio_ms: read(store.setting(&key(AUDIO_PREFIX, &account_id, &item_id))?),
        })
    }

    /// Remembers an item's offsets (clamped to ±10 s); zero forgets them.
    pub fn set_sync_offsets(
        &self,
        account_id: String,
        item_id: String,
        offsets: SyncOffsets,
    ) -> Result<()> {
        for (prefix, ms) in [
            (SUB_PREFIX, offsets.subtitle_ms),
            (AUDIO_PREFIX, offsets.audio_ms),
        ] {
            let k = key(prefix, &account_id, &item_id);
            let ms = clamp(ms);
            if ms == 0 {
                if self.store().setting(&k)?.is_some() {
                    // Synced keys keep a "0" so the reset reaches the other devices.
                    if prefix == SUB_PREFIX {
                        self.set_setting(k, "0".into())?;
                    } else {
                        self.store().remove_setting(&k)?;
                    }
                }
            } else {
                self.set_setting(k, ms.to_string())?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_clamped_and_bad_ones_read_as_zero() {
        assert_eq!(read(Some("250".into())), 250);
        assert_eq!(read(Some("-99999".into())), -MAX_OFFSET_MS);
        assert_eq!(read(Some("x".into())), 0);
        assert_eq!(read(None), 0);
    }
}
