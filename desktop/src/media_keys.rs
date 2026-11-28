// SPDX-License-Identifier: AGPL-3.0-or-later
//! The OS media controls while the player is open: media keys, headset buttons and the
//! desktop's media overlay (MPRIS on Linux, the System Media Transport Controls on Windows)
//! play, pause, change episode and close the player, and show what plays.
//!
//! Created when the player opens (nothing at startup), gone when it closes. A button sends its
//! mpv command right away from the controls' thread (mpv's client API is thread-safe, the
//! in-window controls do the same): the player's loop takes it as any other press (a pause
//! goes to the watch together room, "next" changes episode, "quit" closes the player).

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};

use crate::mpv::Mpv;

/// What plays, for the overlay; filled on the UI thread when the player opens.
#[derive(Debug, Clone, Default)]
pub struct NowPlaying {
    pub title: String,
    /// The second line ("Show · S1E2", a film's year).
    pub subtitle: String,
    /// The cached poster, a local file: never a server URL (it may carry the sign-in token,
    /// and the overlay's readers fetch it themselves).
    pub artwork: Option<String>,
    /// The seek steps of the player's buttons, in seconds (back, forward).
    pub steps: (u64, u64),
    /// The app's window: on Windows the controls belong to one.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub window: Option<isize>,
}

impl NowPlaying {
    /// The app's window handle, for [`NowPlaying::window`] (on the UI thread).
    pub fn window_of(w: &slint::Window) -> Option<isize> {
        #[cfg(windows)]
        {
            use slint::winit_030::WinitWindowAccessor;
            use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            w.with_winit_window(|w| match w.window_handle().ok()?.as_raw() {
                RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
                _ => None,
            })
            .flatten()
        }
        #[cfg(not(windows))]
        {
            let _ = w;
            None
        }
    }
}

/// Held by the player while it is open; dropping it takes the controls away.
pub struct MediaKeys {
    controls: MediaControls,
    mpv: Arc<Mpv>,
    now: NowPlaying,
    duration_ms: Option<u64>,
    paused: Option<bool>,
    /// The last position told and when: a seek (a jump from there) is told at once.
    told: (u64, Instant),
}

impl MediaKeys {
    /// Best effort: None when the system has no media controls for us (no session bus).
    pub fn open(mpv: Arc<Mpv>, now: NowPlaying, has_previous: bool) -> Option<Self> {
        let mut controls = new_controls(&now)?;
        // Weak: on Windows the position handler stays registered after the controls go.
        let weak = Arc::downgrade(&mpv);
        let steps = now.steps;
        let attached = controls.attach(move |e| send(&weak, &e, has_previous, steps));
        if let Err(e) = attached {
            eprintln!("media controls unavailable: {e}");
            return None;
        }
        let mut keys = Self {
            controls,
            mpv,
            now,
            duration_ms: None,
            paused: None,
            told: (0, Instant::now()),
        };
        keys.publish_metadata();
        Some(keys)
    }

    /// Called at every turn of the player's loop: tells what changed (state, length, seeks).
    pub fn tick(&mut self) {
        let m = self.mpv.clone();
        let paused = m.get_flag("pause").unwrap_or(false);
        let duration = m.get_f64("duration").map(|s| (s.max(0.0) * 1000.0) as u64);
        if duration.is_some() && duration != self.duration_ms {
            self.duration_ms = duration;
            self.publish_metadata();
        }
        let position = m.get_f64("time-pos").map(|s| (s.max(0.0) * 1000.0) as u64);
        let Some(position) = position else { return };
        if self.paused != Some(paused) || retell(self.told, position, paused) {
            self.paused = Some(paused);
            self.told = (position, Instant::now());
            let progress = Some(MediaPosition(Duration::from_millis(position)));
            let _ = self.controls.set_playback(if paused {
                MediaPlayback::Paused { progress }
            } else {
                MediaPlayback::Playing { progress }
            });
        }
    }

    fn publish_metadata(&mut self) {
        let art = self.now.artwork.as_deref().map(file_url);
        let _ = self.controls.set_metadata(MediaMetadata {
            title: Some(&self.now.title),
            artist: Some(self.now.subtitle.as_str()).filter(|s| !s.is_empty()),
            album: None,
            cover_url: art.as_deref(),
            duration: self.duration_ms.map(Duration::from_millis),
        });
    }
}

impl Drop for MediaKeys {
    fn drop(&mut self) {
        // Then souvlaki detaches: the MPRIS name goes (Linux), the controls are disabled
        // (Windows).
        let _ = self.controls.set_playback(MediaPlayback::Stopped);
    }
}

