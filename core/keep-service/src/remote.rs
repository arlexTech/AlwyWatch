// SPDX-License-Identifier: AGPL-3.0-or-later
//! Play on the TV: a phone starts a title on the same person's AlwyWatch TV and controls it.
//!
//! While AlwyWatch is open on a TV with a profile, the TV long-polls `listen`: that is both its
//! presence (the person's phones list it) and how it receives commands. It reports what it
//! plays with `report`; the phone shows it in its remote and long-polls `state`. Only the
//! same person (any of their linked sign-ins) sees or controls their TVs; for everyone else a
//! device answers 404, like an unknown one.
//!
//! - `GET /v1/remote/listen?device={id}&name={name}&after={seq}` (TV) → [`RemoteCommands`]:
//!   commands past `after`, as soon as there are any or after about 25 s. `after=0` answers at
//!   once with the current `last_seq` and no commands (nothing sent before the TV was there).
//! - `PUT /v1/remote/devices/{id}/state` (TV) with [`RemoteReport`] → 204.
//! - `DELETE /v1/remote/devices/{id}` (TV, leaving) → 204.
//! - `GET /v1/remote/devices` (phone) → `Vec<`[`RemoteDevice`]`>`: my TVs there now.
//! - `POST /v1/remote/devices/{id}/commands` (phone) with [`RemoteCommand`] (`seq` ignored) →
//!   204; 404 when the TV is gone.
//! - `GET /v1/remote/devices/{id}/state?after={version}` (phone) → [`RemoteState`], as soon as
//!   `version` differs from `after` or after about 25 s; 404 when the TV is gone.
//!
//! - `PUT /v1/remote/devices/{id}/direct` (TV) with [`RemoteDirect`] → 204: how a phone on the
//!   same network reaches the TV directly (see [`direct`]); only the person's phones get it,
//!   with the devices list.
//!
//! Everything lives in the server's memory: a TV that stops listening for a minute is gone.
//! Full protocol: `docs/keep-protocol.md` ("Play on the TV").

use serde::{Deserialize, Serialize};

use crate::together::TogetherMedia;

macro_rules! record {
    ($(#[$m:meta])* pub struct $name:ident { $($body:tt)* }) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
        pub struct $name { $($body)* }
    };
}

/// How long `listen` and `state` hold a request without change.
pub const WAIT_SECS: u64 = 25;
/// A TV that has not listened for this long is gone.
pub const DEVICE_TTL_SECS: u64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
pub enum RemoteAction {
    /// Start `media` (at `position_ms` when given, else where the TV's server says).
    Play,
    Pause,
    Resume,
    /// Go to `position_ms`.
    Seek,
    /// Close the player.
    Stop,
    /// Audio track `index` (an index of [`RemoteState::audio`]).
    Audio,
    /// Subtitle track `index` (of [`RemoteState::subtitles`]); none: subtitles off.
    Subtitles,
    /// Skip what [`RemoteReport::skip`] names (intro, credits…).
    Skip,
    /// The next episode (or, at a movie's end, its suggestion).
    Next,
    /// The previous episode.
    Previous,
    /// Subtitles shown `offset_ms` later (negative: earlier).
    SubtitleOffset,
    /// Sound played `offset_ms` later (negative: earlier).
    AudioOffset,
    /// Press `key` on the TV (its menus, while nothing plays).
    Key,
    /// An action of a newer app: ignored.
    #[serde(other)]
    Unknown,
}

/// A remote's key, pressed from the phone (a TV remote's D-pad, Back and Home).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
pub enum RemoteKey {
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
    Home,
    /// The TV's sound (its own, or its TV's or amplifier's through HDMI): the phone's volume
    /// buttons while its remote is open.
    VolumeUp,
    VolumeDown,
    /// A key of a newer app: ignored.
    #[serde(other)]
    Unknown,
}

record! {
    /// What the phone asks the TV to do.
    pub struct RemoteCommand {
        /// Set by the server (ignored when sending).
        #[serde(default)]
        pub seq: u64,
        pub action: RemoteAction,
        /// Play: the title as every server can find it (the TV may use another server).
        #[serde(default)]
        pub media: Option<TogetherMedia>,
        /// Play: the title on the phone's server; the TV uses it directly when it is signed in
        /// to the same server.
        #[serde(default)]
        pub server_id: Option<String>,
        #[serde(default)]
        pub item_id: Option<String>,
        #[serde(default)]
        pub position_ms: Option<i64>,
        #[serde(default)]
        pub index: Option<i32>,
        /// SubtitleOffset, AudioOffset: the new offset (ms).
        #[serde(default)]
        #[cfg_attr(feature = "uniffi", uniffi(default = None))]
        pub offset_ms: Option<i32>,
        /// Key: the key pressed.
        #[serde(default)]
        #[cfg_attr(feature = "uniffi", uniffi(default = None))]
        pub key: Option<RemoteKey>,
    }
}

record! {
    /// The commands a TV has not seen yet.
    pub struct RemoteCommands {
        /// Pass it as `after` to the next `listen`.
        pub last_seq: u64,
        pub commands: Vec<RemoteCommand>,
        /// Server time (Unix ms) of the answer: the TV dates what it sends phones directly in
        /// the server's time, so a phone compares them with the server's. 0: an older server.
        #[serde(default)]
        #[cfg_attr(feature = "uniffi", uniffi(default = 0))]
        pub now_ms: i64,
        /// The server has this TV's [`RemoteDirect`] (else the TV sends it).
        #[serde(default)]
        #[cfg_attr(feature = "uniffi", uniffi(default = false))]
        pub direct: bool,
    }
}

/// How a phone on the same network reaches a TV without the server (see [`direct`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteDirect {
    /// The TV's addresses on its network ("192.168.1.20"), at most 4.
    pub addrs: Vec<String>,
    pub port: u16,
    /// The TV's secret for this run (64 hex characters): proves each side to the other and
    /// keys the encryption.
    pub key: String,
}

