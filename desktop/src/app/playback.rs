// SPDX-License-Identifier: AGPL-3.0-or-later
//! The in-window player: mpv draws the video under the window (video.rs), these are its
//! controls (PlayerOverlay in app.slint) and their commands.

use std::rc::Rc;
use std::sync::Arc;

use alwywatch_core::{Item, ItemKind, TogetherMedia};
use i18n::tr;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::{APP, App};
use crate::PlayerTrack;
use crate::mpv::Mpv;
use crate::player::{PlayerView, TrackItem, ViewLink};

/// Settings: the player's volume (0-100) and sound output (mpv's device name), as last set.
pub(super) const VOLUME: &str = "player.volume";
pub(super) const AUDIO_DEVICE: &str = "player.audio_device";

/// What plays, on top of the player: the show (or the film) big, then "S1 · E7 · Its
/// title" (or the film's year) below. `episode`: the previous / next buttons show.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct PlayerHeading {
    pub title: String,
    pub subtitle: String,
    pub episode: bool,
}

impl PlayerHeading {
    /// From the item (cached: works offline).
    pub fn of_item(i: &Item) -> Self {
        Self::new(
            i.kind == ItemKind::Episode,
            &i.title,
            i.series_title.as_deref(),
            i.season_number.zip(i.episode_number),
            i.year,
        )
    }

    /// From a watch together room's title (when this device has no item for it).
    pub fn of_media(m: &TogetherMedia) -> Self {
        Self::new(
            m.kind == "episode",
            &m.title,
            m.series_title.as_deref(),
            m.season.zip(m.episode),
            m.year,
        )
    }

    fn new(
        episode: bool,
        title: &str,
        show: Option<&str>,
        numbers: Option<(u32, u32)>,
        year: Option<i32>,
    ) -> Self {
        if !episode {
            return Self {
                title: title.to_owned(),
                subtitle: year.map(|y| y.to_string()).unwrap_or_default(),
                episode,
            };
        }
        let show = show.filter(|s| !s.trim().is_empty());
        let numbers = numbers.map(|(s, e)| tr!("S{season} · E{episode}", season = s, episode = e));
        // No show known: the episode's title on top, its numbers below.
        let name = show.and(Some(title)).filter(|t| !t.trim().is_empty());
        Self {
            title: show.unwrap_or(title).to_owned(),
            subtitle: numbers
                .into_iter()
                .chain(name.map(str::to_owned))
                .collect::<Vec<_>>()
                .join(" · "),
            episode,
        }
    }

    /// On the player's top-left corner (and the room fixture's).
    pub fn show(&self, ui: &crate::AppWindow) {
        ui.set_player_title(self.title.as_str().into());
        ui.set_player_subtitle(self.subtitle.as_str().into());
        ui.set_player_episode(self.episode);
    }
}