#[cfg(target_os = "linux")]
fn new_controls(now: &NowPlaying) -> Option<MediaControls> {
    let _ = now;
    // souvlaki's D-Bus thread panics without a session bus: check there is one first.
    let bus = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()
        || std::env::var_os("XDG_RUNTIME_DIR")
            .is_some_and(|d| std::path::Path::new(&d).join("bus").exists());
    if !bus {
        return None;
    }
    // One name per process (MPRIS's "instance" suffix): never taken by another copy.
    let name = format!("alwywatch.instance{}", std::process::id());
    MediaControls::new(PlatformConfig {
        display_name: "AlwyWatch",
        dbus_name: &name,
        hwnd: None,
    })
    .ok()
}

#[cfg(windows)]
fn new_controls(now: &NowPlaying) -> Option<MediaControls> {
    // souvlaki panics without a window.
    let hwnd = now.window? as *mut std::ffi::c_void;
    MediaControls::new(PlatformConfig {
        display_name: "AlwyWatch",
        dbus_name: "alwywatch",
        hwnd: Some(hwnd),
    })
    .map_err(|e| eprintln!("media controls unavailable: {e}"))
    .ok()
}

#[cfg(not(any(target_os = "linux", windows)))]
fn new_controls(_now: &NowPlaying) -> Option<MediaControls> {
    None
}