impl RemoteDirect {
    /// Sane enough to keep: a few short addresses, a port, a 32-byte hex key.
    pub fn valid(&self) -> bool {
        !self.addrs.is_empty()
            && self.addrs.len() <= 4
            && self
                .addrs
                .iter()
                .all(|a| a.parse::<std::net::IpAddr>().is_ok())
            && self.port != 0
            && direct::key_from_hex(&self.key).is_some()
    }
}

/// A device as the devices list sends it: [`RemoteDevice`] and, when the TV can be reached
/// directly, how.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteDeviceEntry {
    #[serde(flatten)]
    pub device: RemoteDevice,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct: Option<RemoteDirect>,
}

record! {
    /// An audio or subtitle track as the TV's player names it.
    pub struct RemoteTrack {
        pub index: i32,
        pub label: String,
    }
}

/// What a TV plays, as it reports it. An empty `title`: nothing plays.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct RemoteReport {
    #[serde(default)]
    pub title: String,
    /// "S1 · E3 · Name" for an episode.
    #[serde(default)]
    pub subtitle: Option<String>,
    /// The title on the TV's server (the phone shows its artwork when it has that server).
    #[serde(default)]
    pub server_id: Option<String>,
    #[serde(default)]
    pub item_id: Option<String>,
    #[serde(default)]
    pub playing: bool,
    /// Still loading (or buffering): the position is not moving.
    #[serde(default)]
    pub loading: bool,
    #[serde(default)]
    pub position_ms: i64,
    #[serde(default)]
    pub duration_ms: i64,
    #[serde(default)]
    pub audio: Vec<RemoteTrack>,
    #[serde(default)]
    pub subtitles: Vec<RemoteTrack>,
    #[serde(default)]
    pub audio_index: Option<i32>,
    #[serde(default)]
    pub subtitle_index: Option<i32>,
    /// The last Play could not be done (shown on the phone as it is).
    #[serde(default)]
    pub error: Option<String>,
    /// Previous and next episode (next: also a movie's suggestion at its end) can be played.
    /// A TV that does not send them does not take Previous and Next.
    #[serde(default)]
    #[cfg_attr(feature = "uniffi", uniffi(default = false))]
    pub has_previous: bool,
    #[serde(default)]
    #[cfg_attr(feature = "uniffi", uniffi(default = false))]
    pub has_next: bool,
    /// What Skip skips now: "intro", "credits", "recap", "preview" or "commercial".
    #[serde(default)]
    #[cfg_attr(feature = "uniffi", uniffi(default = None))]
    pub skip: Option<String>,
    /// The offsets in use (ms); None: the TV does not take them.
    #[serde(default)]
    #[cfg_attr(feature = "uniffi", uniffi(default = None))]
    pub subtitle_offset_ms: Option<i32>,
    #[serde(default)]
    #[cfg_attr(feature = "uniffi", uniffi(default = None))]
    pub audio_offset_ms: Option<i32>,
    /// The audio offset can't apply on this TV now (tunneled playback).
    #[serde(default)]
    #[cfg_attr(feature = "uniffi", uniffi(default = false))]
    pub audio_offset_locked: bool,
    /// The TV takes Key: the phone's volume buttons are its, and a D-pad shows while nothing plays.
    #[serde(default)]
    #[cfg_attr(feature = "uniffi", uniffi(default = false))]
    pub keys: bool,
}

