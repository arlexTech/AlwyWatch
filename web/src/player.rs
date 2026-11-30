// SPDX-License-Identifier: AGPL-3.0-or-later
//! The player: the browser's video element (its own controls, keyboard and fullscreen), with
//! skip intro/credits, next episode and progress sync on top.
//!
//! The original file plays directly whenever the browser says it can; if it then fails (an
//! audio codec it can't decode, a container it only claimed), the server's HLS transcode takes
//! over at the same position. HLS plays through hls.js (loaded only then, from this site),
//! natively only where there is no MediaSource (iPhone).

use i18n::{tr, trn};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::{use_navigate, use_params_map, use_query_map};
use media_api::{
    AnyServer, DeviceProfile, Item, ItemKind, MediaServer, MediaSource, MediaStream, PlayMethod,
    PlaybackEvent, PlaybackInfo, ProgressReport, Quality, Segment, SegmentKind, ServerKind,
    StreamKind, SubtitleSelection, TrackSelection,
};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};

use crate::prefs;
use crate::profile::Avatar;
use crate::state::{self, fmt_time};
use crate::together::{self, Room};

thread_local! {
    /// When a key or a player control was last used (ms), from one episode to the next: "Are
    /// you still watching?" pauses after the chosen hours without one. 0: a new playback.
    static LAST_INPUT: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
    /// The next player was opened by the countdown (no press).
    static CHAINED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn pressed() {
    LAST_INPUT.with(|l| l.set(js_sys::Date::now()));
}
/// How long the bubble stays, and presses on its side keep adding to it.
const SEEK_BUBBLE_MS: u64 = 900;

/// The "+30" / "−10" bubble: its side, the seconds added up, one count per press.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SeekBubble {
    forward: bool,
    seconds: u32,
    n: u32,
    at: f64,
    fading: bool,
}

impl SeekBubble {
    /// After a press at `now`: adds up while presses on the same side follow each other.
    fn next(prev: Option<&Self>, forward: bool, step: u32, now: f64) -> Self {
        let follows = prev.filter(|p| p.forward == forward && now - p.at < SEEK_BUBBLE_MS as f64);
        SeekBubble {
            forward,
            seconds: follows.map_or(0, |p| p.seconds) + step,
            n: prev.map_or(0, |p| p.n) + 1,
            at: now,
            fading: false,
        }
    }
}

fn test_video() -> Option<web_sys::HtmlMediaElement> {
    web_sys::window()?
        .document()?
        .create_element("video")
        .ok()?
        .dyn_into()
        .ok()
}

