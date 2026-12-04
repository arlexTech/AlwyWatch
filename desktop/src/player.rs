// SPDX-License-Identifier: AGPL-3.0-or-later
//! Playback session: one mpv instance driven from a dedicated thread, drawn inside AlwyWatch's
//! window with the app's own controls on top (see `video.rs`); in its own mpv window when the
//! app has no OpenGL. Progress is reported back through a callback, what the controls show
//! through `PlayRequest::view`.

use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use alwywatch_core::{
    HttpRequest, PlaybackEvent, Segment, SegmentKind, TrackInfo, TrackKind, TrackPref, TrackRules,
    choose_tracks, pick_track, playback_prompt,
};

use crate::mpv::{self, Mpv};
use i18n::tr;

pub struct PlayRequest {
    pub media: HttpRequest,
    pub start_ms: u64,
    pub title: String,
    pub external_subs: Vec<ExternalSub>,
    /// Audio/subtitle choice for this title (shared with Android, see the core's `tracks`).
    pub tracks: TrackSetup,
    pub spdif: bool,
    /// Where the sound goes (mpv's device name; empty: the system's choice) and how loud
    /// (0-100; None: mpv's default), as last chosen in the player.
    pub audio_device: String,
    pub volume: Option<u32>,
    /// Skippable intro/credits (from the server), for the skip and next-episode prompts.
    pub segments: Vec<Segment>,
    pub has_next: bool,
    pub has_previous: bool,
    pub auto_skip_intro: bool,
    pub auto_next: bool,
    /// How long the next-episode countdown lasts (Settings → Playback).
    pub countdown: Duration,
    /// Subtitle look (Settings → Audio & subtitles), as on Android.
    pub sub_look: SubLook,
    /// Subtitle and audio timing remembered for this film or episode (the tracks panel).
    pub offsets: alwywatch_core::SyncOffsets,
    /// Watching together: the room's play/pause/seek come in, ours go out.
    pub together: Option<TogetherLink>,
    /// Short messages shown on the video whatever plays (an invitation arrived).
    pub notes: Option<mpsc::Receiver<String>>,
    /// Draw inside the app's window and send what the controls show here; None: mpv's own
    /// window (also the fallback when the window can't host the video).
    pub view: Option<ViewLink>,
    /// For the OS media controls (media keys, the desktop's media overlay).
    pub now_playing: crate::media_keys::NowPlaying,
}

/// How text subtitles look: the same choices and keys as on Android.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SubLook {
    /// "small", "normal", "large", "huge".
    pub size: String,
    /// "white" or "yellow".
    pub color: String,
    /// A dark box behind them (else an outline).
    pub background: bool,
    /// Higher on the screen.
    pub raised: bool,
}

impl SubLook {
    /// Gives mpv this look through `set` (an option before the start, a property while
    /// playing): every value, mpv's own default included, so a change back shows at once.
    /// Never fatal: an older mpv may not know one of them.
    pub fn apply(&self, set: impl Fn(&str, &str) -> Result<(), String>) {
        let size = match self.size.as_str() {
            "small" => "44",
            "large" => "68",
            "huge" => "84",
            _ => "55",
        };
        let color = if self.color == "yellow" {
            "#FFE600"
        } else {
            "#FFFFFF"
        };
        let _ = set("sub-font-size", size);
        let _ = set("sub-color", color);
        let _ = set("sub-margin-y", if self.raised { "90" } else { "22" });
        let _ = set(
            "sub-back-color",
            if self.background { BOX } else { "#00000000" },
        );
        let _ = set("sub-outline-color", "#000000");
        if !self.background {
            let _ = set("sub-border-style", "outline-and-shadow");
        } else if set("sub-border-style", "background-box").is_err() {
            // mpv before 0.37: the box takes the outline colour.
            let _ = set("sub-border-style", "opaque-box");
            let _ = set("sub-outline-color", BOX);
        }
    }
}

/// An offset in milliseconds as mpv's `sub-delay` / `audio-delay` value (seconds; positive:
/// later), the same sign as the core's `SyncOffsets`.
pub fn delay_secs(ms: i32) -> String {
    format!("{:.3}", f64::from(ms) / 1000.0)
}

/// The subtitles' box: black, 70 % opaque.
const BOX: &str = "#B3000000";

/// The in-window player's link to the app.
pub struct ViewLink {
    /// Called with the mpv instance once the video is in the window (the controls send their
    /// commands to it directly; mpv's client API is thread-safe).
    pub attached: Box<dyn Fn(Arc<Mpv>) + Send>,
    /// What the controls show, sent when it changes.
    pub show: Box<dyn Fn(PlayerView) + Send>,
}

/// What the in-window controls show.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayerView {
    pub position_ms: u64,
    pub duration_ms: u64,
    /// Buffered up to here.
    pub cache_ms: u64,
    pub paused: bool,
    /// "Skip intro" (empty: no button).
    pub skip: String,
    /// Seconds before the next episode starts (0: no countdown).
    pub countdown: u32,
    /// A short message ("Sam paused"), empty when none.
    pub note: String,
    pub has_next: bool,
    pub has_previous: bool,
    /// The credits with a next episode: a "Next episode" button.
    pub near_end: bool,
    pub audio: Vec<TrackItem>,
    pub subtitles: Vec<TrackItem>,
    /// mpv's volume, 0-100 (its curve is already cubic: even steps sound even).
    pub volume: u32,
    pub muted: bool,
    /// Where the sound goes (id: mpv's device name, "auto" for the system's choice).
    pub outputs: Vec<TrackItem>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrackItem {
    /// mpv's id ("no" for subtitles off).
    pub id: String,
    pub label: String,
    pub selected: bool,
}