impl App {
    /// The link a new player uses to show itself in the window with `heading` on top.
    pub(super) fn player_view_link(heading: PlayerHeading) -> ViewLink {
        ViewLink {
            attached: Box::new(move |m: Arc<Mpv>| {
                let heading = heading.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(t) = APP.with(|a| a.borrow().upgrade()) {
                        {
                            let mut st = t.state.borrow_mut();
                            st.player_mpv = Some(m);
                            st.player_handover = false;
                        }
                        let ui = t.ui();
                        heading.show(&ui);
                        ui.set_player_pos(0);
                        ui.set_player_dur(0);
                        ui.set_player_skip(SharedString::default());
                        ui.set_player_countdown(0);
                        ui.set_player_note(SharedString::default());
                        // Already full screen (the app is): the player's button says so.
                        ui.set_player_fullscreen(ui.window().is_fullscreen());
                        // The screen's backlight, for the slide on the left half (touch).
                        crate::brightness::warm();
                        ui.set_player_on(true);
                    }
                });
            }),
            show: Box::new(|v: PlayerView| {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(t) = APP.with(|a| a.borrow().upgrade()) {
                        t.show_player_view(v);
                    }
                });
            }),
        }
    }

    fn show_player_view(&self, v: PlayerView) {
        let ui = self.ui();
        let ms = |x: u64| i32::try_from(x).unwrap_or(i32::MAX);
        ui.set_player_pos(ms(v.position_ms));
        ui.set_player_dur(ms(v.duration_ms));
        ui.set_player_cache(ms(v.cache_ms));
        ui.set_player_paused(v.paused);
        ui.set_player_skip(v.skip.into());
        ui.set_player_countdown(v.countdown as i32);
        ui.set_player_note(v.note.into());
        ui.set_player_has_next(v.has_next);
        ui.set_player_has_previous(v.has_previous);
        ui.set_player_near_end(v.near_end);
        ui.set_player_ends_at(if v.duration_ms > v.position_ms {
            crate::localtime::clock_in((v.duration_ms - v.position_ms) / 1000).into()
        } else {
            SharedString::default()
        });
        let (room, count) = self.player_room_label();
        ui.set_player_room_label(room.into());
        ui.set_player_room_count(count as i32);
        let label = |list: &[TrackItem]| {
            list.iter()
                .find(|t| t.selected)
                .map(|t| t.label.split(" · ").next().unwrap_or_default().to_owned())
                .unwrap_or_else(|| tr!("Off"))
        };
        ui.set_player_audio_label(label(&v.audio).into());
        ui.set_player_subtitle_label(label(&v.subtitles).into());
        // The subtitle offset line only while subtitles show.
        ui.set_player_sub_on(v.subtitles.iter().any(|t| t.selected && t.id != "no"));
        // A new list only when it changed (the view comes 4 times a second while playing: new
        // models each time rebuilt the panel's rows and dropped clicks on them).
        let model = |now: ModelRc<PlayerTrack>, list: Vec<TrackItem>| {
            let same = now.row_count() == list.len()
                && list.iter().enumerate().all(|(i, t)| {
                    now.row_data(i).is_some_and(|r| {
                        r.id == t.id.as_str()
                            && r.label == t.label.as_str()
                            && r.selected == t.selected
                    })
                });
            (!same).then(|| {
                ModelRc::new(VecModel::from(
                    list.into_iter()
                        .map(|t| PlayerTrack {
                            id: t.id.into(),
                            label: t.label.into(),
                            selected: t.selected,
                        })
                        .collect::<Vec<_>>(),
                ))
            })
        };
        ui.set_player_volume(v.volume as i32);
        ui.set_player_muted(v.muted);
        if let Some(m) = model(ui.get_player_audio(), v.audio) {
            ui.set_player_audio(m);
        }
        if let Some(m) = model(ui.get_player_subtitles(), v.subtitles) {
            ui.set_player_subtitles(m);
        }
        if let Some(m) = model(ui.get_player_outputs(), v.outputs) {
            ui.set_player_outputs(m);
        }
    }

    /// The whole app full screen or not (the sidebar's button, F11). Not kept: the app always
    /// starts in a window (owner's choice).
    pub(super) fn app_fullscreen_toggle(&self) {
        let ui = self.ui();
        let on = !ui.window().is_fullscreen();
        ui.set_app_fullscreen(on);
        ui.window().set_fullscreen(on);
    }

    /// Progress reports that failed (offline) wait in the cache: retried every minute, as the
    /// phone does when its network comes back. Downloads' housekeeping every 15 minutes.
    pub(crate) fn start_progress_flush(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        self.progress_timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_secs(60),
            move || {
                let Some(a) = w.upgrade() else { return };
                let core = a.core.clone();
                // Every 15 minutes, the downloads' housekeeping too: rules that are due, and
                // shows set to keep their next episodes downloaded.
                let tick = a.progress_ticks.get();
                a.progress_ticks.set(tick.wrapping_add(1));
                let w = Rc::downgrade(&a);
                slint::spawn_local(async move {
                    let _ = core.flush_pending_progress().await;
                    if tick % 15 == 0
                        && core.sync_downloads().await.unwrap_or(0) > 0
                        && let Some(a) = w.upgrade()
                    {
                        a.kick_downloads();
                    }
                    // Every 6 hours, servers kept in sync (what other apps changed).
                    if tick % 360 == 0
                        && let Some(a) = w.upgrade()
                    {
                        a.sync_now();
                    }
                })
                .ok();
            },
        );
    }

    /// "Are you still watching?": a new player counts as a press; then every half minute,
    /// playing alone and nothing pressed for the chosen hours, it pauses and asks.
    pub(super) fn watch_still_watching(self: &Rc<Self>) {
        let mut st = self.state.borrow_mut();
        st.player_input.get_or_insert_with(std::time::Instant::now);
        if st.still_timer.is_some() {
            return;
        }
        let timer = slint::Timer::default();
        let this = Rc::downgrade(self);
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_secs(30),
            move || {
                let Some(t) = this.upgrade() else { return };
                let hours = t
                    .core
                    .get_setting("player.still_watching".into())
                    .ok()
                    .flatten()
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(2);
                let ui = t.ui();
                if hours == 0 || !ui.get_player_on() || ui.get_player_paused() || t.in_room() {
                    return;
                }
                let (mpv, notes, idle) = {
                    let st = t.state.borrow();
                    (
                        st.player_mpv.clone(),
                        st.player_notes.clone(),
                        st.player_input.map(|i| i.elapsed()),
                    )
                };
                if idle.is_some_and(|i| i.as_secs() >= hours * 3600)
                    && let Some(m) = mpv
                {
                    let _ = m.command(&["set", "pause", "yes"]);
                    if let Some(n) = notes {
                        let _ = n.send(tr!("Are you still watching? Press Space to go on."));
                    }
                    t.state.borrow_mut().player_input = Some(std::time::Instant::now());
                }
            },
        );
        st.still_timer = Some(timer);
    }

    /// A control was used (PlayerOverlay's `cmd`).
    pub(super) fn player_cmd(&self, cmd: &str, arg: &str) {
        self.state.borrow_mut().player_input = Some(std::time::Instant::now());
        if cmd == "fullscreen" {
            // One switch for the app and the player: kept when the player closes.
            self.app_fullscreen_toggle();
            let ui = self.ui();
            ui.set_player_fullscreen(ui.get_app_fullscreen());
            return;
        }
        if cmd == "sub-look" {
            self.player_sub_look(arg);
            return;
        }
        // A slide up or down on the left half of the picture (touch): its start asks for the
        // backlight's level (-1: none, the player dims the picture itself), then sets it.
        if cmd == "brightness-start" {
            self.ui()
                .set_player_backlight(crate::brightness::current().unwrap_or(-1.0));
            return;
        }
        if cmd == "brightness" {
            if let Ok(level) = arg.parse::<f32>() {
                crate::brightness::set(level);
            }
            return;
        }
        if cmd == "sub-offset" || cmd == "audio-offset" {
            self.player_offset(cmd == "sub-offset", arg);
            return;
        }
        let Some(m) = self.state.borrow().player_mpv.clone() else {
            return;
        };
        let _ = match cmd {
            "pause" => m.command(&["cycle", "pause"]),
            "seek" => m.command(&["seek", arg, "absolute"]),
            // While dragging: the nearest keyframe answers fast; the release seeks exactly.
            "seek-drag" => m.command(&["seek", arg, "absolute+keyframes"]),
            "rel" => m.command(&["seek", arg]),
            "aid" => m.command(&["set", "aid", arg]),
            "sid" => m.command(&["set", "sid", arg]),
            "volume" => m.command(&["add", "volume", arg]),
            "volume-set" => m.command(&["set", "volume", arg]),
            // The slider let go: the next title starts as loud.
            "volume-keep" => self
                .core
                .set_setting(VOLUME.into(), arg.into())
                .map_err(|e| e.to_string()),
            "output" => {
                let _ = self.core.set_setting(AUDIO_DEVICE.into(), arg.into());
                m.command(&["set", "audio-device", arg])
            }
            "mute" => m.command(&["cycle", "mute"]),
            "skip" | "next" | "previous" | "cancel" => m.command(&["script-message", "alwy", cmd]),
            "close" => m.command(&["quit"]),
            _ => Ok(()),
        };
    }

    /// The subtitle look changed in the player's panel ("player.sub_size=large"): saved like
    /// in Settings (so it follows the viewer to their other devices) and shown at once.
    fn player_sub_look(&self, arg: &str) {
        let Some((key, value)) = arg.split_once('=') else {
            return;
        };
        let valid = match key {
            "player.sub_raised" | "player.sub_bg" => value == "0" || value == "1",
            "player.sub_size" | "player.sub_color" => {
                Self::setting_options(key).is_some_and(|(o, _)| o.contains(&value))
            }
            _ => false,
        };
        if valid && self.setting_now(key) != value {
            let _ = self.core.set_setting(key.into(), value.into());
            self.load_player_settings();
        }
    }

    /// Playback ended (on the UI thread): back to the app.
    pub(super) fn player_closed(self: &Rc<Self>) {
        self.player_closed_keeping(false);
    }

    /// Playback ended; with `keep_view`, the player stays on screen for the one that follows.
    pub(super) fn player_closed_keeping(self: &Rc<Self>, keep_view: bool) {
        // "Watch together" pressed, never started: that room closes with the player.
        if self.ui().get_player_room() {
            self.player_room_cancel();
        }
        self.player_offsets_end();
        {
            let mut st = self.state.borrow_mut();
            st.player_mpv = None;
            st.player_item = None;
            st.player_tx = None;
        }
        self.ui().set_player_can_together(false);
        crate::video::detach();
        if !keep_view {
            self.player_view_off();
        }
    }

    /// Back to the app from the player's screen.
    pub(super) fn player_view_off(self: &Rc<Self>) {
        let ui = self.ui();
        if ui.get_player_on() {
            ui.set_player_on(false);
            // The backlight as it was before a slide changed it.
            crate::brightness::restore();
            // Back to the app as it was: full screen when it is set so (sidebar, F11).
            let app = ui.get_app_fullscreen();
            if ui.window().is_fullscreen() != app {
                ui.window().set_fullscreen(app);
            }
            ui.set_player_fullscreen(false);
        }
    }
}