/// What this browser decodes, asked to the browser itself.
fn browser_profile() -> DeviceProfile {
    let v = test_video();
    let can = |t: &str| v.as_ref().is_some_and(|v| !v.can_play_type(t).is_empty());
    let ua = web_sys::window()
        .and_then(|w| w.navigator().user_agent().ok())
        .unwrap_or_default();
    let mut video = vec!["h264".to_string()];
    let mut ten_bit = Vec::new();
    if can(r#"video/mp4; codecs="hvc1.1.6.L120.90""#)
        || can(r#"video/mp4; codecs="hev1.1.6.L120.90""#)
    {
        video.push("hevc".into());
        if can(r#"video/mp4; codecs="hvc1.2.4.L153.B0""#) {
            ten_bit.push("hevc".into());
        }
    }
    if can(r#"video/webm; codecs="vp09.00.10.08""#) {
        video.push("vp9".into());
    }
    if can(r#"video/mp4; codecs="av01.0.08M.08""#) {
        video.push("av1".into());
        if can(r#"video/mp4; codecs="av01.0.08M.10""#) {
            ten_bit.push("av1".into());
        }
    }
    let mut audio = vec!["aac".to_string(), "mp3".to_string()];
    for (codec, t) in [
        ("opus", r#"audio/webm; codecs="opus""#),
        ("vorbis", r#"audio/webm; codecs="vorbis""#),
        ("flac", "audio/flac"),
        ("ac3", r#"audio/mp4; codecs="ac-3""#),
        ("eac3", r#"audio/mp4; codecs="ec-3""#),
    ] {
        if can(t) {
            audio.push(codec.into());
        }
    }
    let mut containers: Vec<String> = ["mp4", "m4v", "mov", "webm"].map(String::from).into();
    // Chromium and Firefox play Matroska though few admit it in canPlayType.
    if can("video/x-matroska")
        || can("video/mkv")
        || ua.contains("Chrome/")
        || ua.contains("Firefox/")
    {
        containers.push("mkv".into());
    }
    DeviceProfile {
        // As the Android app. None let Jellyfin size a conversion from the audio's bitrate
        // alone: 416×234 video for a 1080p film.
        max_bitrate: Some(200_000_000),
        containers,
        video_codecs: video,
        video_10bit_codecs: ten_bit,
        audio_codecs: audio,
        subtitle_codecs: vec!["vtt".into(), "srt".into(), "subrip".into()],
        max_width: None,
        max_height: None,
        hdr: vec![],
    }
}

/// HLS through the browser itself only where hls.js can't run (iPhone Safari: no
/// MediaSource). Chrome now says "maybe" for HLS too, but its own player stalled on Jellyfin's
/// conversions (the playlist loaded, never a segment, no error): hls.js wherever it can.
fn native_hls() -> bool {
    let mse = web_sys::window()
        .and_then(|w| js_sys::Reflect::get(&w, &"MediaSource".into()).ok())
        .is_some_and(|m| !m.is_undefined());
    !mse && test_video()
        .is_some_and(|v| !v.can_play_type("application/vnd.apple.mpegurl").is_empty())
}

/// Codec names as servers write them, as the profile does.
fn codec_name(c: &str) -> String {
    match c.to_ascii_lowercase().as_str() {
        "avc" | "avc1" | "h.264" => "h264".into(),
        "h265" | "hev1" | "hvc1" | "h.265" => "hevc".into(),
        "mpeg4" => "mp4v".into(),
        other => other.to_owned(),
    }
}

/// Whether the browser plays this file as it is: container, video codec (and its bit depth)
/// and default audio codec. Plex leaves this to the client (it says yes to everything), and a
/// browser given an audio codec it can't decode often plays the picture silently, with no
/// error to fall back on.
pub fn can_direct(src: &MediaSource, p: &DeviceProfile) -> bool {
    let container_ok = src.container.as_deref().is_none_or(|c| {
        c.split(',').any(|c| {
            let c = c.trim().to_ascii_lowercase();
            let c = if c == "matroska" {
                "mkv".to_string()
            } else {
                c
            };
            p.containers.contains(&c)
        })
    });
    let streams = |k: StreamKind| src.streams.iter().filter(move |s| s.kind == k);
    let video_ok = streams(StreamKind::Video).next().is_none_or(|v| {
        let c = codec_name(&v.codec);
        p.video_codecs.contains(&c)
            && (v.bit_depth.unwrap_or(8) <= 8 || p.video_10bit_codecs.contains(&c))
            && p.max_width.is_none_or(|w| v.width.unwrap_or(0) <= w)
            && p.max_height.is_none_or(|h| v.height.unwrap_or(0) <= h)
    });
    let audio = src
        .default_audio_index
        .and_then(|i| streams(StreamKind::Audio).find(|a| a.index == i))
        .or_else(|| streams(StreamKind::Audio).find(|a| a.is_default))
        .or_else(|| streams(StreamKind::Audio).next());
    let audio_ok = audio.is_none_or(|a| p.audio_codecs.contains(&codec_name(&a.codec)));
    container_ok && video_ok && audio_ok
}

thread_local! {
    /// play() is refused without a click (autoplay rules): the controls are there, nothing to do.
    static IGNORE: Closure<dyn FnMut(JsValue)> = Closure::new(|_| {});
}

fn play(v: &web_sys::HtmlMediaElement) {
    if let Ok(p) = v.play() {
        IGNORE.with(|f| {
            let _ = p.catch(f);
        });
    }
}

/// The hls.js instance of the page, if any (destroyed when the player goes).
type HlsSlot = StoredValue<Option<JsValue>, LocalStorage>;

fn destroy_hls(slot: HlsSlot) {
    if let Some(h) = slot.try_update_value(Option::take).flatten()
        && let Ok(f) = js_sys::Reflect::get(&h, &"destroy".into())
        && let Some(f) = f.dyn_ref::<js_sys::Function>()
    {
        let _ = f.call0(&h);
    }
}

/// Plays an HLS URL: natively, or through hls.js (added to the page once). `failed` is called
/// when it can't (script missing, fatal stream error).
fn play_hls(
    video: &web_sys::HtmlVideoElement,
    url: String,
    slot: HlsSlot,
    failed: impl Fn() + Clone + 'static,
) {
    if native_hls() {
        video.set_src(&url);
        return;
    }
    let attach = {
        let video = video.clone();
        let failed = failed.clone();
        move || {
            // The player went while the script loaded.
            if slot.try_with_value(|_| ()).is_none() {
                return;
            }
            destroy_hls(slot);
            let Some(w) = web_sys::window() else { return };
            let Some(class) = js_sys::Reflect::get(&w, &"Hls".into())
                .ok()
                .and_then(|c| c.dyn_into::<js_sys::Function>().ok())
            else {
                return failed();
            };
            let Ok(hls) = js_sys::Reflect::construct(&class, &js_sys::Array::new()) else {
                return failed();
            };
            let call = |name: &str, a: &JsValue, b: Option<&JsValue>| {
                if let Ok(f) = js_sys::Reflect::get(&hls, &name.into())
                    && let Some(f) = f.dyn_ref::<js_sys::Function>()
                {
                    let _ = match b {
                        Some(b) => f.call2(&hls, a, b),
                        None => f.call1(&hls, a),
                    };
                }
            };
            // Only fatal errors end playback (hls.js recovers from the others itself).
            let on_error = Closure::<dyn FnMut(JsValue, JsValue)>::new(move |_, data: JsValue| {
                if js_sys::Reflect::get(&data, &"fatal".into()).is_ok_and(|f| f.is_truthy()) {
                    failed();
                }
            })
            .into_js_value();
            call("on", &"hlsError".into(), Some(&on_error));
            call("loadSource", &url.clone().into(), None);
            call("attachMedia", &video.clone().into(), None);
            slot.set_value(Some(hls));
        }
    };
    let Some(w) = web_sys::window() else { return };
    if js_sys::Reflect::get(&w, &"Hls".into()).is_ok_and(|h| !h.is_undefined()) {
        attach();
        return;
    }
    let Some(doc) = w.document() else { return };
    let Ok(script) = doc.create_element("script") else {
        return;
    };
    let _ = script.set_attribute("src", "/vendor/hls.light.min.js");
    let onload = Closure::once_into_js(attach);
    let _ = script.add_event_listener_with_callback("load", onload.unchecked_ref());
    let onerror = Closure::once_into_js(failed);
    let _ = script.add_event_listener_with_callback("error", onerror.unchecked_ref());
    if let Some(head) = doc.head() {
        let _ = head.append_child(&script);
    }
}

#[derive(Clone)]
struct Loaded {
    srv: AnyServer,
    item: Item,
    info: PlaybackInfo,
    profile: DeviceProfile,
    /// Filled in after playback started (not worth waiting for).
    segments: Vec<Segment>,
    around: Neighbours,
}

/// What playback needs (title and file, asked at the same time); the rest comes after.
async fn load(acc: &str, id: &str) -> Result<Loaded, String> {
    let c = state::ctx();
    let srv = c
        .server(acc)
        .ok_or_else(|| tr!("This account isn't signed in any more."))?;
    let profile = browser_profile();
    let (item, info) = state::join2(srv.item(id), srv.playback_info(id, &profile)).await;
    let fail = |e: media_api::Error| {
        c.failed(acc, &e);
        state::plain(&e)
    };
    let item = item.map_err(fail)?;
    let info = info.map_err(fail)?;
    if info.sources.is_empty() {
        return Err(tr!("The server has no file to play for this title."));
    }
    Ok(Loaded {
        srv,
        item,
        info,
        profile,
        segments: Vec::new(),
        around: Neighbours::default(),
    })
}

/// The episodes either side of this one (across seasons), when it is one.
#[derive(Clone, Default)]
struct Neighbours {
    previous: Option<Item>,
    next: Option<Item>,
}

/// Skippable parts and the episodes before and after.
async fn extras(srv: &AnyServer, item: &Item) -> (Vec<Segment>, Neighbours) {
    let around = async {
        let (ItemKind::Episode, Some(series), Some(season)) =
            (&item.kind, &item.series_id, &item.season_id)
        else {
            return Neighbours::default();
        };
        let eps = srv.episodes(series, season).await.unwrap_or_default();
        let at = eps.iter().position(|e| e.id == item.id);
        let mut n = Neighbours {
            previous: at
                .and_then(|i| i.checked_sub(1))
                .and_then(|i| eps.get(i))
                .cloned(),
            next: at.and_then(|i| eps.get(i + 1)).cloned(),
        };
        let first = at == Some(0);
        if !first && n.next.is_some() {
            return n;
        }
        // First or last of the season: the last of the one before, the first of the one after.
        let seasons = srv.seasons(series).await.unwrap_or_default();
        let Some(here) = seasons.iter().position(|s| s.id == *season) else {
            return n;
        };
        let before = async {
            match here.checked_sub(1).and_then(|i| seasons.get(i)) {
                // Not back into the specials (season 0) from the first episode.
                Some(s) if first && s.season_number != Some(0) => {
                    srv.episodes(series, &s.id).await.unwrap_or_default().pop()
                }
                _ => None,
            }
        };
        let after = async {
            match seasons.get(here + 1) {
                Some(s) if n.next.is_none() => srv
                    .episodes(series, &s.id)
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .next(),
                _ => None,
            }
        };
        let (before, after) = state::join2(before, after).await;
        n.previous = n.previous.or(before);
        n.next = n.next.or(after);
        n
    };
    let (segments, around) = state::join2(srv.segments(&item.id), around).await;
    (segments.unwrap_or_default(), around)
}

/// Subtitles a browser can draw: text ones (image subtitles need the server to burn them in).
fn text_subtitles(l: &Loaded) -> Vec<(i64, String)> {
    let Some(src) = l.info.sources.first() else {
        return Vec::new();
    };
    let jellyfin = l.srv.session().kind == ServerKind::Jellyfin;
    src.streams
        .iter()
        .filter(|s| s.kind == StreamKind::Subtitle)
        .filter(|s| {
            matches!(
                s.codec.to_lowercase().as_str(),
                "srt" | "subrip" | "vtt" | "webvtt" | "mov_text"
            )
        })
        // Jellyfin converts any text track on request; Plex only hands out external files.
        // Styled ones (ASS/SSA: signs placed on screen, songs) aren't here: as plain text they
        // piled up in the middle of the picture, so the server burns them in instead.
        .filter(|s| jellyfin || s.external.is_some())
        .map(|s| (s.index, sub_label(s)))
        .collect()
}

fn sub_label(s: &MediaStream) -> String {
    s.display_title
        .clone()
        .or(s.title.clone())
        .or(s.language.clone())
        .unwrap_or_else(|| tr!("Subtitles"))
}

/// The subtitles offered: those the page draws, or every one while the server converts (it
/// burns in those the page can't draw).
fn menu_subtitles(l: &Loaded, converting: bool) -> Vec<(i64, String)> {
    if !converting {
        return text_subtitles(l);
    }
    let Some(src) = l.info.sources.first() else {
        return Vec::new();
    };
    src.streams
        .iter()
        .filter(|s| s.kind == StreamKind::Subtitle)
        .map(|s| (s.index, sub_label(s)))
        .collect()
}

/// What the server's conversion must carry for subtitle stream `pick` (-1: none): burned in
/// when the page can't draw it (image subtitles; Plex's embedded ones, which it doesn't hand
/// out), else none (the page draws it). Always explicit, so the server adds none of its own.
fn server_subtitle(l: &Loaded, pick: i64) -> SubtitleSelection {
    if pick < 0 || text_subtitles(l).iter().any(|(i, _)| *i == pick) {
        SubtitleSelection::Off
    } else {
        SubtitleSelection::Stream { index: pick }
    }
}

/// SubRip to WebVTT: a header, and dots in the times.
fn to_vtt(text: &str) -> String {
    if text.trim_start().starts_with("WEBVTT") {
        return text.to_owned();
    }
    let mut out = String::from("WEBVTT\n\n");
    for line in text.replace("\r\n", "\n").lines() {
        if line.contains("-->") {
            out.push_str(&line.replace(',', "."));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// Takes the subtitle tracks off the video, freeing their files.
fn clear_tracks(video: &web_sys::HtmlVideoElement) {
    while let Ok(Some(old)) = video.query_selector("track") {
        if let Some(src) = old.get_attribute("src")
            && src.starts_with("blob:")
        {
            let _ = web_sys::Url::revoke_object_url(&src);
        }
        old.remove();
    }
}

/// Shows the subtitle stream `index` (or none): fetched as text, given to the video as a
/// track from this page (no cross-origin rules on the video itself). `want` is the choice
/// now: a quicker later choice wins over this one.
async fn show_subtitle(
    l: &Loaded,
    video: &web_sys::HtmlVideoElement,
    index: i64,
    want: RwSignal<i64>,
    offset: RwSignal<i32>,
) {
    clear_tracks(video);
    let Some(src) = l.info.sources.first() else {
        return;
    };
    let Some(stream) = src
        .streams
        .iter()
        .find(|s| s.kind == StreamKind::Subtitle && s.index == index)
    else {
        return;
    };
    let session = l.srv.session();
    let url = match (session.kind, &stream.external) {
        (ServerKind::Jellyfin, _) => state::with_token(
            &format!(
                "{}/Videos/{}/{}/Subtitles/{}/Stream.vtt",
                session.base_url, l.item.id, src.id, index
            ),
            session,
        ),
        (_, Some(ext)) => state::with_token(&ext.url, session),
        _ => return,
    };
    let Ok(resp) = state::ctx().http.get(url).send().await else {
        return;
    };
    let Ok(text) = resp.text().await else { return };
    if want.try_get_untracked() != Some(index) {
        return;
    }
    clear_tracks(video);
    let parts = js_sys::Array::of1(&JsValue::from_str(&to_vtt(&text)));
    let bag = web_sys::BlobPropertyBag::new();
    bag.set_type("text/vtt");
    let Ok(blob) = web_sys::Blob::new_with_str_sequence_and_options(&parts, &bag) else {
        return;
    };
    let Ok(blob_url) = web_sys::Url::create_object_url_with_blob(&blob) else {
        return;
    };
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let Ok(track) = doc.create_element("track") else {
        return;
    };
    let _ = track.set_attribute("kind", "subtitles");
    let _ = track.set_attribute(
        "label",
        &stream
            .display_title
            .clone()
            .unwrap_or_else(|| tr!("Subtitles")),
    );
    let _ = track.set_attribute("src", &blob_url);
    let _ = track.set_attribute("default", "");
    // Its cues exist once it has loaded: then they take the title's subtitle offset.
    let shift = video.clone();
    let on_load = Closure::once_into_js(move || {
        shift_cues(&shift, offset.try_get_untracked().unwrap_or(0));
    });
    let _ = track.add_event_listener_with_callback("load", on_load.unchecked_ref());
    let _ = video.append_child(&track);
    // "default" only applies to tracks present at load: show this one explicitly.
    if let Ok(tracks) = js_sys::Reflect::get(video, &"textTracks".into()) {
        let n = js_sys::Reflect::get(&tracks, &"length".into())
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0) as u32;
        for i in 0..n {
            if let Ok(t) = js_sys::Reflect::get_u32(&tracks, i) {
                let mode = if i + 1 == n { "showing" } else { "disabled" };
                let _ = js_sys::Reflect::set(&t, &"mode".into(), &mode.into());
            }
        }
    }
}

/// Moves every cue of the video's subtitle tracks `ms` later (earlier when negative) than in
/// the file: the file's times are kept on each cue the first time, so a new offset replaces the
/// old one instead of adding to it.
fn shift_cues(video: &web_sys::HtmlVideoElement, ms: i32) {
    const START: &str = "awStart";
    const END: &str = "awEnd";
    let get = |o: &JsValue, k: &str| js_sys::Reflect::get(o, &k.into()).ok();
    let Some(tracks) = get(video, "textTracks") else {
        return;
    };
    let count = |o: &JsValue| get(o, "length").and_then(|v| v.as_f64()).unwrap_or(0.0) as u32;
    let by = f64::from(ms) / 1000.0;
    for i in 0..count(&tracks) {
        let Ok(track) = js_sys::Reflect::get_u32(&tracks, i) else {
            continue;
        };
        // Null while a track is off (and not loaded).
        let Some(cues) = get(&track, "cues").filter(|c| c.is_object()) else {
            continue;
        };
        for j in 0..count(&cues) {
            let Ok(cue) = js_sys::Reflect::get_u32(&cues, j) else {
                continue;
            };
            let time = |own: &str, now: &str| {
                if let Some(t) = get(&cue, own).and_then(|v| v.as_f64()) {
                    return t;
                }
                let t = get(&cue, now).and_then(|v| v.as_f64()).unwrap_or(0.0);
                let _ = js_sys::Reflect::set(&cue, &own.into(), &t.into());
                t
            };
            let (start, end) = (time(START, "startTime"), time(END, "endTime"));
            let _ = js_sys::Reflect::set(&cue, &"startTime".into(), &(start + by).max(0.0).into());
            let _ = js_sys::Reflect::set(&cue, &"endTime".into(), &(end + by).max(0.0).into());
        }
    }
}

/// The audio stream (None: the file's own) and subtitle stream (None: off) to start with: the
/// title's remembered choice (made here or in any app), else the settings, by the apps' rules.
/// A key pressed in the panel's subtitle look controls (not the player's shortcuts).
fn in_sub_look(ev: &web_sys::KeyboardEvent) -> bool {
    ev.target()
        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        .and_then(|e| e.closest(".sub-look").ok().flatten())
        .is_some()
}

fn start_tracks(l: &Loaded, prefs: &prefs::PlayerPrefs) -> (Option<i64>, Option<i64>) {
    let Some(src) = l.info.sources.first() else {
        return (None, None);
    };
    let lang = if prefs.sub_lang.is_empty() {
        prefs::browser_language()
    } else {
        prefs.sub_lang.clone()
    };
    let pref = crate::tracks::pref(l.srv.session(), &l.item);
    crate::tracks::start(pref, &prefs.audio_lang, &prefs.sub_mode, &lang, src)
}

/// Remembers a track picked in the player for this movie or show (here and in the apps).
fn remember_track(l: &Loaded, kind: crate::tracks::TrackKind, index: Option<i64>) {
    let Some(src) = l.info.sources.first() else {
        return;
    };
    let old = crate::tracks::pref(l.srv.session(), &l.item);
    let new = crate::tracks::picked(old, kind, src, index);
    crate::tracks::save(l.srv.session(), &l.item, &new);
}

/// Out of the player: back where the viewer came from, else to the title's page (a player
/// opened from a link has nothing to go back to in this site).
fn leave(navigate: &impl Fn(&str, leptos_router::NavigateOptions), acc: &str, id: &str) {
    let history = web_sys::window().and_then(|w| w.history().ok());
    match history {
        // Only when a page of this app came first (the browser's history also counts other
        // sites: a player link opened in a used tab would go back to one of them).
        Some(h) if state::came_from_app() => {
            let _ = h.back();
        }
        _ => navigate(
            &format!("/item/{acc}/{id}"),
            leptos_router::NavigateOptions {
                replace: true,
                ..Default::default()
            },
        ),
    }
}

/// `search` (`?a=b&t=…`, or empty) with its `t` set to `ms`, the other parameters kept in order.
fn with_t(search: &str, ms: u64) -> String {
    let mut set = false;
    let mut parts: Vec<String> = search
        .trim_start_matches('?')
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            if p == "t" || p.starts_with("t=") {
                set = true;
                format!("t={ms}")
            } else {
                p.to_owned()
            }
        })
        .collect();
    if !set {
        parts.push(format!("t={ms}"));
    }
    format!("?{}", parts.join("&"))
}

/// Keeps the address's `t` on where the viewer is (a reload resumes there), in place: no new
/// history entry, and the router doesn't see it (the player stays). Only while the address is
/// still this title's player.
fn keep_t(id: &str, ms: u64) {
    let Some(w) = web_sys::window() else {
        return;
    };
    let loc = w.location();
    let (Ok(path), Ok(search), Ok(hash), Ok(history)) =
        (loc.pathname(), loc.search(), loc.hash(), w.history())
    else {
        return;
    };
    if !path.starts_with("/play/") || !path.ends_with(&format!("/{id}")) {
        return;
    }
    let url = format!("{path}{}{hash}", with_t(&search, ms));
    let state = history.state().unwrap_or(JsValue::NULL);
    let _ = history.replace_state_with_url(&state, "", Some(&url));
}

/// The player's volume and mute, kept for the next titles.
const VOLUME: &str = "aw.player.volume";

/// The player page: one per title (rebuilt when the next episode starts). In a watch
/// together room (`?room=`, the app's seat in it), it follows the room; the seat outlives the
/// page (back to the Room page keeps it).
#[component]
pub fn Player() -> impl IntoView {
    let params = use_params_map();
    let query = use_query_map();
    let room = state::ctx().room;
    let title = Memo::new(move |_| {
        params.with(|p| {
            (
                p.get("acc").unwrap_or_default(),
                p.get("id").unwrap_or_default(),
            )
        })
    });
    move || {
        let (acc, id) = title.get();
        let (start_ms, room_code) = query.with_untracked(|q| {
            (
                q.get("t").and_then(|t| t.parse::<u64>().ok()).unwrap_or(0),
                q.get("room"),
            )
        });
        view! { <PlayerView acc=acc id=id start_ms=start_ms room=room room_code=room_code /> }
    }
}

#[component]
fn PlayerView(
    acc: String,
    id: String,
    start_ms: u64,
    room: Room,
    room_code: Option<String>,
) -> impl IntoView {
    let navigate = use_navigate();
    // Playing in the room this tab has a seat in (not after leaving it).
    let room_code = StoredValue::new(room_code);
    let joined = move || {
        room_code
            .try_with_value(|c| c.as_deref().is_some_and(|c| room.is(c)))
            .unwrap_or(false)
    };
    let prefs = prefs::load();
    let (auto_skip, auto_next, countdown_s) =
        (prefs.auto_skip_intro, prefs.auto_next, prefs.countdown_s);
    let (seek_back_s, seek_forward_s) = (prefs.seek_back_s.max(1), prefs.seek_forward_s.max(1));
    // The subtitle look, changed from the panel while playing too (and saved as Settings does,
    // so the other devices follow).
    let look = RwSignal::new(prefs.clone());
    let set_look = move |f: &dyn Fn(&mut prefs::PlayerPrefs)| {
        let mut p = prefs::load();
        f(&mut p);
        prefs::save(&p);
        look.set(p);
    };
    let still_h = prefs.still_watching_h;
    // Opened by hand: that's a press. Opened by the countdown: the time keeps counting.
    if !CHAINED.with(|c| c.replace(false)) || LAST_INPUT.with(|l| l.get()) == 0.0 {
        pressed();
    }
    // Resuming alone: a few seconds earlier, to find the thread again. Not in a room.
    let start_ms = if start_ms > 0 && room_code.with_value(|c| c.is_none()) {
        start_ms.saturating_sub(u64::from(prefs.resume_rewind_s) * 1000)
    } else {
        start_ms
    };
    // Playback got to where it starts (or the viewer moved): before that the video reads an
    // earlier time (0 while loading), which must not replace the resume point on the server
    // nor in the address.
    let reached = StoredValue::new(start_ms == 0);
    let reached_now = move || reached.try_get_value().unwrap_or(true);
    // Where the address's `t` was last set (seconds).
    let url_t = StoredValue::new(f64::NEG_INFINITY);
    let this_id = StoredValue::new(id.clone());
    let note_t = move |v: &web_sys::HtmlVideoElement| {
        if v.ready_state() == 0 || !reached_now() {
            return;
        }
        let t = v.current_time();
        url_t.set_value(t);
        this_id.with_value(|id| keep_t(id, (t * 1000.0) as u64));
    };
    // The video element outlives this page a little: its "pause" and "timeupdate" (sent when
    // it leaves the page) would find this page's state gone. Every handler checks this first.
    let alive = StoredValue::new(());
    let alive = move || alive.try_get_value().is_some();
    // Shown subtitle stream (-1: none), picked from the settings at start.
    let sub_pick = RwSignal::new(-1i64);
    // Its offset (ms, > 0: later), the title's own (as in the apps), set when it has loaded.
    let sub_offset = RwSignal::new(0i32);
    // Next episode countdown: where the credits started showing, and whether it was cancelled.
    let credits_from = RwSignal::new(None::<u64>);
    let cancelled = RwSignal::new(false);
    let auto_skipped = StoredValue::new(None::<u64>);
    let video = NodeRef::<leptos::html::Video>::new();
    let loaded = RwSignal::new(None::<Result<Loaded, String>>);
    // Playback itself failed (after loading): in plain words.
    let failure = RwSignal::new(None::<String>);
    let pos = RwSignal::new(0u64);
    let transcoding = RwSignal::new(false);
    // The audio track picked in the menu (None: the file's default). Browsers can't switch
    // tracks of a file they play themselves: another one is asked of the server's conversion.
    let audio_pick = RwSignal::new(None::<i64>);
    let hls: HlsSlot = StoredValue::new_local(None);
    let last_report = StoredValue::new(0f64);
    let start_sent = StoredValue::new(false);
    let stopped = StoredValue::new(false);
    // The quality menu: the file as the server has it, the size picked (None: the original
    // when the browser plays it), and a switch in progress (resumes where it was).
    let original = RwSignal::new(None::<PlaybackInfo>);
    let quality = RwSignal::new(None::<Quality>);
    let quality_switch = StoredValue::new(false);
    // ←/→ and double taps on the picture: the steps from Settings (−10 s / +30 s by default), added up in a bubble on that side.
    let bubble = RwSignal::new(None::<SeekBubble>);
    let bubble_shape = Memo::new(move |_| bubble.with(|b| b.map(|b| (b.forward, b.seconds, b.n))));
    let seek_by = move |forward: bool| {
        let Some(v) = video.get_untracked() else {
            return;
        };
        let secs = if forward { seek_forward_s } else { seek_back_s };
        let dur = v.duration();
        let step = f64::from(secs);
        let mut to = v.current_time() + if forward { step } else { -step };
        if dur.is_finite() {
            to = to.min(dur - 0.5);
        }
        v.set_current_time(to.max(0.0));
        let now = js_sys::Date::now();
        let next = bubble.with_untracked(|b| SeekBubble::next(b.as_ref(), forward, secs, now));
        let n = next.n;
        bubble.set(Some(next));
        set_timeout(
            move || {
                // The player may have gone meanwhile.
                if bubble.try_with_untracked(|b| b.as_ref().is_some_and(|b| b.n == n)) == Some(true)
                {
                    bubble.update(|b| {
                        if let Some(b) = b {
                            b.fading = true;
                        }
                    });
                }
            },
            std::time::Duration::from_millis(SEEK_BUBBLE_MS - 250),
        );
    };
    // Fullscreen on the whole player (the video's own button would leave out Skip intro, the
    // next-episode countdown, subtitles and Back).
    let shell = NodeRef::<leptos::html::Div>::new();
    let fullscreen = move || {
        let doc = leptos::prelude::document();
        if doc.fullscreen_element().is_some() {
            doc.exit_fullscreen();
        } else if let Some(p) = shell.get_untracked() {
            let _ = p.request_fullscreen();
        }
    };
    // "Watch together" pressed while watching alone: the room dialog, where it starts from.
    let dialog = RwSignal::new(false);
    let picking = RwSignal::new(false);
    // The side panels: audio, subtitles & quality; who watches together.
    let panel = RwSignal::new(false);
    let room_panel = RwSignal::new(false);
    // The last way the focus moved: a pointer (click, tap) or Tab. Chrome shows a button
    // clicked with the mouse as keyboard-focused (`:focus-visible`) once any key is pressed,
    // and a panel closed with Escape gives its button the focus back: neither was reached with
    // the keyboard, so Space still pauses there.
    let by_pointer = StoredValue::new(false);
    let pointer = window_event_listener(leptos::ev::pointerdown, move |_| {
        by_pointer.set_value(true);
    });
    on_cleanup(move || pointer.remove());
    let keys = window_event_listener(leptos::ev::keydown, move |ev| {
        pressed();
        if ev.key() == "Tab" {
            by_pointer.set_value(false);
        }
        // Text fields only: the seek bar and the volume keep the player's keys.
        let typing = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok())
            .is_some_and(|e| match e.tag_name().as_str() {
                "TEXTAREA" | "SELECT" => true,
                "INPUT" => e.get_attribute("type").as_deref() != Some("range"),
                _ => false,
            });
        if typing || ev.alt_key() || ev.ctrl_key() || ev.meta_key() {
            return;
        }
        // The people picker closes itself; the room dialog, then a panel, here.
        if picking.get_untracked() {
            return;
        }
        // In the subtitle look's buttons: their own keys (Space, Enter), only Escape here.
        if ev.key() != "Escape" && in_sub_look(&ev) {
            return;
        }
        if ev.key() == "Escape" {
            if dialog.get_untracked() {
                // As its Cancel (which also leaves the room it opened).
                if let Ok(Some(b)) =
                    leptos::prelude::document().query_selector(".room-dialog .room-cancel")
                    && let Ok(b) = b.dyn_into::<web_sys::HtmlElement>()
                {
                    b.click();
                }
            } else if panel.get_untracked() {
                panel.set(false);
            } else if room_panel.get_untracked() {
                room_panel.set(false);
            } else {
                return;
            }
            ev.prevent_default();
            return;
        }
        // Not to the video behind the room dialog.
        if dialog.get_untracked() {
            return;
        }
        let forward = match ev.key().as_str() {
            "ArrowRight" => true,
            "ArrowLeft" => false,
            // Wherever the focus is on the page (the video's own keys need it focused).
            k @ (" " | "k" | "K" | "m" | "M") => {
                let Some(v) = video.get_untracked() else {
                    return;
                };
                // A button reached with the keyboard (Tab), or the video itself, already
                // answers Space. One clicked with the mouse (or given the focus back after a
                // panel opened with it) does not: Space still pauses (not Mute, full screen or
                // Close again).
                let on_control = ev
                    .target()
                    .and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok())
                    .is_some_and(|e| match e.tag_name().as_str() {
                        "VIDEO" => true,
                        "BUTTON" | "A" => {
                            !by_pointer.get_value() && e.matches(":focus-visible").unwrap_or(true)
                        }
                        _ => false,
                    });
                if k == " " && on_control {
                    return;
                }
                ev.prevent_default();
                if k.eq_ignore_ascii_case("m") {
                    v.set_muted(!v.muted());
                } else if v.paused() {
                    let _ = v.play();
                } else {
                    let _ = v.pause();
                }
                return;
            }
            "f" | "F" => {
                ev.prevent_default();
                fullscreen();
                return;
            }
            _ => return,
        };
        // Instead of the browser's own 5 s.
        ev.prevent_default();
        seek_by(forward);
    });
    on_cleanup(move || keys.remove());
    // Touch, in thirds as double clicks: two taps on the left or right third seek, and each tap
    // that follows soon after repeats it; two on the middle third enter or leave full screen.
    // The second tap's click is cancelled (no native seek or controls).
    let last_tap = StoredValue::new((0f64, 1u8));
    let on_touch_end = move |ev: web_sys::TouchEvent| {
        let (Some(v), Some(t)) = (video.get_untracked(), ev.changed_touches().get(0)) else {
            return;
        };
        let r = v.get_bounding_client_rect();
        let (x, y) = (
            f64::from(t.client_x()) - r.left(),
            f64::from(t.client_y()) - r.top(),
        );
        // The bottom strip is the browser's control bar.
        if y > r.height() - 72.0 {
            return;
        }
        let zone = third(x, r.width());
        let now = js_sys::Date::now();
        let (at, last) = last_tap.get_value();
        if zone == 1 {
            if last == 1 && now - at < 300.0 {
                ev.prevent_default();
                fullscreen();
                last_tap.set_value((0.0, 1));
            } else {
                last_tap.set_value((now, 1));
            }
            return;
        }
        let forward = zone == 2;
        let following = bubble.with_untracked(|b| {
            b.as_ref()
                .is_some_and(|b| b.forward == forward && now - b.at < SEEK_BUBBLE_MS as f64)
        });
        if following || (last == zone && now - at < 300.0) {
            ev.prevent_default();
            seek_by(forward);
            last_tap.set_value((0.0, zone));
        } else {
            last_tap.set_value((now, zone));
        }
    };
    {
        let (acc, id) = (acc.clone(), id.clone());
        spawn_local(async move {
            let l = load(&acc, &id).await;
            let more = l.as_ref().ok().map(|l| (l.srv.clone(), l.item.clone()));
            loaded.set(Some(l));
            if let Some((srv, item)) = more {
                let (segments, around) = extras(&srv, &item).await;
                loaded.update(|l| {
                    if let Some(Ok(l)) = l {
                        l.segments = segments;
                        l.around = around;
                    }
                });
            }
        });
    }
    let cant_play = move || {
        failure.try_set(Some(tr!(
            "This video can't be played in this browser, even converted by the server."
        )));
    };

    // The subtitles the current conversion was asked with (Default: none asked).
    let burned = StoredValue::new(SubtitleSelection::Default);
    let build_report = move |event: PlaybackEvent| -> Option<(AnyServer, ProgressReport)> {
        let v = video.get_untracked()?;
        let event = match event {
            PlaybackEvent::Progress if v.paused() => PlaybackEvent::Pause,
            e => e,
        };
        let sub = sub_pick.get_untracked();
        let play_method = if transcoding.get_untracked() {
            PlayMethod::Transcode
        } else {
            PlayMethod::Direct
        };
        loaded.with_untracked(|l| {
            let Some(Ok(l)) = l else { return None };
            let src = l.info.sources.first();
            Some((
                l.srv.clone(),
                ProgressReport {
                    item_id: l.item.id.clone(),
                    media_source_id: src.map(|s| s.id.clone()),
                    play_session_id: l.info.play_session_id.clone(),
                    position_ms: if reached_now() {
                        (v.current_time() * 1000.0) as u64
                    } else {
                        ((v.current_time() * 1000.0) as u64).max(start_ms)
                    },
                    duration_ms: v
                        .duration()
                        .is_finite()
                        .then(|| (v.duration() * 1000.0) as u64),
                    event,
                    audio_index: audio_pick
                        .try_get_untracked()
                        .flatten()
                        .or(src.and_then(|s| s.default_audio_index)),
                    subtitle_index: (sub >= 0).then_some(sub),
                    play_method,
                },
            ))
        })
    };
    let report = move |event: PlaybackEvent| {
        let Some((srv, r)) = build_report(event) else {
            return;
        };
        spawn_local(async move {
            let _ = srv.report_progress(&r).await;
        });
    };
    // Stop goes once (leaving, next episode, the room moving on), and nothing after it.
    // The home's copy of Continue watching follows at once (the show page's Resume reads it).
    let this_acc = StoredValue::new(acc.clone());
    let stop = move || {
        if stopped.try_get_value() == Some(false) {
            stopped.set_value(true);
            let Some((srv, r)) = build_report(PlaybackEvent::Stop) else {
                return;
            };
            if let Some(item) = loaded.with_untracked(|l| match l {
                Some(Ok(l)) => Some(l.item.clone()),
                _ => None,
            }) {
                this_acc.with_value(|acc| {
                    crate::browse::note_stopped(acc, &item, r.position_ms, r.duration_ms)
                });
            }
            spawn_local(async move {
                let _ = srv.report_progress(&r).await;
            });
        }
    };

    // Plays the server's conversion carrying subtitle `pick` (-1: none; burned in when the page
    // can't draw it). `restart`: one is playing with other subtitles; it is reported stopped
    // first (Plex ends a session reported stopped, Jellyfin its conversion), then the new one
    // starts where it was (`pos`, see `on_meta`) and reports a fresh start.
    let convert = move |v: web_sys::HtmlVideoElement, pick: i64, restart: bool| {
        let Some(Ok(l)) = loaded.get_untracked() else {
            return;
        };
        let Some(fallback) = l
            .info
            .sources
            .first()
            .map(|s| (s.id.clone(), s.transcode.clone()))
        else {
            return;
        };
        // Jellyfin lists no conversion for a file it thinks plays as is (the browser disagreed,
        // or failed on it): one is asked for at full size (the server copies what it can).
        let force = fallback.1.is_none();
        let sel = TrackSelection {
            source_id: Some(fallback.0),
            audio_index: audio_pick.get_untracked(),
            subtitle: server_subtitle(&l, pick),
            quality: quality
                .get_untracked()
                .or(force.then_some(media_api::quality::FULL_SIZE)),
            reencode: false,
        };
        let stop_old = restart.then(|| build_report(PlaybackEvent::Stop)).flatten();
        // Where the viewer is (a seek that made the original fail lands there, not back at
        // the start): the conversion resumes from it.
        if v.ready_state() > 0 || v.current_time() > 0.0 {
            pos.set((v.current_time() * 1000.0) as u64);
        }
        transcoding.set(true);
        spawn_local(async move {
            if let Some((srv, r)) = stop_old {
                let _ = srv.report_progress(&r).await;
            }
            let info = l
                .srv
                .playback_info_with(&l.item.id, &l.profile, &sel)
                .await
                .ok()
                .filter(|i| i.sources.first().is_some_and(|s| s.transcode.is_some()));
            // Gone, or another pick since: that one plays.
            if !alive() || sub_pick.try_get_untracked() != Some(pick) {
                return;
            }
            let t = match &info {
                Some(i) => i.sources.first().and_then(|s| s.transcode.clone()),
                None => fallback.1,
            };
            let Some(t) = t else { return cant_play() };
            burned.set_value(if info.is_some() {
                sel.subtitle
            } else {
                SubtitleSelection::Default
            });
            if let Some(info) = info {
                loaded.update(|l| {
                    if let Some(Ok(l)) = l {
                        l.info = info;
                    }
                });
            }
            if restart {
                start_sent.set_value(false);
            }
            play_hls(&v, state::media_url(&t, l.srv.session()), hls, cant_play);
            play(&v);
            // Drawn by the page (not burned in).
            match loaded.get_untracked() {
                Some(Ok(l))
                    if pick >= 0
                        && burned.get_value() != (SubtitleSelection::Stream { index: pick }) =>
                {
                    show_subtitle(&l, &v, pick, sub_pick, sub_offset).await
                }
                _ => clear_tracks(&v),
            }
        });
    };

    // The browser said it plays the file, but some don't play without saying so: a picture it
    // can't decode stays black, a sound it can't decode stays silent, a file it chokes on never
    // starts, all with no error event. Checked a few seconds in: then the server converts it,
    // at the same place, as if the file had failed.
    let direct_try = StoredValue::new(0u32);
    let watch_direct = move |v: web_sys::HtmlVideoElement| {
        direct_try.update_value(|n| *n += 1);
        let mine = direct_try.get_value();
        spawn_local(async move {
            for wait in [8_000, 12_000] {
                state::sleep(wait).await;
                if !alive()
                    || transcoding.get_untracked()
                    || direct_try.try_get_value() != Some(mine)
                {
                    return;
                }
                let (has_video, has_audio) = loaded.with_untracked(|l| match l {
                    Some(Ok(l)) => l.info.sources.first().map_or((false, false), |s| {
                        (
                            s.streams.iter().any(|x| x.kind == StreamKind::Video),
                            s.streams.iter().any(|x| x.kind == StreamKind::Audio),
                        )
                    }),
                    _ => (false, false),
                });
                // Paused (autoplay refused, or the viewer paused): nothing to judge.
                let trying = !v.paused();
                // A seek of the viewer's still landing is no stuck file.
                let stuck = trying && v.ready_state() < 2 && !v.seeking();
                let no_picture = has_video && v.ready_state() >= 1 && v.video_width() == 0;
                let prop = |name: &str| {
                    js_sys::Reflect::get(&v, &name.into())
                        .ok()
                        .filter(|x| !x.is_undefined())
                };
                let no_sound = has_audio
                    && trying
                    && v.current_time() > 3.0
                    && (prop("webkitAudioDecodedByteCount").and_then(|x| x.as_f64()) == Some(0.0)
                        || prop("mozHasAudio").and_then(|x| x.as_bool()) == Some(false));
                if stuck || no_picture || no_sound {
                    return convert(v, sub_pick.get_untracked(), true);
                }
            }
        });
    };

    // A size picked in the menu: the conversion restarts at it, here; "Original" goes back to
    // the file itself when the browser plays it (else to the server's own conversion).
    let pick_quality = move |q: Option<Quality>| {
        let (Some(v), Some(info), Some(Ok(l))) = (
            video.get_untracked(),
            original.get_untracked(),
            loaded.get_untracked(),
        ) else {
            return;
        };
        if quality.get_untracked() == q {
            return;
        }
        quality.set(q);
        pos.set((v.current_time() * 1000.0) as u64);
        let Some(src) = info.sources.first().cloned() else {
            return;
        };
        if q.is_none() && src.supports_direct_play && can_direct(&src, &l.profile) {
            if transcoding.get_untracked() {
                if let Some((srv, r)) = build_report(PlaybackEvent::Stop) {
                    spawn_local(async move {
                        let _ = srv.report_progress(&r).await;
                    });
                }
                start_sent.set_value(false);
            }
            destroy_hls(hls);
            transcoding.set(false);
            quality_switch.set_value(true);
            burned.set_value(SubtitleSelection::Default);
            loaded.update(|x| {
                if let Some(Ok(x)) = x {
                    x.info = info;
                }
            });
            v.set_src(&state::media_url(&src.direct, l.srv.session()));
            play(&v);
            watch_direct(v.clone());
            let pick = sub_pick.get_untracked();
            if pick >= 0 {
                spawn_local(async move { show_subtitle(&l, &v, pick, sub_pick, sub_offset).await });
            }
        } else {
            convert(v, sub_pick.get_untracked(), true);
        }
    };

    // Starts the source once both the data and the element are there (once: the extras
    // arriving later don't restart it).
    let ready = Memo::new(move |_| loaded.with(|l| matches!(l, Some(Ok(_)))));
    Effect::new(move |_| {
        let (true, Some(v)) = (ready.get(), video.get()) else {
            return;
        };
        let Some(Ok(l)) = loaded.get_untracked() else {
            return;
        };
        let Some(src) = l.info.sources.first() else {
            return;
        };
        original.set(Some(l.info.clone()));
        let session = l.srv.session().clone();
        sub_offset.set(crate::offsets::get(&session, &l.item.id));
        // The title's choice (or the settings'), once per title.
        let (audio, sub) = if sub_pick.get_untracked() < 0 && audio_pick.get_untracked().is_none() {
            start_tracks(&l, &prefs)
        } else {
            (
                audio_pick.get_untracked(),
                Some(sub_pick.get_untracked()).filter(|p| *p >= 0),
            )
        };
        // Another audio track than the file's, or subtitles only the server can draw: the
        // browser can't switch those in the file itself.
        let drawable = sub.is_none_or(|i| text_subtitles(&l).iter().any(|(t, _)| *t == i));
        if src.supports_direct_play && can_direct(src, &l.profile) && audio.is_none() && drawable {
            v.set_src(&state::media_url(&src.direct, &session));
            play(&v);
            watch_direct(v.clone());
            if let Some(i) = sub {
                sub_pick.set(i);
                spawn_local(async move { show_subtitle(&l, &v, i, sub_pick, sub_offset).await });
            }
        } else {
            // Converted: the server must know the tracks before it starts (it would add its
            // own pick otherwise).
            if audio.is_some() {
                audio_pick.set(audio);
            }
            let pick = sub.unwrap_or(-1);
            sub_pick.set(pick);
            convert(v, pick, false);
        }
    });

    // The original file failed: same position, through the server (once; if that fails too,
    // say so).
    let on_error = move |_| {
        if !alive() {
            return;
        }
        let (Some(Ok(_)), Some(v)) = (loaded.get_untracked(), video.get_untracked()) else {
            return;
        };
        // An emptied source (leaving) is no failure.
        if v.get_attribute("src").is_some_and(|s| s.is_empty()) {
            return;
        }
        if transcoding.get_untracked() {
            return cant_play();
        }
        convert(v, sub_pick.get_untracked(), false);
    };

    // Leaving the player of a room: the host takes everyone back to the waiting room (to pick
    // something else; nobody leaves). Not when the page makes way for the room's next title.
    let switching = StoredValue::new(false);
    on_cleanup(move || {
        if switching.try_get_value() == Some(false)
            && joined()
            && room.hosting_untracked()
            && room
                .state
                .with_untracked(|s| s.as_ref().is_some_and(|s| s.started))
        {
            room.lobby(room.expected().map_or(0, |(p, _)| p));
        }
        stop();
        destroy_hls(hls);
        // Stop downloading: a removed video keeps its connection until collected.
        if let Some(v) = video.get_untracked() {
            clear_tracks(&v);
            let _ = v.pause();
            v.set_src("");
            let _ = v.remove_attribute("src");
            v.load();
        }
    });

    // This title isn't the room's (the room moved to one we don't have): don't send.
    let off_title = StoredValue::new(false);
    let dialog_at = RwSignal::new(0u64);
    // How long a seek takes to land while playing (a converted stream reloads): the next seek
    // aims that far ahead. Learnt from where the last seeks landed; `reseeks` = tries left.
    let seek_lead = StoredValue::new(0u64);
    let reseeks = StoredValue::new(0u8);
    // Where the room's last seek here aims (seconds): landing there is no move of the viewer's
    // own, so it isn't sent back to the room (a late landing would pull everyone back).
    let room_seek = StoredValue::new(None::<f64>);
    let seek_room = move |v: &web_sys::HtmlVideoElement, ms: u64| {
        room_seek.set_value(Some(ms as f64 / 1000.0));
        v.set_current_time(ms as f64 / 1000.0);
    };
    let started = StoredValue::new(false);
    let on_meta = move |_| {
        if !alive() {
            return;
        }
        let Some(v) = video.get_untracked() else {
            return;
        };
        let first = !started.get_value();
        started.set_value(true);
        let switched = quality_switch
            .try_update_value(std::mem::take)
            .unwrap_or(false);
        let at = if (transcoding.get_untracked() || switched) && pos.get_untracked() > 0 {
            pos.get_untracked()
        } else {
            start_ms
        };
        let Some((srv, item)) = loaded.with_untracked(|l| match l {
            Some(Ok(l)) => Some((l.srv.clone(), l.item.clone())),
            _ => None,
        }) else {
            return;
        };
        // In a room: a title chosen here is announced, one chosen by the room follows it.
        if joined() && first && room.announce.get_value() {
            room.announce.set_value(false);
            room.send(Some((srv.clone(), item.clone())), true, at);
        } else if joined()
            && room.plays(&item)
            && let Some((exp, playing)) = room.expected()
        {
            if playing {
                // Lands later than asked (loading): aim ahead, then check where it landed.
                seek_room(&v, exp + seek_lead.get_value());
                reseeks.set_value(2);
            } else {
                seek_room(&v, exp);
            }
            if !playing {
                let _ = v.pause();
            }
            return;
        }
        if at > 0 {
            v.set_current_time(at as f64 / 1000.0);
        }
    };

    // Stays in step with the room every half second: slightly faster or slower for small drifts,
    // a seek past 2 s (`together_correction`, shared with the apps). Not right after our own
    // change (the room hasn't echoed it yet) nor while a seek lands.
    let own_hold = StoredValue::new(0.0f64);
    let seek_hold = StoredValue::new(0.0f64);
    // False once a speed change didn't close the gap: seeks only.
    let rate_works = StoredValue::new(true);
    let rate_check = StoredValue::new((0.0f64, 0u64));
    // A start: paused at the room's position until every player has loaded the title, then
    // play at the instant the room says (the same for everyone, on the server's clock).
    let loaded_since = StoredValue::new(None::<f64>);
    let start_timer = StoredValue::new(0i64);
    let wait_start = move |v: web_sys::HtmlVideoElement, phase: together::Phase, at: u64| {
        if !v.paused() {
            let _ = v.pause();
        }
        if (v.playback_rate() - 1.0).abs() > 0.0001 {
            v.set_playback_rate(1.0);
        }
        let cur = (v.current_time() * 1000.0) as u64;
        if !v.seeking() && v.ready_state() >= 1 && cur.abs_diff(at) > 300 {
            seek_room(&v, at);
        }
        match &phase {
            together::Phase::StartsIn(ms) => {
                let key = room
                    .state
                    .with_untracked(|s| s.as_ref().map_or(0, |s| s.at_ms));
                if start_timer.get_value() != key {
                    start_timer.set_value(key);
                    let delay = std::time::Duration::from_millis((*ms).max(0) as u64);
                    set_timeout(
                        move || {
                            if !alive() || !joined() {
                                return;
                            }
                            if let (Some(v), Some((_, true))) =
                                (video.get_untracked(), room.expected())
                            {
                                play(&v);
                            }
                            room.waiting.try_set(None);
                        },
                        delay,
                    );
                }
            }
            together::Phase::Loading { me: true, .. } if !room.ready_sent() => {
                let here = v.ready_state() >= 3 && !v.seeking() && cur.abs_diff(at) <= 500;
                let now = together::now_ms();
                if !here {
                    loaded_since.set_value(None);
                } else if loaded_since.get_value().is_none() {
                    loaded_since.set_value(Some(now));
                }
                let t = v.current_time();
                let b = v.buffered();
                let end = (0..b.length())
                    .filter_map(|i| Some((b.start(i).ok()?, b.end(i).ok()?)))
                    .find(|(s, e)| *s <= t + 0.5 && t <= *e)
                    .map_or(t, |(_, e)| e);
                let d = v.duration();
                let enough = (end - t) * 1000.0 >= keep_service::together::READY_BUFFER_MS as f64
                    || (d.is_finite() && end >= d - 1.0)
                    || loaded_since.get_value().is_some_and(|s| now - s > 8_000.0);
                if here && enough {
                    room.ready();
                }
            }
            _ => {}
        }
        let text = together::waiting_text(&phase, room.ready_sent());
        if room.waiting.get_untracked() != text {
            room.waiting.set(text);
        }
    };
    let follow = move || {
        if !alive() || !joined() || room.busy() || off_title.get_value() {
            return;
        }
        if let (Some(v), Some((phase, at, _))) = (video.get_untracked(), room.phase())
            && phase != together::Phase::Live
        {
            return wait_start(v, phase, at);
        }
        if room.waiting.get_untracked().is_some() {
            room.waiting.set(None);
        }
        let now = together::now_ms();
        if now < own_hold.get_value() || now < seek_hold.get_value() {
            return;
        }
        let (Some(v), Some((exp, playing))) = (video.get_untracked(), room.expected()) else {
            return;
        };
        // HAVE_FUTURE_DATA; and only while playing/paused like the room.
        if v.ready_state() < 3 || v.paused() == playing || v.ended() {
            return;
        }
        let at = (v.current_time() * 1000.0) as u64;
        if reseeks.get_value() > 0 {
            // Just landed after a seek: still apart by more than a speed change closes quickly,
            // so aim further ahead next time and try again.
            let behind = exp as i64 - at as i64;
            if playing && (250..3_000).contains(&behind.abs()) {
                // Half the miss: a seek's time varies (cached or not), a full step would swing
                // to the other side.
                let lead = (seek_lead.get_value() as i64 + behind / 2).clamp(0, 3_000) as u64;
                seek_lead.set_value(lead);
                reseeks.update_value(|n| *n -= 1);
                seek_room(&v, exp + lead);
                seek_hold.set_value(now + 1_500.0);
                return;
            }
            reseeks.set_value(0);
        }
        let current = v.playback_rate();
        let c = keep_service::together::together_correction(
            exp,
            at,
            playing,
            current,
            rate_works.get_value(),
        );
        if let Some(to) = c.seek_to_ms {
            let lead = if playing { seek_lead.get_value() } else { 0 };
            seek_room(&v, to + lead);
            seek_hold.set_value(now + 1_500.0);
            reseeks.set_value(if playing { 2 } else { 0 });
        }
        let drift = at.abs_diff(exp);
        if (c.rate - current).abs() > 0.0001 {
            if (current - 1.0).abs() < 0.0001 {
                rate_check.set_value((now + 6_000.0, drift));
            }
            v.set_playback_rate(c.rate);
        } else if (current - 1.0).abs() > 0.0001 {
            let (when, before) = rate_check.get_value();
            if now >= when {
                if drift * 10 > before * 8 {
                    rate_works.set_value(false);
                    v.set_playback_rate(1.0);
                }
                rate_check.set_value((now + 6_000.0, drift));
            }
        }
    };
    if let Ok(h) = set_interval_with_handle(follow, std::time::Duration::from_millis(500)) {
        on_cleanup(move || h.clear());
    }

    // "Are you still watching?": playing alone, nothing pressed for the chosen hours.
    let still_asked = StoredValue::new(false);
    if still_h > 0 {
        let check = move || {
            if !alive() || joined() {
                return;
            }
            let Some(v) = video.get_untracked() else {
                return;
            };
            let idle = js_sys::Date::now() - LAST_INPUT.with(|l| l.get());
            if !v.paused() && idle >= f64::from(still_h) * 3_600_000.0 {
                let _ = v.pause();
                pressed();
                still_asked.set_value(true);
                room.note
                    .try_set(Some(tr!("Are you still watching? Press Space to go on.")));
            }
        };
        if let Ok(h) = set_interval_with_handle(check, std::time::Duration::from_secs(30)) {
            on_cleanup(move || h.clear());
        }
    }

    // Plays or pauses like the room, then follows its position.
    let sync = move || {
        if !joined() {
            return;
        }
        let (Some(v), Some((exp, playing))) = (video.get_untracked(), room.expected()) else {
            return;
        };
        if v.ready_state() == 0 {
            return;
        }
        // Someone changed something: speed corrections get a new chance (a check spoiled by a
        // seek or a reload in between must not leave a whole second of tolerance for good).
        if !rate_works.get_value() {
            rate_works.set_value(true);
            if (v.playback_rate() - 1.0).abs() > 0.0001 {
                v.set_playback_rate(1.0);
            }
        }
        if playing && v.paused() {
            play(&v);
        } else if !playing && !v.paused() {
            let _ = v.pause();
        }
        let _ = exp;
        own_hold.set_value(0.0);
        follow();
    };
    // Our own play, pause or seek: tell the room (its own changes, once applied, match it).
    let local_action = move || {
        if !joined() || room.busy() || off_title.get_value() {
            return;
        }
        let (Some(v), Some((exp, room_playing))) = (video.get_untracked(), room.expected()) else {
            return;
        };
        if v.ended() || v.ready_state() == 0 {
            return;
        }
        let playing = !v.paused();
        let at = (v.current_time() * 1000.0) as u64;
        if together::local_change(playing, at, room_playing, exp) {
            own_hold.set_value(together::now_ms() + 2_000.0);
            room.send(None, playing, at);
        }
    };
    // Play pressed while the room plays (after the browser refused to start by itself, say):
    // catch up with the room rather than pull everyone back to where this player stood.
    let on_play = move || {
        if !alive() {
            return;
        }
        if joined() && !off_title.get_value() && room.expected().is_some_and(|(_, p)| p) {
            sync();
        } else {
            local_action();
        }
    };

    let on_time = move |_| {
        if !alive() {
            return;
        }
        let Some(v) = video.get_untracked() else {
            return;
        };
        // A source being swapped (the original failed, a quality switch) reads 0 until the new
        // one loads: that is not where the viewer is (the switch resumes from `pos`).
        if v.ready_state() == 0 {
            return;
        }
        let t = v.current_time();
        let p = (t * 1000.0) as u64;
        pos.set(p);
        if !reached.get_value() && p + 1500 >= start_ms {
            reached.set_value(true);
        }
        // Every few seconds: a reload resumes about here.
        if (t - url_t.get_value()).abs() >= 5.0 {
            note_t(&v);
        }
        let seg = loaded.with_untracked(|l| match l {
            Some(Ok(l)) => l
                .segments
                .iter()
                .find(|s| p >= s.start_ms && p + 500 < s.end_ms)
                .cloned(),
            _ => None,
        });
        match &seg {
            // Intros and recaps go by themselves when asked (once: seeking back replays them).
            Some(s)
                if auto_skip
                    && matches!(s.kind, SegmentKind::Intro | SegmentKind::Recap)
                    && auto_skipped.get_value() != Some(s.start_ms) =>
            {
                auto_skipped.set_value(Some(s.start_ms));
                v.set_current_time(s.end_ms as f64 / 1000.0);
            }
            Some(s) if s.kind == SegmentKind::Credits => {
                if credits_from.get_untracked().is_none() {
                    credits_from.set(Some(p));
                }
            }
            _ => {
                if credits_from.get_untracked().is_some() {
                    credits_from.set(None);
                    cancelled.set(false);
                }
            }
        }
        if (t - last_report.get_value()).abs() >= 10.0 {
            last_report.set_value(t);
            report(PlaybackEvent::Progress);
        }
    };

    // Which segment we're in, if skippable.
    let current = Memo::new(move |_| {
        let p = pos.get();
        loaded.with(|l| match l {
            Some(Ok(l)) => l
                .segments
                .iter()
                .find(|s| p >= s.start_ms && p + 500 < s.end_ms)
                .cloned(),
            _ => None,
        })
    });
    let skip = move |_| {
        if let (Some(s), Some(v)) = (current.get_untracked(), video.get_untracked()) {
            v.set_current_time(s.end_ms as f64 / 1000.0);
        }
    };

    let nav2 = navigate.clone();
    let acc2 = acc.clone();
    let id2 = id.clone();
    // Opens another episode in this one's place (with the room, when in one).
    let open_episode = {
        let (nav, acc) = (navigate.clone(), acc.clone());
        move |n: Item| {
            let href = match room.code.get_untracked().filter(|_| joined()) {
                Some(code) => {
                    switching.set_value(true);
                    room.announce.set_value(true);
                    together::play_href(&acc, &n.id, 0, &code)
                }
                None => format!("/play/{}/{}?t={}", acc, n.id, n.user.position_ms),
            };
            // In place of this one: Back leaves the player instead of replaying it.
            nav(
                &href,
                leptos_router::NavigateOptions {
                    replace: true,
                    ..Default::default()
                },
            )
        }
    };
    let neighbour = move |previous: bool| {
        loaded.with_untracked(|l| {
            l.as_ref().and_then(|l| l.as_ref().ok()).and_then(|l| {
                if previous {
                    l.around.previous.clone()
                } else {
                    l.around.next.clone()
                }
            })
        })
    };
    let open_prev = open_episode.clone();
    let go_prev = move || {
        if !alive() || stopped.get_value() {
            return;
        }
        if let Some(p) = neighbour(true) {
            stop();
            open_prev(p);
        }
    };
    let go_next = move || {
        if !alive() || stopped.get_value() {
            return;
        }
        let next = neighbour(false);
        stop();
        match next {
            Some(n) => open_episode(n),
            // Watching together: stay with the others.
            None if joined() => {}
            None => leave(&nav2, &acc2, &id2),
        }
    };
    let go_next2 = go_next.clone();
    let has_next = move || loaded.with(|l| matches!(l, Some(Ok(l)) if l.around.next.is_some()));
    let has_prev = move || loaded.with(|l| matches!(l, Some(Ok(l)) if l.around.previous.is_some()));
    let is_episode =
        move || loaded.with(|l| matches!(l, Some(Ok(l)) if l.item.kind == ItemKind::Episode));
    // Seconds before the next episode starts by itself (credits shown, setting on).
    let countdown = Memo::new(move |_| {
        if !auto_next || cancelled.get() || !has_next() {
            return None;
        }
        credits_from
            .get()
            .map(|from| prefs::countdown_left(countdown_s, from, pos.get()))
    });
    let go_next3 = go_next.clone();
    Effect::new(move |_| {
        if countdown.get() == Some(0) {
            cancelled.set(true);
            CHAINED.with(|c| c.set(true));
            go_next3();
        }
    });
    let (nav4, acc4, id4) = (navigate.clone(), acc.clone(), id.clone());
    let back = move |_| leave(&nav4, &acc4, &id4);
    let (nav6, acc6, id6) = (navigate.clone(), acc.clone(), id.clone());

    // Others' changes (not the one left over from the previous title).
    let nav3 = navigate.clone();
    Effect::new(move |prev: Option<()>| {
        let incoming = room.incoming.get();
        if prev.is_none() || !joined() {
            return;
        }
        match incoming {
            // The host went back to the waiting room: so do we (the room stays).
            // (Also the host's other devices: only the seat that sent it is already leaving.)
            Some((false, s)) if !s.started => {
                switching.set_value(true);
                nav3(&together::room_href(&s.code), Default::default());
            }
            Some((false, _)) => sync(),
            // The room moved to another title: find it on our servers and play it.
            Some((true, s)) => {
                let nav = nav3.clone();
                spawn_local(async move {
                    match together::find(&s.media).await {
                        None => {
                            room.note.try_set(Some(tr!(
                                "{title} isn't on your servers",
                                title = together::media_label(&s.media)
                            )));
                            off_title.try_update_value(|o| *o = true);
                            if let Some(v) = video.try_get_untracked().flatten() {
                                let _ = v.pause();
                            }
                        }
                        Some((acc, item)) => {
                            if !alive() || !joined() {
                                return;
                            }
                            let Some(code) = room.code.try_get_untracked().flatten() else {
                                return;
                            };
                            stop();
                            let _ = switching.try_set_value(true);
                            room.announce.set_value(false);
                            let at = room.expected().map_or(0, |(p, _)| p);
                            nav(
                                &together::play_href(&acc, &item, at, &code),
                                Default::default(),
                            );
                        }
                    }
                });
            }
            None => {}
        }
    });

    // The tab closing or the page going away without the app's own Back: Stop all the same.
    let gone = window_event_listener(leptos::ev::pagehide, move |_| stop());
    on_cleanup(move || gone.remove());
    // The controls over the picture fade after a few still seconds while playing (a move, a
    // tap or a key brings them back; paused, or with a panel open, they stay).
    let idle = RwSignal::new(false);
    let wake_seq = StoredValue::new(0u32);
    let wake = move || {
        idle.set(false);
        wake_seq.update_value(|n| *n += 1);
        let mine = wake_seq.get_value();
        spawn_local(async move {
            state::sleep(4000).await;
            if wake_seq.try_get_value() == Some(mine)
                && video.get_untracked().is_some_and(|v| !v.paused())
                && !panel.get_untracked()
                && !room_panel.get_untracked()
            {
                idle.try_set(true);
            }
        });
    };
    // What the controls show, from the video's own events.
    let playing = RwSignal::new(false);
    let buffering = RwSignal::new(true);
    let duration = RwSignal::new(0f64);
    let buffered_end = RwSignal::new(0f64);
    let muted = RwSignal::new(false);
    let volume = RwSignal::new(1f64);
    // The volume chosen last time, on each new video.
    Effect::new(move |_| {
        if let Some(v) = video.get()
            && let Some((vol, mute)) = state::load::<(f64, bool)>(VOLUME)
        {
            v.set_volume(vol.clamp(0.0, 1.0));
            v.set_muted(mute);
        }
    });
    // The seek bar while it is dragged (seconds): the video goes there on release.
    let scrub = RwSignal::new(None::<f64>);
    let is_fullscreen = RwSignal::new(false);
    let fs_change = window_event_listener(
        leptos::ev::Custom::<web_sys::Event>::new("fullscreenchange"),
        move |_| {
            is_fullscreen.try_set(leptos::prelude::document().fullscreen_element().is_some());
        },
    );
    on_cleanup(move || fs_change.remove());
    let toggle_play = move || {
        if let Some(v) = video.get_untracked() {
            if v.paused() {
                play(&v);
            } else {
                let _ = v.pause();
            }
        }
    };
    // A click on the picture: play/pause with a mouse (a double click is full screen, so the
    // single one waits a moment); a tap on a touch screen shows or hides the controls.
    let last_touch = StoredValue::new(0f64);
    let click_seq = StoredValue::new(0u32);
    let on_surface = move |ev: web_sys::MouseEvent| {
        let on_control = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .and_then(|e| {
                e.closest("button, input, select, a, .ppanel, .dialog")
                    .ok()
                    .flatten()
            })
            .is_some();
        if on_control {
            return;
        }
        if js_sys::Date::now() - last_touch.get_value() < 700.0 {
            if idle.get_untracked() {
                wake();
            } else if playing.get_untracked() {
                idle.set(true);
            }
            return;
        }
        click_seq.update_value(|n| *n += 1);
        let mine = click_seq.get_value();
        set_timeout(
            move || {
                if click_seq.try_get_value() == Some(mine) {
                    toggle_play();
                    wake();
                }
            },
            std::time::Duration::from_millis(250),
        );
    };
    // A double click, in thirds as double taps: back, full screen, forward.
    let on_double = move |ev: web_sys::MouseEvent| {
        click_seq.update_value(|n| *n += 1);
        // Touch screens also send one: the taps were handled on their own.
        if js_sys::Date::now() - last_touch.get_value() < 700.0 {
            return;
        }
        let zone = video.get_untracked().map_or(1, |v| {
            let r = v.get_bounding_client_rect();
            third(f64::from(ev.client_x()) - r.left(), r.width())
        });
        match zone {
            0 => seek_by(false),
            2 => seek_by(true),
            _ => fullscreen(),
        }
    };
    let touch_end = move |ev: web_sys::TouchEvent| {
        last_touch.set_value(js_sys::Date::now());
        on_touch_end(ev);
    };
    let pip = move |_| {
        let Some(v) = video.get_untracked() else {
            return;
        };
        let doc = leptos::prelude::document();
        let open = js_sys::Reflect::get(&doc, &"pictureInPictureElement".into())
            .ok()
            .is_some_and(|e| !e.is_null() && !e.is_undefined());
        let (target, name): (JsValue, &str) = if open {
            (doc.into(), "exitPictureInPicture")
        } else {
            (v.into(), "requestPictureInPicture")
        };
        if let Ok(f) = js_sys::Reflect::get(&target, &name.into())
            && let Ok(f) = f.dyn_into::<js_sys::Function>()
        {
            let _ = f.call0(&target);
        }
    };
    let pip_ok = js_sys::Reflect::get(
        &leptos::prelude::document(),
        &"pictureInPictureEnabled".into(),
    )
    .ok()
    .and_then(|v| v.as_bool())
    .unwrap_or(false);

    // The panel's picks (the same as the apps' "Audio, subtitles & quality").
    let pick_audio = move |i: i64| {
        audio_pick.set(Some(i));
        if let Some(Ok(l)) = loaded.get_untracked() {
            remember_track(&l, crate::tracks::TrackKind::Audio, Some(i));
        }
        let Some(v) = video.get_untracked() else {
            return;
        };
        // At the same place, from the server's conversion with this track.
        convert(v, sub_pick.get_untracked(), true);
    };
    let pick_sub = move |pick: i64| {
        sub_pick.set(pick);
        let (Some(Ok(l)), Some(v)) = (loaded.get_untracked(), video.get_untracked()) else {
            return;
        };
        remember_track(
            &l,
            crate::tracks::TrackKind::Subtitle,
            Some(pick).filter(|p| *p >= 0),
        );
        // Converted and the server's part changes (burn another one, or stop burning): ask it
        // again, at the same place.
        if transcoding.get_untracked() && server_subtitle(&l, pick) != burned.get_value() {
            return convert(v, pick, true);
        }
        // Playing the file itself, and this one only the server can draw.
        if !transcoding.get_untracked()
            && pick >= 0
            && !text_subtitles(&l).iter().any(|(i, _)| *i == pick)
        {
            return convert(v, pick, true);
        }
        spawn_local(async move { show_subtitle(&l, &v, pick, sub_pick, sub_offset).await });
    };
    // The subtitle offset, from the panel: applied at once, kept for this title (and shared).
    let set_offset = move |ms: i32| {
        let Some(Ok(l)) = loaded.get_untracked() else {
            return;
        };
        let ms = crate::offsets::set(l.srv.session(), &l.item.id, ms);
        sub_offset.set(ms);
        if let Some(v) = video.get_untracked() {
            shift_cues(&v, ms);
        }
    };
    let step_offset = move |by: i32| set_offset(sub_offset.get_untracked() + by);
    let start_together = move |_| {
        let Some(Ok(l)) = loaded.get_untracked() else {
            return;
        };
        // Paused, the room over the video: invite, then start from here.
        if let Some(v) = video.get_untracked() {
            let _ = v.pause();
            dialog_at.set((v.current_time() * 1000.0) as u64);
        }
        dialog.set(true);
        spawn_local(async move {
            if let Err(e) = together::create_room(l.srv.clone(), l.item.clone()).await {
                dialog.try_set(false);
                room.note
                    .try_set(Some(tr!("Watch together unavailable: {error}", error = e)));
            } else if !dialog.try_get_untracked().unwrap_or(false) {
                // Cancelled meanwhile.
                room.leave("", true);
            }
        });
    };
    let go_next_btn = go_next.clone();
    let go_prev_btn = go_prev.clone();
    // More keys, as the desktop app: ↑/↓ the volume, N the next episode.
    let go_next_key = go_next.clone();
    let more_keys = window_event_listener(leptos::ev::keydown, move |ev| {
        let typing = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok())
            .is_some_and(|e| match e.tag_name().as_str() {
                "TEXTAREA" | "SELECT" => true,
                "INPUT" => e.get_attribute("type").as_deref() != Some("range"),
                _ => false,
            });
        if typing
            || ev.alt_key()
            || ev.ctrl_key()
            || ev.meta_key()
            || dialog.get_untracked()
            || picking.get_untracked()
            || in_sub_look(&ev)
        {
            return;
        }
        let Some(v) = video.get_untracked() else {
            return;
        };
        match ev.key().as_str() {
            k @ ("ArrowUp" | "ArrowDown") => {
                let step = if k == "ArrowUp" { 0.1 } else { -0.1 };
                v.set_muted(false);
                v.set_volume(((v.volume() + step) * 10.0).round().clamp(0.0, 10.0) / 10.0);
                wake();
            }
            "n" | "N" => go_next_key(),
            _ => return,
        }
        ev.prevent_default();
    });
    on_cleanup(move || more_keys.remove());
    // "ends at 22:41", in this device's time.
    let ends_at = move || {
        let left = duration.get() - pos.get() as f64 / 1000.0;
        (duration.get() > 0.0 && left > 0.0).then(|| {
            let d = js_sys::Date::new_0();
            d.set_time(d.get_time() + left * 1000.0);
            tr!(
                "ends at {time}",
                time = format!("{}:{:02}", d.get_hours(), d.get_minutes())
            )
        })
    };
    let check = |on: bool| on.then(|| view! { <crate::icons::Icon path=crate::icons::CHECK /> });
    // "Skip intro", "Next episode"…: gone 10 s after they appear while the controls are
    // hidden (they still show with the controls); a running countdown stays.
    let prompt_at = StoredValue::new((None::<u64>, 0f64));
    let prompt_hidden = Memo::new(move |_| {
        pos.get();
        let Some(s) = current.get() else {
            return false;
        };
        let now = js_sys::Date::now();
        let (seen, at) = prompt_at.get_value();
        let at = if seen == Some(s.start_ms) {
            at
        } else {
            prompt_at.set_value((Some(s.start_ms), now));
            now
        };
        idle.get() && countdown.get().is_none() && now - at > 10_000.0
    });
    view! {
        <div class="player" node_ref=shell class:idle=move || idle.get()
            class:sub-yellow=move || look.with(|p| p.sub_color == "yellow") class:sub-box=move || look.with(|p| p.sub_bg)
            class:sub-raised=move || look.with(|p| p.sub_raised)
            class:sub-small=move || look.with(|p| p.sub_size == "small") class:sub-large=move || look.with(|p| p.sub_size == "large")
            class:sub-huge=move || look.with(|p| p.sub_size == "huge")
            on:mousemove=move |_| wake() on:touchstart=move |_| { pressed(); wake() } on:keydown=move |_| { pressed(); wake() }
            on:pointerdown=move |_| pressed()
            on:focusin=move |_| wake()>
            <video node_ref=video autoplay playsinline
                on:click=on_surface on:dblclick=on_double on:touchend=touch_end
                on:loadedmetadata=move |ev| { if let Some(v) = video.get_untracked() { duration.set(v.duration()) } on_meta(ev) }
                on:durationchange=move |_| if let Some(v) = video.get_untracked() { duration.set(v.duration()) }
                on:timeupdate=on_time on:error=on_error
                on:progress=move |_| if let Some(v) = video.get_untracked() {
                    let b = v.buffered();
                    let t = v.current_time();
                    let end = (0..b.length())
                        .filter_map(|i| Some((b.start(i).ok()?, b.end(i).ok()?)))
                        .find(|(s, e)| *s <= t + 0.5 && t <= *e)
                        .map_or(t, |(_, e)| e);
                    buffered_end.set(end);
                }
                on:waiting=move |_| buffering.set(true)
                on:canplay=move |_| buffering.set(false)
                on:volumechange=move |_| if let Some(v) = video.get_untracked() {
                    muted.set(v.muted());
                    volume.set(v.volume());
                    // The next title (and the next visit) starts at this volume.
                    state::save(VOLUME, &(v.volume(), v.muted()));
                }
                on:playing=move |_| {
                    buffering.set(false);
                    // Start once; later "playing" (after a pause or buffering) is a resume.
                    if !alive() { return }
                    let first = !start_sent.get_value();
                    start_sent.set_value(true);
                    report(if first { PlaybackEvent::Start } else { PlaybackEvent::Progress });
                }
                on:play=move |_| {
                    playing.set(true);
                    if still_asked.try_update_value(std::mem::take).unwrap_or(false) {
                        room.note.set(None);
                    }
                    on_play();
                    wake()
                }
                on:seeked=move |_| if alive() {
                    let ours = room_seek.get_value().zip(video.get_untracked())
                        .is_some_and(|(t, v)| (v.current_time() - t).abs() < 1.0);
                    room_seek.set_value(None);
                    if !ours { local_action() }
                    // The viewer's (or the start's) move: from here on the time is real.
                    if let Some(v) = video.get_untracked() && v.ready_state() > 0 {
                        reached.set_value(true);
                        note_t(&v);
                    }
                    // Closing the tab right after a seek keeps the new position.
                    if start_sent.get_value() && !stopped.get_value() { report(PlaybackEvent::Progress) }
                }
                on:pause=move |_| {
                    playing.set(false);
                    idle.set(false);
                    if alive() && !stopped.get_value() {
                        report(PlaybackEvent::Pause);
                        local_action();
                        if let Some(v) = video.get_untracked() { note_t(&v) }
                    }
                }
                on:ended=move |_| {
                    // The next episode only with the setting on and the countdown not cancelled.
                    if auto_next && !cancelled.get_untracked() {
                        go_next()
                    } else if alive() && !joined() {
                        stop();
                        leave(&nav6, &acc6, &id6);
                    }
                } />
            // Re-created on each press (the arrow turns again); fading only changes a class.
            {move || bubble_shape.get().map(|(forward, seconds, _)| view! {
                <div class="seek-bubble" class:forward=forward aria-hidden="true"
                    class:fading=move || bubble.with(|b| b.is_some_and(|b| b.fading))>
                    <svg viewBox="0 -960 960 960"><path d=crate::icons::REPLAY /></svg>
                    <span>{if forward { format!("+{seconds}") } else { format!("−{seconds}") }}</span>
                </div>
            })}
            <div class="pctl" on:click=on_surface on:dblclick=on_double on:touchend=touch_end>
                // Top: what is playing; picture in picture, full screen and close.
                <div class="pctl-top">
                    {move || match loaded.get() {
                        Some(Ok(l)) => {
                            let i = &l.item;
                            // An episode: where it is and its title; a movie: its year.
                            let sub = if i.kind == ItemKind::Episode {
                                Some(tr!("S{season} E{episode} · {title}",
                                    season = i.season_number.unwrap_or(0), episode = i.episode_number.unwrap_or(0), title = i.title))
                            } else {
                                i.year.map(|y| y.to_string())
                            };
                            let title = i.series_title.clone().filter(|_| i.kind == ItemKind::Episode).unwrap_or(i.title.clone());
                            view! { <div class="ptitles"><div class="ptitle">{title}</div><div class="psub">{sub}</div></div> }.into_any()
                        }
                        Some(Err(_)) => view! { <div class="ptitles" /> }.into_any(),
                        None => view! { <div class="ptitles psub">{tr!("Loading…")}</div> }.into_any(),
                    }}
                    {pip_ok.then(|| view! {
                        <button class="pbtn" on:click=pip aria-label=tr!("Picture in picture") title=tr!("Picture in picture")><crate::icons::Icon path=crate::icons::PIP /></button>
                    })}
                    <button class="pbtn" on:click=move |_| fullscreen()
                        aria-label=move || if is_fullscreen.get() { tr!("Leave full screen") } else { tr!("Full screen") }
                        title=tr!("Full screen (F)")><crate::icons::Icon path=crate::icons::FULLSCREEN /></button>
                    <button class="pbtn" on:click=back.clone() aria-label=tr!("Close") title=tr!("Close")><crate::icons::Icon path=crate::icons::CLOSE /></button>
                </div>
                // Center: play/pause (the loading ring around it); for an episode, the one
                // before and the one after on its sides (dimmed when there is none).
                <div class="pctl-center">
                    {move || is_episode().then(|| {
                        let go = go_prev_btn.clone();
                        view! {
                            <button class="pround" on:click=move |_| go() prop:disabled=move || !has_prev()
                                aria-label=tr!("Previous episode") title=tr!("Previous episode")>
                                <span class="flip"><crate::icons::Icon path=crate::icons::SKIP_NEXT /></span>
                            </button>
                        }
                    })}
                    <button class="pround big" class:loading=move || buffering.get() && failure.with(Option::is_none) && !loaded.with(|l| matches!(l, Some(Err(_))))
                        on:click=move |_| { toggle_play(); wake() }
                        aria-label=move || if playing.get() { tr!("Pause") } else { tr!("Play") }>
                        {move || if playing.get() {
                            view! { <crate::icons::Icon path=crate::icons::PAUSE /> }.into_any()
                        } else {
                            view! { <crate::icons::Icon path=crate::icons::PLAY /> }.into_any()
                        }}
                    </button>
                    {move || is_episode().then(|| {
                        let go = go_next_btn.clone();
                        view! {
                            <button class="pround" on:click=move |_| go() prop:disabled=move || !has_next()
                                aria-label=tr!("Next episode") title=tr!("Next episode")>
                                <crate::icons::Icon path=crate::icons::SKIP_NEXT />
                            </button>
                        }
                    })}
                </div>
                // Bottom: the seek bar; the times, then watch together, the tracks and the volume (icons).
                <div class="pctl-bottom">
                    <input type="range" class="pseek" min="0" step="0.1" aria-label=tr!("Position")
                        prop:max=move || duration.get().max(0.0).to_string()
                        prop:value=move || scrub.get().unwrap_or(pos.get() as f64 / 1000.0).to_string()
                        style=move || {
                            let d = duration.get();
                            let pct = |x: f64| if d > 0.0 { (x / d * 100.0).clamp(0.0, 100.0) } else { 0.0 };
                            format!("--p:{:.2}%;--b:{:.2}%", pct(scrub.get().unwrap_or(pos.get() as f64 / 1000.0)), pct(buffered_end.get()))
                        }
                        on:input=move |ev| { scrub.set(event_target_value(&ev).parse().ok()); wake() }
                        on:change=move |ev| {
                            if let (Some(v), Ok(t)) = (video.get_untracked(), event_target_value(&ev).parse::<f64>()) {
                                v.set_current_time(t);
                                pos.set((t * 1000.0) as u64);
                            }
                            scrub.set(None);
                        } />
                    <div class="pctl-row">
                        <span class="ptime">
                            {move || format!("{}  /  {}", fmt_time(scrub.get().map_or(pos.get(), |s| (s * 1000.0) as u64)),
                                fmt_time(if duration.get().is_finite() { (duration.get().max(0.0) * 1000.0) as u64 } else { 0 }))}
                            {move || ends_at().map(|e| view! { <span class="pends">"  ·  "{e}</span> })}
                        </span>
                        <span class="pspacer" />
                        {move || match room.state.get().filter(|_| { room.code.track(); joined() }) {
                            Some(s) => {
                                let n = together::group_members(&s).len();
                                // Only an icon and how many: the words in its tooltip.
                                let label = if n <= 1 { tr!("Only you so far") } else { trn!("{count} watching", "{count} watching", n, count = n) };
                                view! {
                                    <button class="pbtn together" on:click=move |_| room_panel.update(|o| *o = !*o) aria-expanded=move || room_panel.get().to_string()
                                        aria-label=label.clone() title=label>
                                        <crate::icons::Icon path=crate::icons::GROUP />
                                        {(n > 1).then(|| view! { <span class="pbadge" aria-hidden="true">{n}</span> })}
                                    </button>
                                }.into_any()
                            }
                            None => {
                                let can = state::ctx().keep.get().is_some() && loaded.with(|l| matches!(l, Some(Ok(l))
                                    if matches!(l.item.kind, ItemKind::Movie | ItemKind::Episode)));
                                (can && room.code.get().is_none()).then(|| view! {
                                    <button class="pbtn" on:click=start_together aria-label=tr!("Watch together") title=tr!("Watch together")>
                                        <crate::icons::Icon path=crate::icons::GROUP />
                                    </button>
                                }).into_any()
                            }
                        }}
                        <button class="pbtn" on:click=move |_| { panel.update(|o| *o = !*o); wake() } aria-expanded=move || panel.get().to_string()
                            aria-label=tr!("Audio, subtitles & quality") title=tr!("Audio, subtitles & quality")>
                            <crate::icons::Icon path=crate::icons::SUBTITLES />
                        </button>
                        <span class="pvol">
                            <button class="pbtn small" on:click=move |_| if let Some(v) = video.get_untracked() { v.set_muted(!v.muted()) }
                                aria-label=move || if muted.get() { tr!("Sound on") } else { tr!("Mute") }
                                title=move || if muted.get() { tr!("Sound on") } else { tr!("Mute") } class:off=move || muted.get()>
                                <crate::icons::Icon path=crate::icons::VOLUME />
                            </button>
                            <input type="range" min="0" max="1" step="0.05" aria-label=tr!("Volume")
                                prop:value=move || if muted.get() { "0".to_string() } else { volume.get().to_string() }
                                on:input=move |ev| if let (Some(v), Ok(x)) = (video.get_untracked(), event_target_value(&ev).parse::<f64>()) {
                                    v.set_volume(x);
                                    v.set_muted(x == 0.0);
                                } />
                        </span>
                    </div>
                </div>
            </div>
            // Audio, subtitles & quality: a panel on the right, like the apps'.
            {move || panel.get().then(|| {
                // The offset only for subtitles the page draws (not those burned in the picture).
                let drawn = loaded.with(|l| match l {
                    Some(Ok(l)) => {
                        let now = sub_pick.get_untracked();
                        now >= 0 && text_subtitles(l).iter().any(|(i, _)| *i == now)
                    }
                    _ => false,
                });
                let minus = NodeRef::<leptos::html::Button>::new();
                let (audio, default, subs) = loaded.with(|l| match l {
                    Some(Ok(l)) => {
                        let src = l.info.sources.first();
                        let audio: Vec<(i64, String)> = src.map(|src| src.streams.iter().filter(|s| s.kind == StreamKind::Audio)
                            .map(|s| (s.index, s.display_title.clone().or(s.title.clone()).or(s.language.clone())
                                .unwrap_or_else(|| tr!("Track {number}", number = s.index))))
                            .collect()).unwrap_or_default();
                        (audio, src.and_then(|s| s.default_audio_index), menu_subtitles(l, true))
                    }
                    _ => (Vec::new(), None, Vec::new()),
                });
                let src = original.get_untracked().and_then(|i| i.sources.into_iter().next());
                let converted = transcoding.get_untracked();
                let chosen = quality.get_untracked();
                let quality_now = src.as_ref().map(|s| media_api::quality::quality_label(s, converted, chosen.filter(|_| converted)));
                let choices = src.as_ref().map(media_api::quality::quality_choices).unwrap_or_default();
                let audio_now = audio_pick.get_untracked().or(default);
                view! {
                    <div class="ppanel-back" on:click=move |_| panel.set(false) />
                    <aside class="ppanel" role="dialog" aria-label=tr!("Audio, subtitles & quality")>
                        <div class="ppanel-head">
                            <strong>{tr!("Audio, subtitles & quality")}</strong>
                            <button class="pbtn small" on:click=move |_| panel.set(false) aria-label=tr!("Close")><crate::icons::Icon path=crate::icons::CLOSE /></button>
                        </div>
                        {(audio.len() > 1).then(|| view! {
                            <h3>{tr!("Audio")}</h3>
                            {audio.into_iter().map(|(i, label)| view! {
                                <button class="prow" class:on=audio_now == Some(i) on:click=move |_| { pick_audio(i); panel.set(false) }>
                                    <span>{label}</span>{check(audio_now == Some(i))}
                                </button>
                            }).collect_view()}
                        })}
                        <h3>{tr!("Subtitles")}</h3>
                        {
                            let now = sub_pick.get_untracked();
                            view! {
                                <button class="prow" class:on=now < 0 on:click=move |_| { pick_sub(-1); panel.set(false) }>
                                    <span>{tr!("Off")}</span>{check(now < 0)}
                                </button>
                                {subs.into_iter().map(|(i, label)| view! {
                                    <button class="prow" class:on=now == i on:click=move |_| { pick_sub(i); panel.set(false) }>
                                        <span>{label}</span>{check(now == i)}
                                    </button>
                                }).collect_view()}
                            }
                        }
                        // Subtitles out of step with the voices: − earlier, + later (← and → too).
                        {drawn.then(|| view! {
                            <div class="sub-look">
                                <div class="prow plook" role="group" aria-label=tr!("Subtitle offset")
                                    on:keydown=move |ev| {
                                        let by = match ev.key().as_str() {
                                            "ArrowLeft" => -crate::offsets::STEP_MS,
                                            "ArrowRight" => crate::offsets::STEP_MS,
                                            _ => return,
                                        };
                                        ev.prevent_default();
                                        step_offset(by);
                                    }>
                                    <span>{tr!("Subtitle offset")}</span>
                                    <span class="pstep">
                                        <button node_ref=minus aria-label=tr!("Subtitles earlier") title=tr!("Subtitles earlier")
                                            disabled=move || sub_offset.get() <= -crate::offsets::MAX_MS
                                            on:click=move |_| step_offset(-crate::offsets::STEP_MS)>"\u{2212}"</button>
                                        <output aria-live="polite">{move || crate::offsets::label(sub_offset.get())}</output>
                                        <button aria-label=tr!("Subtitles later") title=tr!("Subtitles later")
                                            disabled=move || sub_offset.get() >= crate::offsets::MAX_MS
                                            on:click=move |_| step_offset(crate::offsets::STEP_MS)>"+"</button>
                                    </span>
                                    {move || (sub_offset.get() != 0).then(|| view! {
                                        <button class="preset" on:click=move |_| {
                                            set_offset(0);
                                            // This button goes: the focus stays in the row.
                                            if let Some(b) = minus.get_untracked() { let _ = b.focus(); }
                                        }>{tr!("Reset")}</button>
                                    })}
                                </div>
                            </div>
                        })}
                        // The subtitle look, as in Settings: one row each.
                        <h3>{tr!("Subtitle look")}</h3>
                        <div class="sub-look">
                            <div class="prow plook" role="group" aria-label=tr!("Size")>
                                <span>{tr!("Size")}</span>
                                <span class="pseg">
                                    {[("small", tr!("Small")), ("normal", tr!("Normal")), ("large", tr!("Large")), ("huge", tr!("Huge"))]
                                        .into_iter().map(|(v, label)| view! {
                                            <button class:on=move || look.with(|p| p.sub_size == v)
                                                aria-pressed=move || look.with(|p| p.sub_size == v).to_string()
                                                on:click=move |_| set_look(&|p| p.sub_size = v.into())>{label}</button>
                                        }).collect_view()}
                                </span>
                            </div>
                            <div class="prow plook" role="group" aria-label=tr!("Colour")>
                                <span>{tr!("Colour")}</span>
                                <span class="pswatches">
                                    {[("white", tr!("White")), ("yellow", tr!("Yellow"))].into_iter().map(|(v, label)| view! {
                                        <button class=format!("pswatch {v}") class:on=move || look.with(|p| p.sub_color == v)
                                            aria-pressed=move || look.with(|p| p.sub_color == v).to_string()
                                            aria-label=label.clone() title=label
                                            on:click=move |_| set_look(&|p| p.sub_color = v.into())>"A"</button>
                                    }).collect_view()}
                                </span>
                            </div>
                            <button class="prow" role="switch" aria-checked=move || look.with(|p| p.sub_bg).to_string()
                                on:click=move |_| set_look(&|p| p.sub_bg = !p.sub_bg)>
                                <span>{tr!("Background box")}</span><span class="pswitch" class:on=move || look.with(|p| p.sub_bg) />
                            </button>
                            <button class="prow" role="switch" aria-checked=move || look.with(|p| p.sub_raised).to_string()
                                on:click=move |_| set_look(&|p| p.sub_raised = !p.sub_raised)>
                                <span>{tr!("Raise subtitles")}</span><span class="pswitch" class:on=move || look.with(|p| p.sub_raised) />
                            </button>
                        </div>
                        {(!choices.is_empty()).then(|| view! {
                            <h3>{tr!("Quality")}</h3>
                            {quality_now.map(|q| view! { <p class="muted small">{tr!("Playing now: {quality}", quality = q)}</p> })}
                            {choices.into_iter().map(|c| {
                                let q = c.quality;
                                view! {
                                    <button class="prow" class:on=q == chosen on:click=move |_| { pick_quality(q); panel.set(false) }>
                                        <span>{c.label}</span>{check(q == chosen)}
                                    </button>
                                }
                            }).collect_view()}
                        })}
                    </aside>
                }
            })}
            // Watch together: who is here, and leaving.
            {move || (room_panel.get() && joined()).then(|| {
                let s = room.state.get();
                view! {
                    <div class="ppanel-back" on:click=move |_| room_panel.set(false) />
                    <aside class="ppanel" role="dialog" aria-label=tr!("Watch together")>
                        <div class="ppanel-head">
                            <strong>{tr!("Watch together")}</strong>
                            <button class="pbtn small" on:click=move |_| room_panel.set(false) aria-label=tr!("Close")><crate::icons::Icon path=crate::icons::CLOSE /></button>
                        </div>
                        {s.map(|s| together::group_members(&s).into_iter().map(|p| view! {
                            <div class="person-row">
                                <Avatar user_key=p.member.user_key.clone() name=p.member.name.clone() avatar=p.member.avatar.clone() size=32 />
                                <span class="pname">{p.member.name.clone()}</span>
                            </div>
                        }).collect_view())}
                        <button class="prow" on:click=move |_| if room.confirm_leave() { room_panel.set(false); room.leave(&tr!("You left watch together"), true) }>
                            <span>{tr!("Leave")}</span>
                        </button>
                    </aside>
                }
            })}
            {move || {
                let e = failure.get().or_else(|| loaded.with(|l| l.as_ref().and_then(|l| l.as_ref().err().cloned())));
                e.map(|e| view! {
                    <div class="player-msg" role="alert">
                        <p>{e}</p>
                        <button class="primary" on:click=back.clone()>{tr!("Back")}</button>
                    </div>
                })
            }}
            {move || room.waiting.get().filter(|_| joined()).or_else(|| room.note.get()).map(|n| view! { <div class="toast" role="status">{n}</div> })}
            {move || dialog.get().then(|| {
                // One start at a time (a double click started the room twice).
                let starting = RwSignal::new(false);
                let start = move |_| {
                    if starting.get_untracked() { return; }
                    let Some((code, me)) = room.ids() else { return };
                    let Some(k) = state::ctx().keep_client() else { return };
                    let from = video.get_untracked().map_or(dialog_at.get_untracked(), |v| (v.current_time() * 1000.0) as u64);
                    starting.set(true);
                    spawn_local(async move {
                        match k.together_start(&code, &me, from).await {
                            Ok(s) => {
                                if !alive() {
                                    return;
                                }
                                room.handled_round.set_value(s.round);
                                room_code.set_value(Some(code));
                                dialog.set(false);
                                room.on_state(s);
                                follow();
                            }
                            Err(e) => {
                                room.note.try_set(Some(together::plain_together(&e)));
                                starting.try_set(false);
                            }
                        }
                    });
                };
                let cancel = move |_| {
                    dialog.set(false);
                    picking.set(false);
                    room.leave("", true);
                    if let Some(v) = video.get_untracked() {
                        play(&v);
                    }
                };
                view! {
                    <div class="dialog-back">
                        <div class="dialog room-dialog" role="dialog" aria-modal="true" aria-labelledby="room-dialog-title">
                            <p class="muted small">{tr!("WATCH TOGETHER")}</p>
                            <h2 id="room-dialog-title">{move || room.state.with(|s| s.as_ref().map(|s| together::media_label(&s.media))).unwrap_or_else(|| tr!("Opening a room…"))}</h2>
                            <p class="muted">{move || tr!(
                                "Paused for now. Invite people, then start: everyone starts at {time} at the same moment, once all of them have loaded it.",
                                time = fmt_time(dialog_at.get())
                            )}</p>
                            {move || room.state.get().map(|s| {
                                let people = together::group_members(&s);
                                view! {
                                    {people.into_iter().map(|p| view! {
                                        <div class="person-row">
                                            <Avatar user_key=p.member.user_key.clone() name=p.member.name.clone() avatar=p.member.avatar.clone() size=32 />
                                            <span class="pname">{p.member.name.clone()}</span>
                                            <span class="muted small">{tr!("In the room")}</span>
                                        </div>
                                    }).collect_view()}
                                    {s.invited.iter().map(|i| view! {
                                        <div class="person-row">
                                            <Avatar user_key=i.user_key.clone() name=i.name.clone() avatar=i.avatar.clone() size=32 />
                                            <span class="pname">{i.name.clone()}</span>
                                            <span class="muted small">{tr!("Invited")}</span>
                                        </div>
                                    }).collect_view()}
                                }
                            })}
                            <div class="actions">
                                <button disabled=move || room.state.with(|s| s.is_none()) on:click=move |_| picking.set(true)>{tr!("Invite people")}</button>
                                <button class="primary" disabled=move || starting.get() || room.state.with(|s| s.is_none()) on:click=start>
                                    {move || tr!("Start at {time}", time = fmt_time(dialog_at.get()))}
                                </button>
                                <button class="subtle room-cancel" on:click=cancel>{tr!("Cancel")}</button>
                            </div>
                        </div>
                    </div>
                    {move || picking.get().then(|| view! { <together::PeoplePicker room=room on_close=move || picking.set(false) /> })}
                }
            })}
            <Show when=move || state::ctx().keep.get().is_some()>
                <together::InviteBanner compact=true />
            </Show>
            {move || current.get().filter(|_| !prompt_hidden.get()).map(|s| {
                let has_next = loaded.with(|l| matches!(l, Some(Ok(l)) if l.around.next.is_some()));
                let go_next = go_next2.clone();
                match s.kind {
                    SegmentKind::Credits if has_next => view! {
                        <div class="skip-row">
                            {move || countdown.get().map(|_| view! {
                                <button class="small" on:click=move |_| cancelled.set(true)>{tr!("Keep watching")}</button>
                            })}
                            <button class="skip" on:click={
                                let go_next = go_next.clone();
                                move |_| go_next()
                            }>
                                {move || match countdown.get() {
                                    Some(n) => tr!("Next episode in {seconds} s", seconds = n),
                                    None => tr!("Next episode"),
                                }}
                            </button>
                        </div>
                    }.into_any(),
                    k => {
                        let label = match k {
                            SegmentKind::Intro => tr!("Skip intro"),
                            SegmentKind::Credits => tr!("Skip credits"),
                            SegmentKind::Recap => tr!("Skip recap"),
                            SegmentKind::Preview => tr!("Skip preview"),
                            SegmentKind::Commercial => tr!("Skip ad"),

                        };
                        view! { <button class="skip" on:click=skip>{label}</button> }.into_any()
                    }
                }
            })}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use media_api::{HttpRequest, MediaStream};

    fn stream(kind: StreamKind, index: i64, codec: &str, bits: Option<u32>) -> MediaStream {
        MediaStream {
            index,
            kind,
            codec: codec.into(),
            profile: None,
            language: None,
            title: None,
            display_title: None,
            channels: None,
            channel_layout: None,
            bit_depth: bits,
            width: Some(1920),
            height: Some(1080),
            hdr: None,
            dv_profile: None,
            frame_rate: None,
            is_default: false,
            is_forced: false,
            is_external: false,
            external: None,
        }
    }

    fn source(container: &str, streams: Vec<MediaStream>, audio: Option<i64>) -> MediaSource {
        let req = HttpRequest {
            url: String::new(),
            headers: vec![],
        };
        MediaSource {
            id: "1".into(),
            container: Some(container.into()),
            size: None,
            bitrate: None,
            duration_ms: None,
            file_name: None,
            streams,
            direct: req.clone(),
            transcode: Some(req),
            supports_direct_play: true,
            default_audio_index: audio,
            default_subtitle_index: None,
        }
    }

    fn chrome() -> DeviceProfile {
        DeviceProfile {
            max_bitrate: None,
            containers: ["mp4", "m4v", "mov", "webm", "mkv"]
                .map(String::from)
                .into(),
            video_codecs: ["h264", "vp9", "av1"].map(String::from).into(),
            video_10bit_codecs: vec!["av1".into()],
            audio_codecs: ["aac", "mp3", "opus", "flac"].map(String::from).into(),
            subtitle_codecs: vec![],
            max_width: None,
            max_height: None,
            hdr: vec![],
        }
    }

    #[test]
    fn direct_play_only_what_the_browser_decodes() {
        let p = chrome();
        let v = |c, b| stream(StreamKind::Video, 0, c, b);
        let a = |i, c| stream(StreamKind::Audio, i, c, None);
        // H.264 + AAC in Matroska: plays.
        assert!(can_direct(
            &source("mkv", vec![v("h264", Some(8)), a(1, "aac")], Some(1)),
            &p
        ));
        // Jellyfin's container list, and "avc" naming.
        assert!(can_direct(
            &source("mov,mp4,m4a", vec![v("avc", None), a(1, "aac")], None),
            &p
        ));
        // DTS default audio (would play silently): converted, even with an AAC track after it.
        assert!(!can_direct(
            &source(
                "mkv",
                vec![v("h264", None), a(1, "dca"), a(2, "aac")],
                Some(1)
            ),
            &p
        ));
        // HEVC here, 10-bit H.264, AVI: converted.
        assert!(!can_direct(
            &source("mkv", vec![v("hevc", None), a(1, "aac")], None),
            &p
        ));
        assert!(!can_direct(
            &source("mkv", vec![v("h264", Some(10)), a(1, "aac")], None),
            &p
        ));
        assert!(can_direct(
            &source("mkv", vec![v("av1", Some(10)), a(1, "opus")], None),
            &p
        ));
        assert!(!can_direct(
            &source("avi", vec![v("h264", None), a(1, "mp3")], None),
            &p
        ));
        let mut small = p.clone();
        small.max_width = Some(1280);
        assert!(!can_direct(
            &source("mp4", vec![v("h264", None)], None),
            &small
        ));
    }
}

#[cfg(test)]
mod seek_tests {
    use super::*;

    #[test]
    fn seek_presses_add_up_on_one_side_only() {
        let a = SeekBubble::next(None, true, 30, 0.0);
        let b = SeekBubble::next(Some(&a), true, 30, 500.0);
        assert_eq!((b.seconds, b.n), (60, 2));
        // The other side, or too late: starts again.
        assert_eq!(SeekBubble::next(Some(&b), false, 10, 600.0).seconds, 10);
        assert_eq!(SeekBubble::next(Some(&b), true, 30, 2_000.0).seconds, 30);
    }

    #[test]
    fn the_address_keeps_its_other_parameters() {
        assert_eq!(with_t("", 5), "?t=5");
        assert_eq!(with_t("?t=0", 61_000), "?t=61000");
        assert_eq!(with_t("?t=10&room=AB12", 7), "?t=7&room=AB12");
        assert_eq!(with_t("?room=AB12", 7), "?room=AB12&t=7");
        // Not another parameter that starts with a t.
        assert_eq!(with_t("?tab=1&t=3", 9), "?tab=1&t=9");
    }
}

/// Which third of the picture `x` is on: 0 left, 1 middle, 2 right.
fn third(x: f64, width: f64) -> u8 {
    if x < width / 3.0 {
        0
    } else if x > width * 2.0 / 3.0 {
        2
    } else {
        1
    }
}