record! {
    /// A TV's last report, as phones get it.
    pub struct RemoteState {
        /// Changes with every report (never 0, a client's "nothing yet").
        pub version: u64,
        /// Server time (Unix ms) of the report: `position_ms` was true then.
        pub at_ms: i64,
        /// Server time now: with `at_ms`, where a playing title is.
        pub now_ms: i64,
        pub report: RemoteReport,
    }
}

record! {
    /// One of my TVs, there now.
    pub struct RemoteDevice {
        pub id: String,
        pub name: String,
        /// What it plays (empty: nothing).
        pub title: String,
    }
}

impl RemoteState {
    /// Where playback is now (ms), moving on from the report while it plays.
    pub fn position_now(&self) -> i64 {
        let r = &self.report;
        let moved = if r.playing && !r.loading {
            (self.now_ms - self.at_ms).max(0)
        } else {
            0
        };
        let p = r.position_ms + moved;
        if r.duration_ms > 0 {
            p.min(r.duration_ms)
        } else {
            p
        }
    }
}

/// A device id or name as the server keeps it: no control characters, bounded length.
pub fn clean(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect()
}

/// The direct link between a phone and a TV on the same network: no trip to the server, so
/// a press reaches the TV in milliseconds even when the internet is slow.
///
/// TCP, frames of a 4-byte big-endian length then the bytes. The TV speaks first:
/// 1. TV → phone: its nonce (16 random bytes).
/// 2. phone → TV: its nonce, then HMAC-SHA256(key, "aw-remote-1 phone" ‖ TV nonce ‖ phone nonce).
/// 3. TV → phone: HMAC-SHA256(key, "aw-remote-1 tv" ‖ TV nonce ‖ phone nonce). Each side has
///    proved it knows the key, which only the server and the person's phones have.
/// 4. Then every frame is JSON sealed with ChaCha20-Poly1305: one key per direction, from HKDF
///    (salt: both nonces), the frame's number as the nonce. Phone → TV: [`ToTv`]; TV → phone:
///    [`ToPhone`].
pub mod direct {
    use ring::{aead, hkdf, hmac};
    use serde::{Deserialize, Serialize};

    use super::{RemoteCommand, RemoteState};

    pub const NONCE_LEN: usize = 16;
    pub const MAC_LEN: usize = 32;
    /// A frame bigger than this ends the link (a state with long track lists is a few KB).
    pub const MAX_FRAME: usize = 256 * 1024;