impl App {
    /// Test hook (headless screenshots, `ALWYWATCH_TEST_PAGE`): the player's controls over
    /// nothing, paused, for `player` (an episode, no previous one), `player-movie` and
    /// `player-in-room` (an episode played in a room of 3), `player-end` (its next episode
    /// counting down).
    pub fn test_player(&self, step: &str) {
        let ui = self.ui();
        let heading = if step == "player-movie" {
            PlayerHeading::of_media(&Self::test_media(false))
        } else {
            PlayerHeading::of_media(&Self::test_media(true))
        };
        heading.show(&ui);
        let tracks = |labels: &[&str]| {
            ModelRc::new(VecModel::from(
                labels
                    .iter()
                    .enumerate()
                    .map(|(i, l)| PlayerTrack {
                        id: i.to_string().into(),
                        label: (*l).into(),
                        selected: i == 0,
                    })
                    .collect::<Vec<_>>(),
            ))
        };
        ui.set_player_audio(tracks(&["English · 5.1", "French · Stereo"]));
        ui.set_player_subtitles(tracks(&["Off", "English"]));
        ui.set_player_dur(2_700_000);
        ui.set_player_pos(754_000);
        ui.set_player_ends_at("22:41".into());
        ui.set_player_paused(true);
        ui.set_player_has_next(step != "player-movie");
        ui.set_player_has_previous(false);
        ui.set_player_volume(70);
        // The end of an episode: "Keep watching" / "Next episode in 8 s" over the controls.
        if step == "player-end" {
            ui.set_player_near_end(true);
            ui.set_player_countdown(8);
        }
        if step == "player-in-room" {
            let n = 3;
            ui.set_player_room_label(i18n::trn!("{n} watching", "{n} watching", n).into());
            ui.set_player_room_count(n);
        } else {
            ui.set_player_can_together(true);
        }
        ui.set_player_on(true);
    }