/// From the app to a player in a watch together room.
pub enum ToPlayer {
    /// The room plays or is paused, at `position_ms` at the instant `at` (which may be a moment
    /// ahead: a start everyone presses play for at once). The player follows it continuously
    /// (slightly faster or slower for small drifts, a seek past 2 s: `together_correction`).
    /// `hold`: the room waits for players to load the title (stay paused at the position);
    /// `load`: this one too (say [`FromPlayer::Ready`] once enough is buffered); `waiting`:
    /// what to show meanwhile ("Waiting for Sam…").
    Sync {
        playing: bool,
        position_ms: u64,
        at: Instant,
        hold: bool,
        load: bool,
        waiting: Option<String>,
    },
    /// A short message on the video ("Sam paused").
    Note(String),
    /// Close the player (the room moved to a title found elsewhere).
    Quit,
}

/// From a player in a room to the app.
pub enum FromPlayer {
    /// The viewer played, paused or moved.
    User { playing: bool, position_ms: u64 },
    /// The title is loaded at the room's position (`READY_BUFFER_MS` ahead, or to its end).
    Ready,
}

/// What a player in a room last heard from it.
struct RoomSync {
    playing: bool,
    position_ms: u64,
    at: Instant,
    hold: bool,
    load: bool,
    waiting: Option<String>,
    /// A start (or the end of loading) still to play at `at`.
    start_pending: bool,
}

pub struct TogetherLink {
    pub rx: mpsc::Receiver<ToPlayer>,
    pub send: Box<dyn Fn(FromPlayer) + Send>,
}

/// A subtitle file next to the media, added with its language so the choice can find it.
pub struct ExternalSub {
    pub url: String,
    pub title: Option<String>,
    pub language: Option<String>,
}

pub struct TrackSetup {
    pub pref: Option<TrackPref>,
    pub rules: TrackRules,
    /// Called when the viewer switches audio or subtitles: the movie's or show's new choice.
    pub save: Box<dyn Fn(TrackPref) + Send>,
}

/// Where to go after this one, when the viewer asked for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Go {
    Next,
    Previous,
}

pub struct Progress {
    pub event: PlaybackEvent,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    /// Set on the final Stop when the file played to the end and the next episode may follow
    /// (setting on, countdown not cancelled).
    pub finished: bool,
    /// Set on the final Stop when the viewer asked for the next/previous episode.
    pub go: Option<Go>,
    /// Set on the final Stop when playback could not start or the file could not be played.
    pub error: Option<String>,
}