    /// Phone → TV.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct ToTv {
        /// Answered by [`ToPhone::Ack`] once the TV has it.
        pub id: u64,
        pub command: RemoteCommand,
    }

    /// TV → phone.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum ToPhone {
        Ack(u64),
        /// What the TV plays, dated in the server's time (as the server would send it).
        State(Box<RemoteState>),
    }

    /// A new random secret, as hex.
    pub fn new_key() -> Option<String> {
        let mut k = [0u8; 32];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut k).ok()?;
        Some(hex(&k))
    }

    pub fn new_nonce() -> Option<[u8; NONCE_LEN]> {
        let mut n = [0u8; NONCE_LEN];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut n).ok()?;
        Some(n)
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    pub fn key_from_hex(s: &str) -> Option<[u8; 32]> {
        if s.len() != 64 || !s.is_ascii() {
            return None;
        }
        let mut k = [0u8; 32];
        for (i, out) in k.iter_mut().enumerate() {
            *out = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(k)
    }

    fn message(who: &str, tv: &[u8], phone: &[u8]) -> Vec<u8> {
        let mut m = format!("aw-remote-1 {who}").into_bytes();
        m.extend_from_slice(tv);
        m.extend_from_slice(phone);
        m
    }

    fn mac(key: &[u8; 32], who: &str, tv: &[u8], phone: &[u8]) -> Vec<u8> {
        let k = hmac::Key::new(hmac::HMAC_SHA256, key);
        hmac::sign(&k, &message(who, tv, phone)).as_ref().to_vec()
    }

    /// Step 2 (phone): what the phone sends after its nonce.
    pub fn phone_proof(key: &[u8; 32], tv: &[u8], phone: &[u8]) -> Vec<u8> {
        mac(key, "phone", tv, phone)
    }

    /// Step 3 (TV): what the TV answers once the phone's proof is right.
    pub fn tv_proof(key: &[u8; 32], tv: &[u8], phone: &[u8]) -> Vec<u8> {
        mac(key, "tv", tv, phone)
    }

    /// Checks a received proof (in constant time).
    pub fn proof_ok(key: &[u8; 32], who: &str, tv: &[u8], phone: &[u8], got: &[u8]) -> bool {
        let k = hmac::Key::new(hmac::HMAC_SHA256, key);
        got.len() == MAC_LEN && hmac::verify(&k, &message(who, tv, phone), got).is_ok()
    }

    /// One direction's sealing: a key and the number of the next frame.
    pub struct Seal {
        key: aead::LessSafeKey,
        next: u64,
    }

    impl Seal {
        fn nonce(&mut self) -> Option<aead::Nonce> {
            let n = self.next;
            self.next = self.next.checked_add(1)?;
            let mut b = [0u8; aead::NONCE_LEN];
            b[4..].copy_from_slice(&n.to_be_bytes());
            Some(aead::Nonce::assume_unique_for_key(b))
        }

        pub fn seal(&mut self, plain: &[u8]) -> Option<Vec<u8>> {
            let nonce = self.nonce()?;
            let mut buf = plain.to_vec();
            self.key
                .seal_in_place_append_tag(nonce, aead::Aad::empty(), &mut buf)
                .ok()?;
            Some(buf)
        }

        /// The frame's bytes, or None when they were changed or replayed (the link ends).
        pub fn open(&mut self, mut sealed: Vec<u8>) -> Option<Vec<u8>> {
            let nonce = self.nonce()?;
            let len = self
                .key
                .open_in_place(nonce, aead::Aad::empty(), &mut sealed)
                .ok()?
                .len();
            sealed.truncate(len);
            Some(sealed)
        }
    }

    /// The two directions' keys once both proofs are right: (phone → TV, TV → phone).
    pub fn session(key: &[u8; 32], tv: &[u8], phone: &[u8]) -> Option<(Seal, Seal)> {
        let mut salt = tv.to_vec();
        salt.extend_from_slice(phone);
        let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, &salt).extract(key);
        let one = |info: &'static [u8]| -> Option<Seal> {
            let info = [info];
            let okm = prk.expand(&info, &aead::CHACHA20_POLY1305).ok()?;
            let k: aead::UnboundKey = okm.into();
            Some(Seal {
                key: aead::LessSafeKey::new(k),
                next: 0,
            })
        };
        Some((
            one(b"aw-remote-1 phone->tv")?,
            one(b"aw-remote-1 tv->phone")?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_link_proves_both_sides_and_seals_each_way() {
        let key = direct::key_from_hex(&direct::new_key().unwrap()).unwrap();
        let (tv, phone) = (direct::new_nonce().unwrap(), direct::new_nonce().unwrap());
        let proof = direct::phone_proof(&key, &tv, &phone);
        assert!(direct::proof_ok(&key, "phone", &tv, &phone, &proof));
        // Another key, or the TV's proof sent back as the phone's, is refused.
        let other = direct::key_from_hex(&direct::new_key().unwrap()).unwrap();
        assert!(!direct::proof_ok(&other, "phone", &tv, &phone, &proof));
        assert!(!direct::proof_ok(
            &key,
            "phone",
            &tv,
            &phone,
            &direct::tv_proof(&key, &tv, &phone)
        ));
        let (mut to_tv, mut to_phone) = direct::session(&key, &tv, &phone).unwrap();
        let (mut tv_in, mut tv_out) = direct::session(&key, &tv, &phone).unwrap();
        let a = to_tv.seal(b"pause").unwrap();
        let b = to_tv.seal(b"resume").unwrap();
        assert_eq!(tv_in.open(a.clone()).unwrap(), b"pause");
        assert_eq!(tv_in.open(b.clone()).unwrap(), b"resume");
        let s = tv_out.seal(b"state").unwrap();
        assert_eq!(to_phone.open(s).unwrap(), b"state");
        // A replayed, reordered or changed frame doesn't open.
        let (mut fresh, _) = direct::session(&key, &tv, &phone).unwrap();
        assert!(fresh.open(b.clone()).is_none());
        let (mut fresh, _) = direct::session(&key, &tv, &phone).unwrap();
        let mut bad = a;
        bad[0] ^= 1;
        assert!(fresh.open(bad).is_none());
        // Another key's session doesn't open it either.
        let (mut wrong, _) = direct::session(&other, &tv, &phone).unwrap();
        assert!(wrong.open(b).is_none());
        assert!(direct::key_from_hex("zz").is_none());
    }

    #[test]
    fn direct_info_is_checked() {
        let ok = RemoteDirect {
            addrs: vec!["192.168.1.20".into()],
            port: 41000,
            key: direct::new_key().unwrap(),
        };
        assert!(ok.valid());
        assert!(
            !RemoteDirect {
                addrs: vec!["tv.local".into()],
                ..ok.clone()
            }
            .valid()
        );
        assert!(
            !RemoteDirect {
                key: "00".into(),
                ..ok.clone()
            }
            .valid()
        );
        assert!(!RemoteDirect { port: 0, ..ok }.valid());
    }

    #[test]
    fn position_moves_only_while_playing() {
        let mut s = RemoteState {
            version: 1,
            at_ms: 1_000,
            now_ms: 4_000,
            report: RemoteReport {
                title: "T".into(),
                subtitle: None,
                server_id: None,
                item_id: None,
                playing: true,
                loading: false,
                position_ms: 10_000,
                duration_ms: 12_000,
                audio: vec![],
                subtitles: vec![],
                audio_index: None,
                subtitle_index: None,
                error: None,
                ..Default::default()
            },
        };
        assert_eq!(s.position_now(), 12_000);
        s.report.duration_ms = 0;
        assert_eq!(s.position_now(), 13_000);
        s.report.playing = false;
        assert_eq!(s.position_now(), 10_000);
    }

    #[test]
    fn a_command_needs_only_its_action() {
        let c: RemoteCommand = serde_json::from_str(r#"{"action":"pause"}"#).unwrap();
        assert_eq!(c.action, RemoteAction::Pause);
        assert_eq!(c.seq, 0);
        let r: RemoteReport = serde_json::from_str("{}").unwrap();
        assert!(r.title.is_empty());
        assert!(!r.has_next && r.skip.is_none() && r.audio_offset_ms.is_none());
        // A newer app's action reaches an older TV as Unknown, not as a broken queue.
        let c: RemoteCommand = serde_json::from_str(r#"{"action":"rewind_time"}"#).unwrap();
        assert_eq!(c.action, RemoteAction::Unknown);
    }
}