/// A press, to the player (if it is still there).
fn send(mpv: &Weak<Mpv>, e: &MediaControlEvent, has_previous: bool, steps: (u64, u64)) {
    let (Some(args), Some(m)) = (command(e, has_previous, steps), mpv.upgrade()) else {
        return;
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let _ = m.command(&args);
}

/// The mpv command for a button. Previous with no episode before this one starts it again
/// (the in-window player has no "previous" then; the media key still does something useful).
fn command(e: &MediaControlEvent, has_previous: bool, steps: (u64, u64)) -> Option<Vec<String>> {
    let c: &[&str] = match e {
        MediaControlEvent::Toggle => &["cycle", "pause"],
        MediaControlEvent::Play => &["set", "pause", "no"],
        MediaControlEvent::Pause => &["set", "pause", "yes"],
        MediaControlEvent::Next => &["script-message", "alwy", "next"],
        MediaControlEvent::Previous if has_previous => &["script-message", "alwy", "previous"],
        MediaControlEvent::Previous => &["seek", "0", "absolute"],
        // The overlay's close/stop: the player closes, the app stays.
        MediaControlEvent::Stop | MediaControlEvent::Quit => &["quit"],
        MediaControlEvent::Seek(d) => {
            let s = match d {
                SeekDirection::Forward => steps.1 as f64,
                SeekDirection::Backward => -(steps.0 as f64),
            };
            return Some(vec!["seek".into(), format!("{s:+.3}")]);
        }
        MediaControlEvent::SeekBy(d, by) => {
            let s = by.as_secs_f64();
            let s = if *d == SeekDirection::Backward { -s } else { s };
            return Some(vec!["seek".into(), format!("{s:+.3}")]);
        }
        MediaControlEvent::SetPosition(MediaPosition(at)) => {
            let at = format!("{:.3}", at.as_secs_f64());
            return Some(vec!["seek".into(), at, "absolute".into()]);
        }
        _ => return None,
    };
    Some(c.iter().map(|s| (*s).to_owned()).collect())
}

/// Whether to tell the position again: a seek (away from where it should be by now) at
/// once, else every 5 s so the overlays' bars stay close.
fn retell((at_ms, when): (u64, Instant), now_ms: u64, paused: bool) -> bool {
    let elapsed = when.elapsed();
    let expected = at_ms
        + if paused {
            0
        } else {
            elapsed.as_millis() as u64
        };
    elapsed >= Duration::from_secs(5) || now_ms.abs_diff(expected) > 2_000
}

/// A local path as the URL the overlays take ("file:///home/…"; on Windows "file://C:\…",
/// which souvlaki strips back to the path).
fn file_url(path: &str) -> String {
    if path.contains("://") {
        path.to_owned()
    } else {
        format!("file://{path}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(e: MediaControlEvent, has_previous: bool) -> Option<Vec<String>> {
        command(&e, has_previous, (10, 30))
    }

    fn v(a: &[&str]) -> Option<Vec<String>> {
        Some(a.iter().map(|s| (*s).to_owned()).collect())
    }

    #[test]
    fn buttons_map_to_the_players_commands() {
        assert_eq!(
            cmd(MediaControlEvent::Toggle, false),
            v(&["cycle", "pause"])
        );
        assert_eq!(
            cmd(MediaControlEvent::Play, false),
            v(&["set", "pause", "no"])
        );
        assert_eq!(
            cmd(MediaControlEvent::Pause, false),
            v(&["set", "pause", "yes"])
        );
        assert_eq!(
            cmd(MediaControlEvent::Next, false),
            v(&["script-message", "alwy", "next"])
        );
        assert_eq!(cmd(MediaControlEvent::Stop, false), v(&["quit"]));
        assert_eq!(cmd(MediaControlEvent::Quit, false), v(&["quit"]));
        assert_eq!(cmd(MediaControlEvent::Raise, false), None);
        assert_eq!(cmd(MediaControlEvent::SetVolume(0.5), false), None);
    }

    #[test]
    fn previous_changes_episode_or_starts_again() {
        assert_eq!(
            cmd(MediaControlEvent::Previous, true),
            v(&["script-message", "alwy", "previous"])
        );
        assert_eq!(
            cmd(MediaControlEvent::Previous, false),
            v(&["seek", "0", "absolute"])
        );
    }

    #[test]
    fn seeks() {
        assert_eq!(
            cmd(MediaControlEvent::Seek(SeekDirection::Forward), false),
            v(&["seek", "+30.000"])
        );
        assert_eq!(
            cmd(MediaControlEvent::Seek(SeekDirection::Backward), false),
            v(&["seek", "-10.000"])
        );
        assert_eq!(
            cmd(
                MediaControlEvent::SeekBy(SeekDirection::Backward, Duration::from_millis(5_500)),
                false
            ),
            v(&["seek", "-5.500"])
        );
        assert_eq!(
            cmd(
                MediaControlEvent::SetPosition(MediaPosition(Duration::from_secs(90))),
                false
            ),
            v(&["seek", "90.000", "absolute"])
        );
    }

    #[test]
    fn position_is_retold_on_seeks_and_every_few_seconds() {
        let now = Instant::now();
        assert!(!retell((60_000, now), 60_100, false));
        assert!(retell((60_000, now), 120_000, false));
        assert!(retell((60_000, now), 10_000, true));
        assert!(!retell((60_000, now), 60_000, true));
        let earlier = now - Duration::from_secs(6);
        assert!(retell((60_000, earlier), 66_000, false));
    }

    #[test]
    fn artwork_is_a_file_url() {
        assert_eq!(file_url("/cache/ab/abcd"), "file:///cache/ab/abcd");
        assert_eq!(file_url("file:///x"), "file:///x");
    }

    /// Registers on the session bus and presses Play/Pause and Next through D-Bus, as GNOME's
    /// overlay does. Run on a private bus (never the desktop's):
    /// `dbus-run-session -- cargo test -p alwywatch-desktop mpris -- --ignored`
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs a D-Bus session bus (dbus-run-session)"]
    fn mpris_registration_and_buttons() {
        use std::sync::mpsc;
        let name = format!("alwywatchtest.instance{}", std::process::id());
        let mut c = MediaControls::new(PlatformConfig {
            display_name: "AlwyWatch",
            dbus_name: &name,
            hwnd: None,
        })
        .unwrap();
        let (tx, rx) = mpsc::channel();
        c.attach(move |e| {
            let _ = tx.send(command(&e, false, (10, 30)));
        })
        .unwrap();
        c.set_metadata(MediaMetadata {
            title: Some("Pilot"),
            artist: Some("Show · S1E1"),
            duration: Some(Duration::from_secs(1_800)),
            ..Default::default()
        })
        .unwrap();
        c.set_playback(MediaPlayback::Playing {
            progress: Some(MediaPosition(Duration::from_secs(12))),
        })
        .unwrap();

        let bus = zbus::blocking::Connection::session().unwrap();
        let full = format!("org.mpris.MediaPlayer2.{name}");
        let mut owned = false;
        for _ in 0..100 {
            let r: bool = bus
                .call_method(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    Some("org.freedesktop.DBus"),
                    "NameHasOwner",
                    &(full.as_str(),),
                )
                .unwrap()
                .body()
                .deserialize()
                .unwrap();
            if r {
                owned = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(owned, "{full} not on the bus");
        // Let the metadata and state land.
        std::thread::sleep(Duration::from_millis(100));
        let get = |prop: &str| -> zbus::zvariant::OwnedValue {
            bus.call_method(
                Some(full.as_str()),
                "/org/mpris/MediaPlayer2",
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &("org.mpris.MediaPlayer2.Player", prop),
            )
            .unwrap()
            .body()
            .deserialize()
            .unwrap()
        };
        let status: String = get("PlaybackStatus").try_into().unwrap();
        assert_eq!(status, "Playing");
        let meta = format!("{:?}", get("Metadata"));
        assert!(meta.contains("Pilot"), "{meta}");
        for (method, want) in [
            ("PlayPause", v(&["cycle", "pause"])),
            ("Next", v(&["script-message", "alwy", "next"])),
            ("Previous", v(&["seek", "0", "absolute"])),
        ] {
            bus.call_method(
                Some(full.as_str()),
                "/org/mpris/MediaPlayer2",
                Some("org.mpris.MediaPlayer2.Player"),
                method,
                &(),
            )
            .unwrap();
            assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), want);
        }
        drop(c);
        let r: bool = bus
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "NameHasOwner",
                &(full.as_str(),),
            )
            .unwrap()
            .body()
            .deserialize()
            .unwrap();
        assert!(!r, "the name stays after the controls are dropped");
    }
}