/// Starts playback on a new thread. `report` is called for start, every 10 s, pause and stop.
pub fn spawn(req: PlayRequest, report: impl Fn(Progress) + Send + 'static) -> Result<(), String> {
    if !mpv::available() {
        return Err(tr!(
            "libmpv is not installed. Install it (Linux: the libmpv2 package on Debian and Ubuntu, mpv elsewhere) or put libmpv-2.dll next to AlwyWatch.exe (Windows)."
        ));
    }
    std::thread::Builder::new()
        .name("mpv".into())
        .spawn(move || {
            let start_ms = req.start_ms;
            if let Err(e) = run(req, &report) {
                eprintln!("playback failed: {e}");
                report(Progress {
                    event: PlaybackEvent::Stop,
                    position_ms: start_ms,
                    duration_ms: None,
                    finished: false,
                    go: None,
                    error: Some(tr!("Playback failed: {error}", error = e)),
                });
            }
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// A configured, initialised mpv: in the app's window when `embed` and the window can host it.
fn open(req: &PlayRequest, embed: bool) -> Result<(Arc<Mpv>, bool), String> {
    let m = Arc::new(Mpv::new()?);
    let window: &[(&str, &str)] = if embed {
        // Drawn by the app (render API): no window, no mpv keys or on-screen controls.
        &[
            ("vo", "libmpv"),
            // The app draws without waiting for each frame's time (mpv::RenderContext::render):
            // mpv then signals a frame when it is due, not up to 50 ms early.
            ("video-timing-offset", "0"),
            // Even motion: the video follows the screen's refreshes (audio resampled a hair to
            // stay in sync), and a frame falling between two refreshes is blended rather than
            // held 2 then 3 refreshes (24 fps films on 60 Hz). The window gives mpv the refresh
            // rate and draws every refresh while playing (video.rs); without a known rate mpv
            // falls back to timing by the audio.
            ("video-sync", "display-resample"),
            ("interpolation", "yes"),
            ("tscale", "oversample"),
            ("input-default-bindings", "no"),
            ("osc", "no"),
            ("osd-bar", "no"),
        ]
    } else {
        &[
            ("vo", "gpu-next"),
            ("force-window", "immediate"),
            ("fullscreen", "yes"),
            ("input-default-bindings", "yes"),
            ("input-vo-keyboard", "yes"),
            ("osc", "yes"),
        ]
    };
    for (k, v) in window {
        m.set_option(k, v)?;
    }
    // Hardware decoding when safe (NVDEC/VAAPI on Linux, D3D11VA on Windows); `ALWYWATCH_HWDEC`
    // overrides it (diagnosis).
    let hwdec = std::env::var("ALWYWATCH_HWDEC").unwrap_or_else(|_| "auto-safe".to_owned());
    m.set_option("hwdec", &hwdec)?;
    // Extra mpv options for diagnosis, "name=value;name=value".
    if let Ok(extra) = std::env::var("ALWYWATCH_MPV_OPTIONS") {
        for (k, v) in extra.split(';').filter_map(|o| o.split_once('=')) {
            m.set_option(k, v)?;
        }
    }
    // A bounded demuxer cache so RAM stays predictable for 4K remuxes.
    for (k, v) in [
        ("keep-open", "no"),
        ("cache", "yes"),
        ("demuxer-max-bytes", "64MiB"),
        ("demuxer-max-back-bytes", "32MiB"),
        (
            "user-agent",
            concat!("AlwyWatch/", env!("CARGO_PKG_VERSION")),
        ),
        ("title", &req.title),
    ] {
        m.set_option(k, v)?;
    }
    if req.spdif {
        m.set_option("audio-spdif", "ac3,eac3,dts,dts-hd,truehd")?;
    }
    // Never fatal: the device may be gone (unplugged headphones), mpv then uses the default.
    if !req.audio_device.is_empty() {
        let _ = m.set_option("audio-device", &req.audio_device);
    }
    if let Some(v) = req.volume {
        let _ = m.set_option("volume", &v.min(100).to_string());
    }
    req.sub_look.apply(|k, v| m.set_option(k, v));
    // Never fatal either (an option an older mpv may not have).
    let _ = m.set_option("sub-delay", &delay_secs(req.offsets.subtitle_ms));
    let _ = m.set_option("audio-delay", &delay_secs(req.offsets.audio_ms));
    if req.start_ms > 0 {
        m.set_option("start", &format!("{:.3}", req.start_ms as f64 / 1000.0))?;
    }
    m.initialize()?;
    if embed && let Err(e) = crate::video::attach(m.clone()) {
        eprintln!("video in the window unavailable ({e}): using mpv's window");
        drop(m);
        return open(req, false);
    }
    Ok((m, embed))
}

fn run(req: PlayRequest, report: &dyn Fn(Progress)) -> Result<(), String> {
    // No dimming or suspend while the player is open.
    let _awake = crate::awake::Awake::new();
    let (m, embedded) = open(&req, req.view.is_some())?;
    let view = req.view.as_ref().filter(|_| embedded);
    if let Some(v) = view {
        (v.attached)(m.clone());
    }
    let mut shown = PlayerView::default();
    let mut lists = Lists::default();
    // One header per call: the Jellyfin header contains commas that list-splitting would break.
    // (`http-header-fields-append` is a command-line form only: libmpv rejects it as an option.)
    for h in &req.media.headers {
        m.command(&[
            "change-list",
            "http-header-fields",
            "append",
            &format!("{}: {}", h.name, h.value),
        ])?;
    }
    // Our keys, on top of mpv's defaults: S skips, > and < (mpv's playlist keys) and the media
    // keys change episode, C cancels the credits countdown.
    m.command(&[
        "define-section",
        "alwywatch",
        "s script-message alwy skip\nS script-message alwy skip\n\
         > script-message alwy next\nNEXT script-message alwy next\n\
         < script-message alwy previous\nPREV script-message alwy previous\n\
         c script-message alwy cancel",
        "force",
    ])?;
    m.command(&["enable-section", "alwywatch"])?;
    m.command(&["loadfile", &req.media.url])?;
    // Media keys and the desktop's media overlay, while the player is open.
    let mut media_keys =
        crate::media_keys::MediaKeys::open(m.clone(), req.now_playing.clone(), req.has_previous);

    let snapshot = |event, finished| Progress {
        event,
        position_ms: m
            .get_f64("time-pos")
            .map(|s| (s.max(0.0) * 1000.0) as u64)
            .unwrap_or(0),
        duration_ms: m.get_f64("duration").map(|s| (s * 1000.0) as u64),
        finished,
        go: None,
        error: None,
    };
    let mut last = Instant::now();
    let mut paused = false;
    let mut last_pos = Progress {
        event: PlaybackEvent::Stop,
        position_ms: req.start_ms,
        duration_ms: None,
        finished: false,
        go: None,
        error: None,
    };
    let mut skipped: Vec<u64> = Vec::new();
    let mut countdown: Option<Instant> = None;
    let mut cancelled = false;
    let mut go: Option<Go> = None;
    let mut tracks = Tracks::default();
    let mut pref = req.tracks.pref.clone();
    let mut applied: (Option<String>, Option<String>) = (None, None);
    // Watching together: changes we make for the room are not the viewer's to send back.
    let together = req.together.as_ref();
    // The player's own seek for the room (not the viewer's): its "restart" isn't sent back.
    // Expires, as several quick seeks may end in one restart.
    let mut own_seek: Option<Instant> = None;
    // Where the video was at the last turn: a jump we didn't make is the viewer's seek.
    let mut last_seen: Option<(u64, Instant)> = None;
    // How late our seeks land while playing (network, demuxer): the next ones aim that far
    // ahead, learnt from where the last ones landed; `reseeks` = checks left after a seek.
    let mut seek_lead: u64 = 0;
    let mut reseeks: u8 = 0;
    // False for the check after loading: that lateness was the loading, not a seek's.
    let mut reseek_learns = false;
    let mut started = false;
    // The room's last state: followed continuously.
    let mut room: Option<RoomSync> = None;
    // Loading for the room: since when the player could start, and whether we said so.
    let mut loaded_since: Option<Instant> = None;
    let mut ready_sent = false;
    let mut next_check = Instant::now();
    let mut rate = 1.0_f64;
    let mut note: Option<(String, Instant)> = None;
    // The viewer's own change: sent to the room, and followed from now on (the room's answer
    // comes later; until then the old state must not pull the player back).
    let send_user = |m: &Mpv, room: &mut Option<RoomSync>| {
        if let Some(t) = together {
            let playing = !m.get_flag("pause").unwrap_or(false);
            let position_ms = m
                .get_f64("time-pos")
                .map(|s| (s.max(0.0) * 1000.0) as u64)
                .unwrap_or(0);
            t.send.as_ref()(FromPlayer::User {
                playing,
                position_ms,
            });
            if let Some(r) = room.as_mut()
                && !r.hold
            {
                r.playing = playing;
                r.position_ms = position_ms;
                r.at = Instant::now();
                r.start_pending = false;
            }
        }
    };
    loop {
        // A start everyone presses play for at once: wake up right then.
        let until_start = room
            .as_ref()
            .filter(|r| r.playing && !r.hold)
            .and_then(|r| r.at.checked_duration_since(Instant::now()))
            .map(|d| d.as_secs_f64());
        let tick = if together.is_some() || view.is_some() {
            0.1
        } else {
            0.5
        };
        let event = m.wait_event(until_start.map_or(tick, |u| u.min(tick)));
        if let Some(k) = media_keys.as_mut() {
            k.tick();
        }
        if let Some(t) = together {
            while let Ok(msg) = t.rx.try_recv() {
                match msg {
                    ToPlayer::Sync {
                        playing,
                        position_ms,
                        at,
                        hold,
                        load,
                        waiting,
                    } => {
                        // Paused until a start that's a moment ahead, or while loading.
                        let play = playing && !hold && Instant::now() >= at;
                        if paused == play {
                            let _ = m.command(&["set", "pause", if play { "no" } else { "yes" }]);
                            paused = !play;
                        }
                        if load && !room.as_ref().is_some_and(|r| r.load) {
                            ready_sent = false;
                            loaded_since = None;
                        }
                        if (hold || at > Instant::now()) && (rate - 1.0).abs() > 0.0001 {
                            rate = 1.0;
                            let _ = m.command(&["set", "speed", "1"]);
                        }
                        room = Some(RoomSync {
                            playing,
                            position_ms,
                            at,
                            hold,
                            load,
                            waiting,
                            // A start still ahead (or loading): play the moment it comes.
                            start_pending: playing && (hold || at > Instant::now()),
                        });
                        next_check = Instant::now();
                    }
                    ToPlayer::Note(t) => note = Some((t, Instant::now())),
                    ToPlayer::Quit => {
                        let _ = m.command(&["quit"]);
                    }
                }
            }
        }
        // The start everyone heard: play right at its instant, once (a pause after it is the
        // viewer's own).
        if let Some(r) = room.as_mut()
            && r.start_pending
            && r.playing
            && !r.hold
            && Instant::now() >= r.at
        {
            r.start_pending = false;
            if paused {
                let _ = m.command(&["set", "pause", "no"]);
                paused = false;
                next_check = Instant::now() + Duration::from_millis(500);
            }
        }
        // The viewer seeking (mpv's keys or bar, or ours): `time-pos` shows the new place before
        // the seek lands, so tell the room now; the room's correction would undo it otherwise.
        let seen = m.get_f64("time-pos").map(|s| (s.max(0.0) * 1000.0) as u64);
        let jumped = match (seen, last_seen) {
            (Some(p), Some((q, at))) => {
                let moved = if paused {
                    0
                } else {
                    (at.elapsed().as_secs_f64() * 1000.0 * rate) as u64
                };
                p.abs_diff(q + moved) > 1_500
            }
            _ => false,
        };
        last_seen = seen.map(|p| (p, Instant::now()));
        if jumped
            && started
            && together.is_some()
            && !own_seek.is_some_and(|t| t.elapsed() < Duration::from_secs(3))
            && room
                .as_ref()
                .is_some_and(|r| !r.hold && Instant::now() >= r.at)
        {
            send_user(&m, &mut room);
            next_check = Instant::now() + Duration::from_secs(2);
        }
        // Loading for the room: paused at its position until enough is buffered.
        if let (Some(r), Some(t)) = (&room, together)
            && (r.hold || Instant::now() < r.at)
        {
            let pos = m.get_f64("time-pos").map(|s| (s.max(0.0) * 1000.0) as u64);
            let seeking = m.get_flag("seeking").unwrap_or(true);
            if started
                && !seeking
                && Instant::now() >= next_check
                && pos.is_some_and(|p| p.abs_diff(r.position_ms) > 300)
            {
                own_seek = Some(Instant::now());
                seek_to(&m, r.position_ms);
                next_check = Instant::now() + Duration::from_millis(500);
            }
            if r.load && !ready_sent {
                let here =
                    started && !seeking && pos.is_some_and(|p| p.abs_diff(r.position_ms) <= 500);
                if !here {
                    loaded_since = None;
                } else if loaded_since.is_none() {
                    loaded_since = Some(Instant::now());
                }
                let ahead = m.get_f64("demuxer-cache-duration").unwrap_or(0.0);
                let to_end = match (m.get_f64("demuxer-cache-time"), m.get_f64("duration")) {
                    (Some(c), Some(d)) => c >= d - 1.0,
                    _ => false,
                };
                let enough = ahead * 1000.0 >= alwywatch_core::together_ready_buffer_ms() as f64
                    || to_end
                    || loaded_since.is_some_and(|t| t.elapsed() > Duration::from_secs(8));
                if here && enough {
                    ready_sent = true;
                    t.send.as_ref()(FromPlayer::Ready);
                }
            }
        }
        if let Some(r) = &room
            && started
            && !r.hold
            && Instant::now() >= r.at
            // Only while playing/paused like the room (the room's echo of a change of ours
            // comes first).
            && paused != r.playing
            && Instant::now() >= next_check
            // A seek on its way (the viewer's, which `time-pos` already shows): correcting now
            // would undo it and then take it for our own.
            && !m.get_flag("seeking").unwrap_or(false)
        {
            let (playing, position_ms, at) = (r.playing, r.position_ms, r.at);
            next_check = Instant::now() + Duration::from_millis(500);
            let expected = position_ms
                + if playing {
                    at.elapsed().as_millis() as u64
                } else {
                    0
                };
            // `time-pos` is the shown frame's time: playing, the real position is on average half
            // a frame later (Android and browsers report a continuous position).
            let half_frame = if playing {
                m.get_f64("container-fps")
                    .filter(|f| *f > 1.0)
                    .map_or(0.0, |f| 500.0 / f)
            } else {
                0.0
            };
            let actual = m
                .get_f64("time-pos")
                .map_or(expected, |s| (s.max(0.0) * 1000.0 + half_frame) as u64);
            // Passthrough audio can't change speed: seeks only.
            // Just landed after a seek (or the start of a joined room): still apart by more than
            // a speed change closes quickly, so aim further ahead and try again.
            let behind = expected as i64 - actual as i64;
            let mut reseeked = false;
            if reseeks > 0 {
                if playing && (250..3_000).contains(&behind.abs()) {
                    if reseek_learns {
                        // Half the miss: a seek's time varies (cached or not), a full step
                        // would swing to the other side.
                        seek_lead = (seek_lead as i64 + behind / 2).clamp(0, 3_000) as u64;
                    }
                    reseek_learns = true;
                    reseeks -= 1;
                    own_seek = Some(Instant::now());
                    seek_to(&m, expected + seek_lead);
                    next_check = Instant::now() + Duration::from_millis(1_500);
                    reseeked = true;
                } else {
                    reseeks = 0;
                }
            }
            let c =
                alwywatch_core::together_correction(expected, actual, playing, rate, !req.spdif);
            if reseeked {
            } else if let Some(to) = c.seek_to_ms {
                own_seek = Some(Instant::now());
                seek_to(&m, to + if playing { seek_lead } else { 0 });
                reseeks = if playing { 2 } else { 0 };
                reseek_learns = true;
                // Let the seek land (buffering) before judging again.
                next_check = Instant::now() + Duration::from_millis(1_500);
            }
            if !reseeked && (c.rate - rate).abs() > 0.0001 {
                rate = c.rate;
                let _ = m.command(&["set", "speed", &format!("{rate:.3}")]);
            }
        }
        if let Some(rx) = &req.notes {
            while let Ok(t) = rx.try_recv() {
                note = Some((t, Instant::now()));
            }
        }
        let reason = event.reason;
        match event.id {
            mpv::EVENT_FILE_LOADED => {
                for s in &req.external_subs {
                    let _ = m.command(&[
                        "sub-add",
                        &s.url,
                        "auto",
                        s.title.as_deref().unwrap_or(""),
                        s.language.as_deref().unwrap_or(""),
                    ]);
                }
                tracks = read_tracks(&m);
                let rules = TrackRules {
                    default_audio: selected(&m, "aid")
                        .and_then(|id| tracks.find(TrackKind::Audio, &id)),
                    ..req.tracks.rules.clone()
                };
                let choice = choose_tracks(pref.clone(), rules, tracks.infos.clone());
                if let Some(a) = choice.audio {
                    let _ = m.command(&["set", "aid", &tracks.mpv_ids[a as usize]]);
                }
                let sid = choice
                    .subtitle
                    .map_or("no", |s| tracks.mpv_ids[s as usize].as_str());
                let _ = m.command(&["set", "sid", sid]);
                applied = (selected(&m, "aid"), selected(&m, "sid"));
                report(snapshot(PlaybackEvent::Start, false));
            }
            // The first one is the start itself, not the viewer moving (in a room: check where
            // it landed, the loading took time).
            mpv::EVENT_PLAYBACK_RESTART if !started => {
                started = true;
                reseeks = 2;
                reseek_learns = false;
            }
            mpv::EVENT_PLAYBACK_RESTART
                if own_seek
                    .take()
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(3)) => {}
            mpv::EVENT_PLAYBACK_RESTART => {
                send_user(&m, &mut room);
                // Our own seek: the room hasn't echoed it yet, don't pull back meanwhile.
                next_check = Instant::now() + Duration::from_secs(2);
            }
            mpv::EVENT_END_FILE => {
                // The next episode follows only with the setting on and the countdown not
                // cancelled (C / "Keep watching").
                let finished = reason == Some(mpv::END_FILE_EOF) && req.auto_next && !cancelled;
                let error = (reason == Some(mpv::END_FILE_ERROR))
                    .then(|| tr!("The player could not play this file."));
                report(Progress {
                    finished,
                    error,
                    ..last_pos
                });
                break;
            }
            mpv::EVENT_SHUTDOWN => {
                report(last_pos);
                break;
            }
            mpv::EVENT_CLIENT_MESSAGE
                if event.message.first().map(String::as_str) == Some("alwy") =>
            {
                let pos = m
                    .get_f64("time-pos")
                    .map(|s| (s.max(0.0) * 1000.0) as u64)
                    .unwrap_or(0);
                let dur = m.get_f64("duration").map(|s| (s * 1000.0) as u64);
                let prompt = playback_prompt(req.segments.clone(), pos, dur, req.has_next);
                match event.message.get(1).map(String::as_str) {
                    Some("skip") => {
                        if let Some(seg) = prompt.skip {
                            seek_to(&m, seg.end_ms);
                        }
                    }
                    Some("next") if req.has_next => go = Some(Go::Next),
                    Some("previous") if req.has_previous => go = Some(Go::Previous),
                    Some("cancel") => {
                        cancelled = true;
                        countdown = None;
                        let _ = m.command(&["show-text", "", "1"]);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        if let Some(g) = go {
            report(Progress {
                go: Some(g),
                ..snapshot(PlaybackEvent::Stop, false)
            });
            break;
        }
        // Keep the latest position: after END_FILE the properties are gone.
        let now = snapshot(PlaybackEvent::Stop, false);
        if now.duration_ms.is_some() {
            last_pos = now;
        }
        // The viewer switched audio or subtitles (mpv's # and j keys): remember it for the
        // movie or the show.
        if !tracks.infos.is_empty() {
            let now = (selected(&m, "aid"), selected(&m, "sid"));
            for (kind, before, after) in [
                (TrackKind::Audio, &applied.0, &now.0),
                (TrackKind::Subtitle, &applied.1, &now.1),
            ] {
                if before != after {
                    let picked = after.as_deref().and_then(|id| tracks.find(kind, id));
                    if after.is_none() || picked.is_some() {
                        let p = pick_track(pref.clone(), kind, tracks.infos.clone(), picked);
                        (req.tracks.save)(p.clone());
                        pref = Some(p);
                    }
                }
            }
            applied = now;
        }
        let is_paused = m.get_flag("pause").unwrap_or(false);
        if is_paused != paused {
            paused = is_paused;
            // The player's own pauses update `paused` as they make them: this one is the viewer's.
            send_user(&m, &mut room);
            next_check = Instant::now() + Duration::from_secs(2);
            report(snapshot(
                if paused {
                    PlaybackEvent::Pause
                } else {
                    PlaybackEvent::Progress
                },
                false,
            ));
        }
        if !paused && last.elapsed() >= Duration::from_secs(10) {
            last = Instant::now();
            report(snapshot(PlaybackEvent::Progress, false));
        }
        // Short notes: the room ("Sam paused"), an invitation (longer, to be read).
        let mut view_note = String::new();
        // The room waits (loading, a start a moment ahead): said as long as it lasts.
        let waiting = room
            .as_ref()
            .filter(|r| r.hold || Instant::now() < r.at)
            .and_then(|r| r.waiting.clone());
        if let Some(w) = waiting {
            if view.is_some() {
                view_note = w;
            } else {
                let _ = m.command(&["show-text", &w, "300"]);
            }
        } else if let Some((t, at)) = &note {
            if at.elapsed() < Duration::from_secs(6) {
                if view.is_some() {
                    view_note = t.clone();
                } else {
                    let _ = m.command(&["show-text", t, "900"]);
                    continue;
                }
            } else {
                note = None;
            }
        }
        let mut view_skip = String::new();
        let mut view_countdown = 0;
        let mut view_near_end = false;
        // Skip intro / next episode prompts, shared with the other players (core).
        let Some(dur) = last_pos.duration_ms else {
            if let Some(v) = view {
                push_view(
                    &m,
                    v,
                    &req,
                    &mut shown,
                    &mut lists,
                    view_note,
                    view_skip,
                    view_countdown,
                    view_near_end,
                );
            }
            continue;
        };
        let pos = last_pos.position_ms;
        let prompt = playback_prompt(req.segments.clone(), pos, Some(dur), req.has_next);
        // "Next episode" in the credits, or near the end when the server marks no credits
        // (the core decides, as for Android).
        view_near_end = prompt.next_episode;
        if let Some(seg) = &prompt.skip
            && req.auto_skip_intro
            && matches!(seg.kind, SegmentKind::Intro | SegmentKind::Recap)
            && !skipped.contains(&seg.start_ms)
        {
            skipped.push(seg.start_ms);
            seek_to(&m, seg.end_ms);
        }
        let text = if prompt.credits && req.auto_next && !cancelled && !paused {
            let since = *countdown.get_or_insert_with(Instant::now);
            let left = req.countdown.saturating_sub(since.elapsed());
            if left.is_zero() {
                report(Progress {
                    go: Some(Go::Next),
                    ..snapshot(PlaybackEvent::Stop, false)
                });
                break;
            }
            view_countdown = left.as_secs() as u32 + 1;
            Some(tr!(
                "Next episode in {seconds} s   ·   > now   ·   C to keep watching",
                seconds = view_countdown
            ))
        } else {
            if !prompt.credits {
                countdown = None;
            }
            // A button on the in-window player; nothing in mpv's window (S still skips there).
            if let Some(seg) = &prompt.skip {
                view_skip = skip_label(seg.kind);
            }
            None
        };
        if let Some(v) = view {
            push_view(
                &m,
                v,
                &req,
                &mut shown,
                &mut lists,
                view_note,
                view_skip,
                view_countdown,
                view_near_end,
            );
        } else if let Some(t) = text {
            // Refreshed every loop (0.5 s), so it disappears soon after the prompt ends.
            let _ = m.command(&["show-text", &t, "900"]);
        }
    }
    Ok(())
}

/// The controls' track and sound-output lists, read again only when they may have changed:
/// a full read is dozens of mpv calls (and a JSON parse), and the loop turns 10 times a second.
#[derive(Default)]
struct Lists {
    /// What the track lists depend on: how many tracks, the audio and subtitle chosen.
    tracks_key: Option<(Option<String>, Option<String>, Option<String>)>,
    audio: Vec<TrackItem>,
    subtitles: Vec<TrackItem>,
    /// The device chosen and when the outputs were read (devices come and go: every 3 s).
    outputs_key: Option<(Option<String>, Instant)>,
    outputs: Vec<TrackItem>,
}

/// Sends what the controls show when it changed.
#[allow(clippy::too_many_arguments)] // the loop's state, passed as is
fn push_view(
    m: &Mpv,
    v: &ViewLink,
    req: &PlayRequest,
    shown: &mut PlayerView,
    lists: &mut Lists,
    note: String,
    skip: String,
    countdown: u32,
    near_end: bool,
) {
    let ms = |p: &str| m.get_f64(p).map_or(0, |s| (s.max(0.0) * 1000.0) as u64);
    let position_ms = ms("time-pos");
    let tracks = |kind: &str| {
        let count: usize = m
            .get_string("track-list/count")
            .and_then(|c| c.parse().ok())
            .unwrap_or(0);
        let mut out = Vec::new();
        if kind == "sub" {
            out.push(TrackItem {
                id: "no".into(),
                label: tr!("Off"),
                selected: matches!(m.get_string("sid").as_deref(), Some("no" | "false") | None),
            });
        }
        for i in 0..count {
            let prop = |n: &str| {
                m.get_string(&format!("track-list/{i}/{n}"))
                    .filter(|v| !v.is_empty())
            };
            if prop("type").as_deref() != Some(kind) {
                continue;
            }
            let Some(id) = prop("id") else { continue };
            let lang = prop("lang").map(|l| language_name(&l));
            let mut parts: Vec<String> = lang.iter().map(|(_, name)| name.clone()).collect();
            // A title that only repeats the language (in English or translated) adds nothing.
            if let Some(t) = prop("title").filter(|t| {
                !lang
                    .as_ref()
                    .is_some_and(|(en, name)| t == name || (!en.is_empty() && t == en))
            }) {
                parts.push(t);
            }
            if kind == "audio"
                && let Some(c) = prop("codec")
            {
                parts.push(c.to_uppercase());
            }
            if m.get_flag(&format!("track-list/{i}/forced"))
                .unwrap_or(false)
            {
                parts.push(tr!("forced"));
            }
            if parts.is_empty() {
                parts.push(tr!("Track {id}", id = id));
            }
            out.push(TrackItem {
                id,
                label: parts.join(" · "),
                selected: m
                    .get_flag(&format!("track-list/{i}/selected"))
                    .unwrap_or(false),
            });
        }
        out
    };
    let key = (
        m.get_string("track-list/count"),
        m.get_string("aid"),
        m.get_string("sid"),
    );
    if lists.tracks_key.as_ref() != Some(&key) {
        lists.audio = tracks("audio");
        lists.subtitles = tracks("sub");
        lists.tracks_key = Some(key);
    }
    let device = m.get_string("audio-device");
    if !lists
        .outputs_key
        .as_ref()
        .is_some_and(|(d, at)| *d == device && at.elapsed() < Duration::from_secs(3))
    {
        lists.outputs = outputs(m);
        lists.outputs_key = Some((device, Instant::now()));
    }
    let now = PlayerView {
        // Steps of a quarter second: fewer UI updates, smooth enough for the bar and clock.
        position_ms: position_ms / 250 * 250,
        duration_ms: ms("duration"),
        cache_ms: ms("demuxer-cache-time") / 1000 * 1000,
        paused: m.get_flag("pause").unwrap_or(false),
        skip,
        countdown,
        note,
        has_next: req.has_next,
        has_previous: req.has_previous,
        near_end,
        audio: lists.audio.clone(),
        subtitles: lists.subtitles.clone(),
        volume: m
            .get_f64("volume")
            .map_or(100, |v| v.clamp(0.0, 100.0).round() as u32),
        muted: m.get_flag("mute").unwrap_or(false),
        outputs: lists.outputs.clone(),
    };
    if now != *shown {
        (v.show)(now.clone());
        *shown = now;
    }
}

/// The devices of the audio output in use (PipeWire, PulseAudio, WASAPI...), the system's
/// choice first; empty when there is no choice to make.
fn outputs(m: &Mpv) -> Vec<TrackItem> {
    let chosen = m.get_string("audio-device").unwrap_or_default();
    // A node property: mpv gives it as JSON, [{"name": ..., "description": ...}, ...].
    let list: Vec<serde_json::Value> = m
        .get_string("audio-device-list")
        .and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or_default();
    // The output in use (before any sound plays: the first listed, as mpv picks).
    let ao = m.get_string("current-ao").unwrap_or_else(|| {
        list.iter()
            .filter_map(|d| d["name"].as_str()?.split_once('/'))
            .map(|(ao, _)| ao.to_owned())
            .next()
            .unwrap_or_default()
    });
    let mut out = Vec::new();
    for d in &list {
        let Some(name) = d["name"].as_str() else {
            continue;
        };
        let label = if name == "auto" {
            tr!("System default")
        } else if !ao.is_empty() && name.starts_with(&format!("{ao}/")) {
            d["description"]
                .as_str()
                .filter(|d| !d.is_empty())
                .unwrap_or(name)
                .to_owned()
        } else {
            continue;
        };
        out.push(TrackItem {
            selected: name == chosen,
            id: name.to_owned(),
            label,
        });
    }
    if out.len() < 3 {
        // "System default" and the one device it is: nothing to pick.
        out.clear();
    }
    out
}

/// A track language's name: (English, in the selected language). The English one is what a
/// track title that only repeats the language says.
pub(crate) fn language_name(code: &str) -> (&'static str, String) {
    match code.to_ascii_lowercase().as_str() {
        "fre" | "fra" | "fr" => ("French", tr!("French")),
        "eng" | "en" => ("English", tr!("English")),
        "ger" | "deu" | "de" => ("German", tr!("German")),
        "spa" | "es" => ("Spanish", tr!("Spanish")),
        "ita" | "it" => ("Italian", tr!("Italian")),
        "jpn" | "ja" => ("Japanese", tr!("Japanese")),
        "dut" | "nld" | "nl" => ("Dutch", tr!("Dutch")),
        "por" | "pt" => ("Portuguese", tr!("Portuguese")),
        "kor" | "ko" => ("Korean", tr!("Korean")),
        "chi" | "zho" | "zh" => ("Chinese", tr!("Chinese")),
        "rus" | "ru" => ("Russian", tr!("Russian")),
        "ara" | "ar" => ("Arabic", tr!("Arabic")),
        "pol" | "pl" => ("Polish", tr!("Polish")),
        "und" => ("Unknown language", tr!("Unknown language")),
        _ => ("", code.to_owned()),
    }
}

/// mpv's audio and subtitle tracks, numbered for the core, with their mpv ids.
#[derive(Default)]
struct Tracks {
    infos: Vec<TrackInfo>,
    mpv_ids: Vec<String>,
}

impl Tracks {
    fn find(&self, kind: TrackKind, mpv_id: &str) -> Option<u32> {
        self.infos
            .iter()
            .find(|t| t.kind == kind && self.mpv_ids[t.id as usize] == mpv_id)
            .map(|t| t.id)
    }
}

fn read_tracks(m: &Mpv) -> Tracks {
    let mut out = Tracks::default();
    let count: usize = m
        .get_string("track-list/count")
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    for i in 0..count {
        let prop = |name: &str| {
            m.get_string(&format!("track-list/{i}/{name}"))
                .filter(|v| !v.is_empty())
        };
        let kind = match prop("type").as_deref() {
            Some("audio") => TrackKind::Audio,
            Some("sub") => TrackKind::Subtitle,
            _ => continue,
        };
        let Some(id) = prop("id") else { continue };
        out.infos.push(TrackInfo {
            id: out.infos.len() as u32,
            kind,
            language: prop("lang"),
            title: prop("title"),
            forced: m
                .get_flag(&format!("track-list/{i}/forced"))
                .unwrap_or(false),
        });
        out.mpv_ids.push(id);
    }
    out
}

/// The selected track id of "aid"/"sid"; None when off ("no") or not decided yet.
fn selected(m: &Mpv, prop: &str) -> Option<String> {
    m.get_string(prop)
        .filter(|v| !matches!(v.as_str(), "no" | "auto" | "false" | ""))
}

fn seek_to(m: &Mpv, ms: u64) {
    // Exact: lands on the frame at `ms`, not the keyframe before (rooms compare frames).
    let _ = m.command(&[
        "seek",
        &format!("{:.3}", ms as f64 / 1000.0),
        "absolute+exact",
    ]);
}

/// The skip button: "Skip intro".
fn skip_label(kind: SegmentKind) -> String {
    match kind {
        SegmentKind::Intro => tr!("Skip intro"),
        SegmentKind::Credits => tr!("Skip credits"),
        SegmentKind::Recap => tr!("Skip recap"),
        SegmentKind::Preview => tr!("Skip preview"),
        SegmentKind::Commercial => tr!("Skip ad"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// What `look` sets, with `background-box` refused when `old_mpv`.
    fn applied(look: &SubLook, old_mpv: bool) -> Vec<(String, String)> {
        let out = RefCell::new(Vec::new());
        look.apply(|k, v| {
            if old_mpv && v == "background-box" {
                return Err("unknown".into());
            }
            out.borrow_mut().push((k.to_owned(), v.to_owned()));
            Ok(())
        });
        out.into_inner()
    }

    fn value(set: &[(String, String)], key: &str) -> String {
        set.iter().rev().find(|(k, _)| k == key).unwrap().1.clone()
    }

    #[test]
    fn sub_look_sets_every_value_so_changes_back_apply_live() {
        let plain = applied(&SubLook::default(), false);
        assert_eq!(value(&plain, "sub-font-size"), "55");
        assert_eq!(value(&plain, "sub-color"), "#FFFFFF");
        assert_eq!(value(&plain, "sub-margin-y"), "22");
        assert_eq!(value(&plain, "sub-back-color"), "#00000000");
        assert_eq!(value(&plain, "sub-border-style"), "outline-and-shadow");
        let look = SubLook {
            size: "huge".into(),
            color: "yellow".into(),
            background: true,
            raised: true,
        };
        let set = applied(&look, false);
        assert_eq!(value(&set, "sub-font-size"), "84");
        assert_eq!(value(&set, "sub-color"), "#FFE600");
        assert_eq!(value(&set, "sub-margin-y"), "90");
        assert_eq!(value(&set, "sub-back-color"), BOX);
        assert_eq!(value(&set, "sub-border-style"), "background-box");
        assert_eq!(value(&set, "sub-outline-color"), "#000000");
        // An mpv before 0.37: the opaque box in the outline's colour.
        let old = applied(&look, true);
        assert_eq!(value(&old, "sub-border-style"), "opaque-box");
        assert_eq!(value(&old, "sub-outline-color"), BOX);
    }
}