    /// Test hook (`ALWYWATCH_TEST_PLAY=file`): plays a local file in the window with a fake
    /// 30 s intro and a next episode, to check the player without a server.
    pub fn test_play(self: &Rc<Self>, file: String) {
        use crate::player::{self, PlayRequest, TrackSetup};
        let req = PlayRequest {
            media: alwywatch_core::HttpRequest {
                url: file,
                headers: vec![],
            },
            start_ms: 0,
            audio_device: String::new(),
            volume: None,
            view: Some(Self::player_view_link(PlayerHeading {
                title: "Test pattern".into(),
                subtitle: "S1 · E1 · Bars and tone".into(),
                episode: true,
            })),
            title: "Test pattern S01E01".into(),
            external_subs: vec![],
            tracks: TrackSetup {
                pref: None,
                rules: Default::default(),
                save: Box::new(|_| {}),
            },
            spdif: false,
            segments: vec![alwywatch_core::Segment {
                kind: alwywatch_core::SegmentKind::Intro,
                start_ms: 0,
                end_ms: 30_000,
            }],
            has_next: true,
            has_previous: false,
            auto_skip_intro: false,
            auto_next: true,
            countdown: std::time::Duration::from_secs(10),
            sub_look: Default::default(),
            offsets: Default::default(),
            together: None,
            notes: None,
            now_playing: crate::media_keys::NowPlaying {
                title: "Test pattern S01E01".into(),
                steps: (10, 30),
                window: crate::media_keys::NowPlaying::window_of(self.ui().window()),
                ..Default::default()
            },
        };
        let _ = player::spawn(req, |p| {
            if p.event == alwywatch_core::PlaybackEvent::Stop {
                let _ = slint::invoke_from_event_loop(|| {
                    if let Some(t) = APP.with(|a| a.borrow().upgrade()) {
                        t.player_closed();
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::PlayerHeading;

    #[test]
    fn heading_shows_the_show_then_the_episode() {
        let h = PlayerHeading::new(true, "The Signal", Some("Silo"), Some((2, 7)), Some(2024));
        assert_eq!(h.title, "Silo");
        assert_eq!(h.subtitle, "S2 · E7 · The Signal");
        assert!(h.episode);
        // No show known: the episode's title on top, its numbers below.
        let h = PlayerHeading::new(true, "The Signal", None, Some((2, 7)), None);
        assert_eq!(
            (h.title.as_str(), h.subtitle.as_str()),
            ("The Signal", "S2 · E7")
        );
        // No numbers: the episode's title alone below.
        let h = PlayerHeading::new(true, "Special", Some("Silo"), None, None);
        assert_eq!((h.title.as_str(), h.subtitle.as_str()), ("Silo", "Special"));
    }

    #[test]
    fn heading_of_a_film_has_its_year() {
        let h = PlayerHeading::new(false, "Heat", None, None, Some(1995));
        assert_eq!((h.title.as_str(), h.subtitle.as_str()), ("Heat", "1995"));
        assert!(!h.episode);
        let h = PlayerHeading::new(false, "Heat", None, None, None);
        assert_eq!(h.subtitle, "");
    }
}
