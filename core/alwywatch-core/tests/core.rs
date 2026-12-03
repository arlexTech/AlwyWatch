// SPDX-License-Identifier: AGPL-3.0-or-later
//! End-to-end tests of the facade against a mocked Jellyfin server.

use std::sync::Arc;

use alwywatch_core::*;
use serde_json::json;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

struct Env {
    rt: tokio::runtime::Runtime,
    server: MockServer,
    _dir: tempfile::TempDir,
    app: Option<Arc<AlwyWatch>>,
}

impl Env {
    fn new() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let server = rt.block_on(MockServer::start());
        let dir = tempfile::tempdir().unwrap();
        let app = AlwyWatch::new(CoreConfig {
            data_dir: dir.path().join("data").to_string_lossy().into(),
            cache_dir: dir.path().join("cache").to_string_lossy().into(),
            client: ClientInfo {
                product: "AlwyWatch".into(),
                version: "0.1.0".into(),
                device_name: "Test".into(),
                device_id: "dev".into(),
                platform: "Linux".into(),
            },
            image_cache_mb: 16,
            downloads_dir: dir.path().join("dl").to_string_lossy().into(),
            profile: None,
            downloads_db: None,
        })
        .unwrap();
        Self {
            rt,
            server,
            _dir: dir,
            app: Some(app),
        }
    }

    fn app(&self) -> Arc<AlwyWatch> {
        self.app.clone().unwrap()
    }

    fn block<F: std::future::Future>(&self, f: F) -> F::Output {
        self.rt.block_on(f)
    }

    fn mount(&self, m: Mock) {
        self.block(m.mount(&self.server));
    }

    fn sign_in(&self) -> SignedIn {
        self.mount(
            Mock::given(method("POST"))
                .and(path("/Users/AuthenticateByName"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "User": {"Id": "u1", "Name": "alice"}, "AccessToken": "tok", "ServerId": "srv"
                }))),
        );
        self.mount(Mock::given(path("/System/Info/Public")).respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"Id": "srv", "ServerName": "JF"})),
        ));
        self.block(
            self.app()
                .jellyfin_sign_in(self.server.uri(), "alice".into(), "pw".into()),
        )
        .unwrap()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        // The core owns a runtime: drop it outside any async context.
        drop(self.app.take());
    }
}

fn home_mocks(env: &Env, expect: u64) {
    env.mount(
        Mock::given(path("/UserViews"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": [
                {"Id": "m", "Name": "Films", "CollectionType": "movies"},
                {"Id": "x", "Name": "Photos", "CollectionType": "homevideos"}
            ]})))
            .expect(expect),
    );
    env.mount(Mock::given(path("/UserItems/Resume")).respond_with(
        ResponseTemplate::new(200).set_body_json(json!({"Items": [
            {"Id": "r1", "Name": "Half", "Type": "Movie"}
        ]})),
    ));
    env.mount(Mock::given(path("/Shows/NextUp")).respond_with(ResponseTemplate::new(500)));
    env.mount(Mock::given(path("/Items/Latest")).respond_with(
        ResponseTemplate::new(200).set_body_json(json!([
            {"Id": "l1", "Name": "New", "Type": "Movie", "ImageTags": {"Primary": "t"}}
        ])),
    ));
}

#[test]
fn sign_in_persists_account_without_token() {
    let env = Env::new();
    let s = env.sign_in();
    assert_eq!(s.token, "tok");
    assert_eq!(s.account.id, "jellyfin:srv:u1");
    let accounts = env.app().accounts().unwrap();
    assert_eq!(accounts, vec![s.account.clone()]);
    let db = std::fs::read(env._dir.path().join("data/alwywatch.sqlite")).unwrap();
    assert!(
        !db.windows(3).any(|w| w == b"tok"),
        "token must never be written to the database"
    );
}

#[test]
fn home_is_cache_first_with_ttl_and_partial_failures() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    home_mocks(&env, 2);

    assert!(app.cached_home(s.account.id.clone()).unwrap().is_none());
    let home = env
        .block(app.refresh_home(s.account.id.clone(), false))
        .unwrap();
    assert_eq!(home.resume.len(), 1);
    assert!(home.next_up.is_empty(), "failing rail degrades to empty");
    assert_eq!(home.latest.len(), 1, "only movie/show libraries get rails");
    assert_eq!(home.latest[0].items[0].id, "l1");

    let cached = app.cached_home(s.account.id.clone()).unwrap().unwrap();
    assert_eq!(cached.resume, home.resume);

    // Fresh: no network. Forced: network (the mock expects exactly 2 /UserViews calls).
    env.block(app.refresh_home(s.account.id.clone(), false))
        .unwrap();
    env.block(app.refresh_home(s.account.id.clone(), true))
        .unwrap();
    env.block(env.server.verify());
}

#[test]
fn shows_rail_is_one_card_per_show_saying_what_is_new() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    env.mount(Mock::given(path("/UserViews")).respond_with(
        ResponseTemplate::new(200).set_body_json(json!({"Items": [
            {"Id": "m", "Name": "Films", "CollectionType": "movies"},
            {"Id": "tv", "Name": "Shows", "CollectionType": "tvshows"}
        ]})),
    ));
    env.mount(
        Mock::given(path("/UserItems/Resume"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": []}))),
    );
    env.mount(
        Mock::given(path("/Shows/NextUp"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": []}))),
    );
    // Movies: 20 entries as before; shows: more, episode by episode.
    env.mount(
        Mock::given(path("/Items/Latest"))
            .and(query_param("parentId", "m"))
            .and(query_param("limit", "20"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"Id": "l1", "Name": "New", "Type": "Movie"}
            ]))),
    );
    let ep = |id: &str, show: &str, name: &str, s: u32, e: u32| {
        json!({"Id": id, "Name": name, "Type": "Episode", "SeriesId": show,
               "SeriesName": show.to_uppercase(), "SeasonId": format!("{show}-s{s}"),
               "ParentIndexNumber": s, "IndexNumber": e, "SeriesPrimaryImageTag": "p"})
    };
    env.mount(
        Mock::given(path("/Items/Latest"))
            .and(query_param("parentId", "tv"))
            .and(query_param("limit", "100"))
            .and(query_param("groupItems", "false"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                ep("e6", "dreamland", "Edenia", 1, 6),
                ep("s5", "silo", "c", 2, 5),
                ep("s3", "silo", "a", 2, 3),
                ep("s4", "silo", "b", 2, 4),
            ]))),
    );
    let home = env
        .block(app.refresh_home(s.account.id.clone(), true))
        .unwrap();
    assert_eq!(home.latest.len(), 2);
    assert_eq!(home.latest[0].items[0].id, "l1");
    assert!(home.latest[0].notes.is_empty(), "movies are unchanged");
    let shows = &home.latest[1];
    let ids: Vec<&str> = shows.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["dreamland", "silo"]);
    assert!(shows.items.iter().all(|i| i.kind == ItemKind::Series));
    let notes: Vec<(&str, &str, &str)> = shows
        .notes
        .iter()
        .map(|n| (n.item_id.as_str(), n.label.as_str(), n.open_id.as_str()))
        .collect();
    assert_eq!(
        notes,
        [
            ("dreamland", "S1 · E6 · Edenia", "e6"),
            ("silo", "S2 · E3–E5", "silo"),
        ]
    );
    assert_eq!(shows.notes[1].open_season_id.as_deref(), Some("silo-s2"));
    // The cached copy keeps the notes.
    let cached = app.cached_home(s.account.id.clone()).unwrap().unwrap();
    assert_eq!(cached.latest[1].notes, shows.notes);
}

#[test]
fn not_signed_in_after_restart_until_activated() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    app.remove_account(s.account.id.clone()).unwrap();
    assert!(app.accounts().unwrap().is_empty());
    let err = env
        .block(app.refresh_home(s.account.id.clone(), true))
        .unwrap_err();
    assert!(matches!(err, CoreError::NotSignedIn { .. }));
}

#[test]
fn progress_is_queued_offline_and_flushed_later() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    let report = |ev| ProgressReport {
        item_id: "i1".into(),
        media_source_id: None,
        play_session_id: None,
        position_ms: 1000,
        duration_ms: None,
        event: ev,
        audio_index: None,
        subtitle_index: None,
        play_method: PlayMethod::Direct,
    };
    {
        let _down = env.block(
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(503))
                .mount_as_scoped(&env.server),
        );
        for _ in 0..3 {
            env.block(app.report_progress(s.account.id.clone(), report(PlaybackEvent::Progress)))
                .unwrap();
        }
        env.block(app.report_progress(s.account.id.clone(), report(PlaybackEvent::Stop)))
            .unwrap();
        assert_eq!(
            env.block(app.flush_pending_progress()).unwrap(),
            0,
            "still down"
        );
    }
    env.mount(
        Mock::given(method("POST"))
            .and(path("/Sessions/Playing/Stopped"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1),
    );
    assert_eq!(
        env.block(app.flush_pending_progress()).unwrap(),
        1,
        "position snapshots are replaced by the stop"
    );
    assert_eq!(env.block(app.flush_pending_progress()).unwrap(), 0);
}

#[test]
fn the_next_playback_online_sends_what_was_watched_offline_first() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    let report = |item: &str, ev| ProgressReport {
        item_id: item.into(),
        media_source_id: None,
        play_session_id: None,
        position_ms: 1000,
        duration_ms: None,
        event: ev,
        audio_index: None,
        subtitle_index: None,
        play_method: PlayMethod::Direct,
    };
    {
        let _down = env.block(
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(503))
                .mount_as_scoped(&env.server),
        );
        env.block(
            app.report_progress(s.account.id.clone(), report("offline", PlaybackEvent::Stop)),
        )
        .unwrap();
    }
    env.mount(
        Mock::given(method("POST"))
            .and(path("/Sessions/Playing/Stopped"))
            .and(wiremock::matchers::body_partial_json(
                serde_json::json!({"ItemId": "offline"}),
            ))
            .respond_with(ResponseTemplate::new(204))
            .expect(1),
    );
    env.mount(
        Mock::given(method("POST"))
            .and(path("/Sessions/Playing"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1),
    );
    env.block(app.report_progress(s.account.id.clone(), report("online", PlaybackEvent::Start)))
        .unwrap();
    assert_eq!(
        env.block(app.flush_pending_progress()).unwrap(),
        0,
        "nothing left"
    );
}

#[test]
fn watched_offline_the_page_resumes_where_it_stopped() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    let acct = s.account.id.clone();
    env.mount(Mock::given(path("/Items/e1")).respond_with(
        ResponseTemplate::new(200).set_body_json(json!({
            "Id": "e1", "Type": "Episode", "Name": "Pilot", "RunTimeTicks": 36_000_000_000i64,
            "SeriesId": "s1", "SeasonId": "se1"
        })),
    ));
    env.block(app.refresh_item(acct.clone(), "e1".into(), true))
        .unwrap();
    env.block(env.server.reset());
    // Offline (the server is down): a stop at 20 minutes of the hour.
    env.mount(Mock::given(method("POST")).respond_with(ResponseTemplate::new(503)));
    env.block(app.report_progress(
        acct.clone(),
        ProgressReport {
            item_id: "e1".into(),
            media_source_id: None,
            play_session_id: None,
            position_ms: 1_200_000,
            duration_ms: Some(3_600_000),
            event: PlaybackEvent::Stop,
            audio_index: None,
            subtitle_index: None,
            play_method: PlayMethod::Direct,
        },
    ))
    .unwrap();
    let item = app.cached_item(acct, "e1".into()).unwrap().unwrap().item;
    assert_eq!(item.user.position_ms, 1_200_000);
    assert!(!item.user.played);
}

#[test]
fn marked_unwatched_offline_shows_at_once_and_reaches_the_server_later() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    let acct = s.account.id.clone();
    env.mount(Mock::given(path("/Items/e1")).respond_with(
        ResponseTemplate::new(200).set_body_json(json!({
            "Id": "e1", "Type": "Episode", "Name": "Pilot", "RunTimeTicks": 36_000_000_000i64,
            "UserData": {"PlaybackPositionTicks": 6_000_000_000i64, "Played": false}
        })),
    ));
    env.block(app.refresh_item(acct.clone(), "e1".into(), true))
        .unwrap();
    env.block(env.server.reset());
    {
        let _down = env.block(
            Mock::given(path("/UserPlayedItems/e1"))
                .respond_with(ResponseTemplate::new(503))
                .mount_as_scoped(&env.server),
        );
        env.block(app.set_played(acct.clone(), "e1".into(), false))
            .unwrap();
        // The background send meets the server down: the change stays queued.
        wait_for(&env, "DELETE", "/UserPlayedItems/e1");
    }
    let item = app
        .cached_item(acct.clone(), "e1".into())
        .unwrap()
        .unwrap()
        .item;
    assert_eq!(item.user.position_ms, 0, "forgets where it stopped");
    assert!(!item.user.played);
    env.mount(
        Mock::given(method("DELETE"))
            .and(path("/UserPlayedItems/e1"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1),
    );
    assert_eq!(env.block(app.flush_pending_progress()).unwrap(), 1);
    // Online: the saved page changes at once, the server gets it right after.
    env.mount(
        Mock::given(method("POST"))
            .and(path("/UserPlayedItems/e1"))
            .respond_with(ResponseTemplate::new(200)),
    );
    env.block(app.set_played(acct.clone(), "e1".into(), true))
        .unwrap();
    let item = app.cached_item(acct, "e1".into()).unwrap().unwrap().item;
    assert!(item.user.played);
    wait_for(&env, "POST", "/UserPlayedItems/e1");
}

/// Waits (up to 5 s) until the mock server got a request (sent in the background).
fn wait_for(env: &Env, verb: &str, at: &str) {
    for _ in 0..500 {
        let got = env
            .block(env.server.received_requests())
            .unwrap_or_default();
        if got
            .iter()
            .any(|r| r.method.as_str() == verb && r.url.path() == at)
        {
            // Let the sender finish with its answer (queue kept or acknowledged).
            std::thread::sleep(std::time::Duration::from_millis(50));
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("no {verb} {at}");
}

#[test]
fn offline_position_survives_without_a_stop() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    let report = |pos| ProgressReport {
        item_id: "i1".into(),
        media_source_id: None,
        play_session_id: None,
        position_ms: pos,
        duration_ms: None,
        event: PlaybackEvent::Progress,
        audio_index: None,
        subtitle_index: None,
        play_method: PlayMethod::Direct,
    };
    {
        let _down = env.block(
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(503))
                .mount_as_scoped(&env.server),
        );
        // App closed mid-playback: no stop ever comes.
        for pos in [10_000, 20_000, 30_000] {
            env.block(app.report_progress(s.account.id.clone(), report(pos)))
                .unwrap();
        }
    }
    env.mount(
        Mock::given(method("POST"))
            .and(path("/Sessions/Playing/Stopped"))
            .and(wiremock::matchers::body_partial_json(
                serde_json::json!({"PositionTicks": 300_000_000u64}),
            ))
            .respond_with(ResponseTemplate::new(204))
            .expect(1),
    );
    assert_eq!(
        env.block(app.flush_pending_progress()).unwrap(),
        1,
        "the latest position only"
    );
}

#[test]
fn images_download_once_and_are_served_from_disk() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    env.mount(
        Mock::given(path("/Items/i1/Images/Primary"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"jpegbytes".to_vec()))
            .expect(1),
    );
    let img = ImageRef {
        kind: ImageKind::Primary,
        path: "/Items/i1/Images/Primary?tag=t".into(),
        blurhash: None,
    };
    assert!(
        app.cached_image(s.account.id.clone(), "i1".into(), img.clone(), 300)
            .is_none()
    );
    let p1 = env
        .block(app.image(s.account.id.clone(), "i1".into(), img.clone(), 300))
        .unwrap();
    // 300 and 310 land in the same 320px bucket.
    let p2 = env
        .block(app.image(s.account.id.clone(), "i1".into(), img.clone(), 310))
        .unwrap();
    assert_eq!(p1, p2);
    assert_eq!(std::fs::read(&p1).unwrap(), b"jpegbytes");
    assert_eq!(
        app.cached_image(s.account.id.clone(), "i1".into(), img, 320)
            .as_deref(),
        Some(p1.as_str())
    );
    env.block(env.server.verify());
}

#[test]
fn width_buckets() {
    assert_eq!(bucket_width(1), 160);
    assert_eq!(bucket_width(320), 320);
    assert_eq!(bucket_width(321), 480);
    assert_eq!(bucket_width(9999), 1920);
}

#[test]
fn download_item_runs_and_is_available_offline() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    env.mount(Mock::given(path("/Items/i1")).respond_with(
        ResponseTemplate::new(200).set_body_json(json!({
            "Id": "i1", "Type": "Movie", "Name": "Arrival",
            "MediaSources": [{"Id": "ms", "Size": 6, "Path": "/m/Arrival.mkv"}]
        })),
    ));
    env.mount(
        Mock::given(path("/Items/i1/Download")).respond_with(
            ResponseTemplate::new(200)
                .insert_header("etag", "\"x\"")
                .set_body_bytes(b"movie!".to_vec()),
        ),
    );
    let d = env
        .block(app.download_item(s.account.id.clone(), "i1".into(), None))
        .unwrap();
    assert_eq!(d.state, DownloadState::Queued);
    assert_eq!(d.total, Some(6));
    assert!(
        app.downloaded_file(s.account.id.clone(), "i1".into())
            .is_none()
    );
    assert_eq!(env.block(app.run_downloads()).unwrap(), 1);
    let file = app
        .downloaded_file(s.account.id.clone(), "i1".into())
        .unwrap();
    assert!(file.ends_with("Arrival.mkv"));
    assert_eq!(std::fs::read(file).unwrap(), b"movie!");
    assert_eq!(app.downloads().unwrap()[0].state, DownloadState::Completed);
}

#[test]
fn offline_a_library_lists_what_was_downloaded_from_it() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    let acct = s.account.id.clone();
    env.mount(Mock::given(path("/Items/i1")).respond_with(
        ResponseTemplate::new(200).set_body_json(json!({
            "Id": "i1", "Type": "Movie", "Name": "Arrival",
            "MediaSources": [{"Id": "ms", "Size": 6, "Path": "/m/Arrival.mkv"}]
        })),
    ));
    env.mount(Mock::given(path("/Items/i1/Ancestors")).respond_with(
        ResponseTemplate::new(200).set_body_json(json!([
            {"Id": "folder", "Type": "Folder"},
            {"Id": "films", "Type": "CollectionFolder"},
            {"Id": "root", "Type": "UserRootFolder"}
        ])),
    ));
    env.mount(
        Mock::given(path("/Items/i1/Download")).respond_with(
            ResponseTemplate::new(200)
                .insert_header("etag", "\"x\"")
                .set_body_bytes(b"movie!".to_vec()),
        ),
    );
    env.block(app.download_item(acct.clone(), "i1".into(), None))
        .unwrap();
    assert_eq!(env.block(app.run_downloads()).unwrap(), 1);
    let query = |lib: &str| ItemQuery {
        library_id: Some(lib.into()),
        start: 0,
        limit: 50,
        sort_by: SortBy::Title,
        descending: false,
        unplayed_only: false,
        search: None,
        genre_id: None,
        collection_id: None,
    };
    // Filed under its library in the background, with its page.
    let mut listed = vec![];
    for _ in 0..100 {
        listed = app
            .downloaded_items(acct.clone(), query("films"))
            .unwrap()
            .page
            .items;
        if !listed.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].title, "Arrival");
    let elsewhere = app.downloaded_items(acct, query("other")).unwrap();
    assert!(elsewhere.page.items.is_empty());
}

#[test]
fn a_downloaded_title_keeps_its_page_and_pictures_for_offline() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    let acct = s.account.id.clone();
    env.mount(Mock::given(path("/Items/i1")).respond_with(
        ResponseTemplate::new(200).set_body_json(json!({
            "Id": "i1", "Type": "Movie", "Name": "Arrival",
            "ImageTags": {"Primary": "t"}, "BackdropImageTags": ["b"],
            "MediaSources": [{"Id": "ms", "Size": 6, "Path": "/m/Arrival.mkv"}]
        })),
    ));
    env.mount(
        Mock::given(path("/Items/i1/Images/Primary"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"poster".to_vec())),
    );
    env.mount(
        Mock::given(path("/Items/i1/Images/Backdrop/0"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"backdrop".to_vec())),
    );
    env.block(app.download_item(acct.clone(), "i1".into(), None))
        .unwrap();
    // The page is saved in the background.
    let poster = ImageRef {
        kind: ImageKind::Primary,
        path: "/Items/i1/Images/Primary?tag=t".into(),
        blurhash: None,
    };
    let mut saved = None;
    for _ in 0..100 {
        saved = app.cached_image(acct.clone(), "i1".into(), poster.clone(), 480);
        if saved.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(saved.is_some(), "the poster is saved with the download");
    let item = app
        .cached_item(acct.clone(), "i1".into())
        .unwrap()
        .unwrap()
        .item;
    assert!(item.images.contains(&poster));
    // Clearing the picture cache keeps a download's pictures.
    app.clear_image_cache().unwrap();
    // Offline (the server answers nothing): the page and its poster, at any size asked.
    env.block(env.server.reset());
    assert_eq!(
        app.cached_item(acct.clone(), "i1".into())
            .unwrap()
            .unwrap()
            .item
            .title,
        "Arrival"
    );
    let p = env
        .block(app.image(acct.clone(), "i1".into(), poster, 200))
        .unwrap();
    assert_eq!(std::fs::read(p).unwrap(), b"poster");
}

#[test]
fn keep_service_connect_list_vote_and_reminders() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    let keep = env.block(MockServer::start());
    let me = json!({"user_key": "jellyfin:srv:u1", "name": "alice", "server_id": "srv", "is_admin": false,
        "rights": {"can_keep_forever": true, "max_forever": null, "max_keep_days": null}, "forever_count": 0});
    let item = |vote: serde_json::Value| {
        json!({
            "key": "100", "title": "Arrival", "year": 2016, "kind": "movie", "poster_url": null, "tmdb_id": "10",
            "tvdb_id": null, "server_item_id": "jf-1", "collection_id": 2, "collection_title": "Deletion",
            "collection_active": false, "deletion_date": 1000, "effective_deletion_date": 1000,
            "protection": "none", "my_vote": vote, "counts": {"forever": 0, "until_watched": 0, "days": 0, "dont_care": 0}
        })
    };
    env.block(
        Mock::given(path("/v1/me"))
            .and(wiremock::matchers::header("authorization", "Bearer tok"))
            .and(wiremock::matchers::header("x-alwywatch-server", "srv"))
            .respond_with(ResponseTemplate::new(200).set_body_json(me))
            .mount(&keep),
    );
    env.block(
        Mock::given(path("/v1/leaving-soon"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([item(json!(null))])))
            .mount(&keep),
    );
    let created = 1_000_000;
    env.block(
        Mock::given(method("PUT"))
            .and(path("/v1/votes/100"))
            .and(wiremock::matchers::body_json(json!({"kind": "keep_until_watched", "days": null, "reminder_days": 7, "reason": null})))
            .respond_with(ResponseTemplate::new(200).set_body_json(item(json!({
                "kind": "keep_until_watched", "until": null, "reminder_days": 7, "reason": null, "created_at": created
            }))))
            .mount(&keep),
    );
    let conn = env
        .block(app.keep_connect(keep.uri(), s.account.id.clone(), "tok".into()))
        .unwrap();
    assert_eq!(conn.server_id, "srv");
    assert!(app.keep_active());
    assert!(app.cached_leaving_soon().unwrap().is_none());
    let list = env.block(app.refresh_leaving_soon(false)).unwrap();
    assert_eq!(list[0].server_item_id.as_deref(), Some("jf-1"));
    let voted = env
        .block(app.keep_vote(
            "100".into(),
            VoteRequest {
                kind: VoteKind::KeepUntilWatched,
                days: None,
                reminder_days: Some(7),
                reason: None,
            },
        ))
        .unwrap();
    assert_eq!(
        voted.my_vote.as_ref().unwrap().kind,
        VoteKind::KeepUntilWatched
    );
    assert!(
        app.cached_leaving_soon().unwrap().unwrap()[0]
            .my_vote
            .is_some(),
        "cache patched in place"
    );
    // Reminder due every 7 days, not before, once per period.
    assert!(app.keep_due_reminders(created + 3 * 86_400).is_empty());
    assert_eq!(app.keep_due_reminders(created + 7 * 86_400 + 60).len(), 1);
    assert!(
        app.keep_due_reminders(created + 7 * 86_400 + 3600)
            .is_empty(),
        "not twice the same period"
    );
    // A check that comes late (the phone in Doze through the due day) still reminds.
    assert_eq!(app.keep_due_reminders(created + 15 * 86_400 + 60).len(), 1);
    assert!(app.keep_due_reminders(created + 16 * 86_400).is_empty());
    app.keep_disconnect().unwrap();
    assert!(!app.keep_active());
}

#[test]
fn seerr_through_the_keep_bridge() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    let keep = env.block(MockServer::start());
    let auth = || wiremock::matchers::header("authorization", "Bearer tok");
    env.block(
        Mock::given(path("/v1/me"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({"user_key": "k", "name": "bob",
                "server_id": "srv", "is_admin": false, "forever_count": 0,
                "rights": {"can_keep_forever": true, "max_forever": null, "max_keep_days": null}}),
            ))
            .mount(&keep),
    );
    env.block(
        Mock::given(path("/v1/seerr"))
            .and(auth())
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"seerr_user_id": 9,
                "user_name": "bob", "public_url": null, "cache_images": true})),
            )
            .mount(&keep),
    );
    env.block(
        Mock::given(path("/v1/seerr/api/v1/search"))
            .and(auth())
            .and(wiremock::matchers::header("x-alwywatch-server", "srv"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
                {"id": 603, "mediaType": "movie", "title": "The Matrix", "releaseDate": "1999-03-31", "posterPath": "/m.jpg"}
            ]})))
            .mount(&keep),
    );
    // No preset: onboarding does nothing.
    assert!(
        env.block(app.keep_onboard(s.account.id.clone(), "tok".into()))
            .unwrap()
            .is_none()
    );
    // Server picked from the AlwyWatch server's list, then signed in: both get connected.
    app.keep_set_preset(keep.uri()).unwrap();
    let k = env
        .block(app.keep_onboard(s.account.id.clone(), "tok".into()))
        .unwrap();
    assert_eq!(k.unwrap().user_name, "bob");
    assert!(app.keep_active());
    let conn = app.seerr_connection().unwrap();
    assert!(conn.via_keep);
    assert!(app.seerr_active());
    let r = env.block(app.seerr_search("the matrix".into())).unwrap();
    assert_eq!(r[0].tmdb_id, 603);
    // Bridged posters come from TMDB directly.
    assert!(
        r[0].poster_url
            .as_deref()
            .unwrap()
            .starts_with("https://image.tmdb.org/")
    );
    // Bridged as a chosen account (the one Seerr knows), then re-attached from its token.
    let conn = env
        .block(app.seerr_connect_bridge_as(s.account.id.clone(), "tok".into()))
        .unwrap();
    assert_eq!(conn.bridge_account.as_deref(), Some(s.account.id.as_str()));
    app.seerr_activate_bridge("tok".into()).unwrap();
    assert_eq!(
        env.block(app.seerr_search("the matrix".into())).unwrap()[0].tmdb_id,
        603
    );
    // Switching the synced account (here the same one again) keeps Seerr through the bridge.
    env.block(app.keep_connect(keep.uri(), s.account.id.clone(), "tok".into()))
        .unwrap();
    assert!(app.seerr_connection().unwrap().via_keep);
    assert!(app.seerr_active());
    app.keep_disconnect().unwrap();
    assert!(!app.seerr_active());
    assert!(app.seerr_connection().is_none());
    // A preset the user backed out of is forgotten.
    app.keep_set_preset(keep.uri()).unwrap();
    app.keep_clear_preset().unwrap();
    assert!(
        env.block(app.keep_onboard(s.account.id.clone(), "tok".into()))
            .unwrap()
            .is_none()
    );
}

#[test]
fn next_episodes_are_kept_downloaded_and_watched_ones_deleted() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    let acct = s.account.id.clone();
    env.mount(Mock::given(path("/Shows/show/Seasons")).respond_with(
        ResponseTemplate::new(200).set_body_json(json!({"Items": [
            {"Id": "sp", "Type": "Season", "Name": "Specials", "IndexNumber": 0},
            {"Id": "s1", "Type": "Season", "Name": "Season 1", "IndexNumber": 1}
        ]})),
    ));
    let ep = |n: u32, played: bool| {
        json!({"Id": format!("e{n}"), "Type": "Episode", "Name": format!("Ep {n}"),
               "SeriesId": "show", "SeriesName": "Show", "ParentIndexNumber": 1, "IndexNumber": n,
               "UserData": {"Played": played}})
    };
    env.mount(
        Mock::given(path("/Shows/show/Episodes"))
            .and(wiremock::matchers::query_param("seasonId", "s1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({"Items": [ep(1, true), ep(2, false), ep(3, false), ep(4, false)]}),
            )),
    );
    for n in 1..=4 {
        env.mount(Mock::given(path(format!("/Items/e{n}"))).respond_with(
            ResponseTemplate::new(200).set_body_json(json!({
                "Id": format!("e{n}"), "Type": "Episode", "Name": format!("Ep {n}"),
                "MediaSources": [{"Id": "ms", "Size": 3, "Path": format!("/m/e{n}.mkv")}]
            })),
        ));
        env.mount(
            Mock::given(path(format!("/Items/e{n}/Download")))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(b"ep!".to_vec())),
        );
    }
    // Next 2 after the last watched one (e1): e2 and e3.
    let queued = env
        .block(app.set_auto_download(
            acct.clone(),
            "show".into(),
            "Show".into(),
            2,
            DeleteRule::WhenWatched,
        ))
        .unwrap();
    assert_eq!(queued, 2);
    let mut ids: Vec<String> = app
        .downloads()
        .unwrap()
        .into_iter()
        .map(|d| d.item_id)
        .collect();
    ids.sort();
    assert_eq!(ids, ["e2", "e3"]);
    let d = &app.downloads().unwrap()[0];
    assert_eq!(d.episode.as_ref().unwrap().series_id, "show");
    assert_eq!(d.delete_rule, DeleteRule::WhenWatched);
    assert_eq!(env.block(app.run_downloads()).unwrap(), 2);
    env.mount(
        Mock::given(method("POST"))
            .and(path("/Sessions/Playing/Stopped"))
            .respond_with(ResponseTemplate::new(204)),
    );
    // e2 watched to the end: deleted at the next sync, e4 takes its place.
    env.block(app.report_progress(
        acct.clone(),
        ProgressReport {
            item_id: "e2".into(),
            media_source_id: None,
            play_session_id: None,
            position_ms: 950,
            duration_ms: Some(1000),
            event: PlaybackEvent::Stop,
            audio_index: None,
            subtitle_index: None,
            play_method: PlayMethod::Direct,
        },
    ))
    .unwrap();
    assert_eq!(env.block(app.sync_downloads()).unwrap(), 1);
    let mut ids: Vec<String> = app
        .downloads()
        .unwrap()
        .into_iter()
        .map(|d| d.item_id)
        .collect();
    ids.sort();
    assert_eq!(ids, ["e3", "e4"]);
    assert!(app.auto_download_of(acct.clone(), "show".into()).is_some());
    env.block(app.set_auto_download(
        acct.clone(),
        "show".into(),
        "Show".into(),
        0,
        DeleteRule::Never,
    ))
    .unwrap();
    assert!(app.auto_downloads().is_empty());
}

#[test]
fn continue_watching_hides_removed_next_episodes_until_watched_again() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    let acct = s.account.id.clone();
    env.mount(
        Mock::given(path("/UserViews"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": []}))),
    );
    env.mount(
        Mock::given(path("/UserItems/Resume"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": []}))),
    );
    // Next up: episode 1 finished yesterday, so episode 2.
    env.mount(
        Mock::given(path("/Items")).respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"Items": [
                {"Id": "n0", "Name": "One", "Type": "Episode", "SeriesId": "show",
                 "ParentIndexNumber": 1, "IndexNumber": 1,
                 "UserData": {"Played": true, "LastPlayedDate": iso_days_ago(1)}}
            ]}),
        )),
    );
    env.mount(Mock::given(path("/Shows/show/Episodes")).respond_with(
        ResponseTemplate::new(200).set_body_json(json!({"Items": [
            {"Id": "n1", "Name": "Next", "Type": "Episode", "SeriesId": "show", "SeriesName": "Show",
             "ParentIndexNumber": 1, "IndexNumber": 2}
        ]})),
    ));
    env.mount(
        Mock::given(method("DELETE"))
            .and(path("/UserPlayedItems/n1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({}))),
    );
    let h = env.block(app.refresh_home(acct.clone(), true)).unwrap();
    assert_eq!(h.continue_watching.len(), 1);
    env.block(app.remove_from_continue_watching(acct.clone(), "n1".into()))
        .unwrap();
    let h = env.block(app.refresh_home(acct.clone(), true)).unwrap();
    assert!(h.continue_watching.is_empty(), "hidden on this device");
    assert!(
        app.cached_home(acct)
            .unwrap()
            .unwrap()
            .continue_watching
            .is_empty()
    );
}

#[test]
fn started_over_a_title_stays_in_continue_watching_from_its_start() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    let acct = s.account.id.clone();
    let mount_home = |resume: serde_json::Value| {
        env.block(env.server.reset());
        env.mount(
            Mock::given(path("/UserViews"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": []}))),
        );
        env.mount(
            Mock::given(path("/UserItems/Resume"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": resume}))),
        );
        env.mount(
            Mock::given(path("/Items"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": []}))),
        );
        env.mount(
            Mock::given(path("/UserPlayedItems/m1"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({}))),
        );
    };
    mount_home(json!([{"Id": "m1", "Name": "Film", "Type": "Movie",
        "RunTimeTicks": 36_000_000_000i64,
        "UserData": {"PlaybackPositionTicks": 6_000_000_000i64, "Played": false,
                     "LastPlayedDate": iso_days_ago(1)}}]));
    let h = env.block(app.refresh_home(acct.clone(), true)).unwrap();
    assert_eq!(h.continue_watching.len(), 1);
    // Its page is open (the X is there).
    env.mount(Mock::given(path("/Items/m1")).respond_with(
        ResponseTemplate::new(200).set_body_json(json!({
            "Id": "m1", "Name": "Film", "Type": "Movie", "RunTimeTicks": 36_000_000_000i64,
            "UserData": {"PlaybackPositionTicks": 6_000_000_000i64, "Played": false}
        })),
    ));
    env.block(app.refresh_item(acct.clone(), "m1".into(), true))
        .unwrap();
    // The server forgets the place, and with it the title in its resume list.
    mount_home(json!([]));
    env.block(app.start_over(acct.clone(), "m1".into()))
        .unwrap();
    let cw = app
        .cached_home(acct.clone())
        .unwrap()
        .unwrap()
        .continue_watching;
    assert_eq!(cw.len(), 1, "still there, at once");
    assert_eq!(cw[0].user.position_ms, 0, "from the start");
    let h = env.block(app.refresh_home(acct.clone(), true)).unwrap();
    assert_eq!(
        h.continue_watching.len(),
        1,
        "after the server's answer too"
    );
    // Watched: out of the row.
    env.block(app.set_played(acct.clone(), "m1".into(), true))
        .unwrap();
    let h = env.block(app.refresh_home(acct.clone(), true)).unwrap();
    assert!(h.continue_watching.is_empty());
    // Started over again, then taken out of the row: out.
    env.block(app.start_over(acct.clone(), "m1".into()))
        .unwrap();
    assert_eq!(
        app.cached_home(acct.clone())
            .unwrap()
            .unwrap()
            .continue_watching
            .len(),
        1
    );
    env.mount(
        Mock::given(method("DELETE"))
            .and(path("/UserItems/m1/UserData"))
            .respond_with(ResponseTemplate::new(200)),
    );
    let _ = env.block(app.remove_from_continue_watching(acct.clone(), "m1".into()));
    assert!(
        app.cached_home(acct)
            .unwrap()
            .unwrap()
            .continue_watching
            .is_empty()
    );
}

/// A fake relay: remembers the registered key and the sealed bundle like the real server.
struct Relay(std::sync::Arc<std::sync::Mutex<(Option<String>, Option<String>)>>);

impl wiremock::Respond for Relay {
    fn respond(&self, req: &wiremock::Request) -> ResponseTemplate {
        let mut st = self.0.lock().unwrap();
        let p = req.url.path();
        match (req.method.as_str(), p) {
            ("POST", "/v1/transfer") => {
                let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
                st.0 = Some(body["public_key"].as_str().unwrap().to_owned());
                ResponseTemplate::new(200)
                    .set_body_json(json!({"code": "123456", "handle": "h", "expires_in": 600}))
            }
            ("GET", "/v1/transfer/123456") => ResponseTemplate::new(200)
                .set_body_json(json!({"public_key": st.0.clone().unwrap(), "device": "Tablet"})),
            ("PUT", "/v1/transfer/123456") => {
                let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
                st.1 = Some(body["sealed"].as_str().unwrap().to_owned());
                ResponseTemplate::new(204)
            }
            ("GET", "/v1/transfer/poll/h") => match st.1.take() {
                Some(s) => ResponseTemplate::new(200).set_body_json(json!({"sealed": s})),
                None => ResponseTemplate::new(202),
            },
            _ => ResponseTemplate::new(404),
        }
    }
}

#[test]
fn accounts_move_to_a_new_device_sealed_end_to_end() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    let keep = env.block(MockServer::start());
    env.block(
        Mock::given(path("/v1/me"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "user_key": "jellyfin:srv:u1", "name": "alice", "server_id": "srv", "is_admin": false,
                "forever_count": 0, "rights": {"can_keep_forever": true, "max_forever": null, "max_keep_days": null}
            })))
            .mount(&keep),
    );
    let state = std::sync::Arc::new(std::sync::Mutex::new((None, None)));
    env.block(
        Mock::given(wiremock::matchers::path_regex("^/v1/transfer"))
            .respond_with(Relay(state.clone()))
            .mount(&keep),
    );
    env.block(app.keep_connect(keep.uri(), s.account.id.clone(), "tok".into()))
        .unwrap();
    app.set_setting("ui.combined".into(), "1".into()).unwrap();

    // New device: a code and a check number; nothing yet.
    let code = env
        .block(app.transfer_start(keep.uri(), "Tablet".into()))
        .unwrap();
    assert_eq!(code.code, "123456");
    assert!(
        env.block(app.transfer_receive(keep.uri(), code.handle.clone()))
            .unwrap()
            .is_none()
    );

    // Signed-in device: same check number, then sends its config sealed to that key.
    let req = env.block(app.transfer_peer("123456".into())).unwrap();
    assert_eq!(
        (req.device.as_str(), req.check.as_str()),
        ("Tablet", code.check.as_str())
    );
    let bundle = app.export_config(vec!["ui.combined".into()]).unwrap();
    env.block(app.transfer_send("123456".into(), bundle.clone()))
        .unwrap();
    let sealed = state.lock().unwrap().1.clone().unwrap();
    assert!(
        !sealed.contains("alice") && !sealed.contains(&s.account.id),
        "the relay sees ciphertext only"
    );

    // New device opens it and restores the accounts.
    let got = env
        .block(app.transfer_receive(keep.uri(), code.handle))
        .unwrap()
        .unwrap();
    assert_eq!(got.bundle.as_deref(), Some(bundle.as_str()));
    let other = Env::new();
    let fresh = other.app();
    assert_eq!(
        fresh.import_config(got.bundle.unwrap()).unwrap(),
        vec![s.account.id.clone()]
    );
    assert_eq!(fresh.accounts().unwrap()[0].id, s.account.id);
    assert_eq!(fresh.keep_connection().unwrap().user_name, "alice");
    assert_eq!(
        fresh.get_setting("ui.combined".into()).unwrap().as_deref(),
        Some("1")
    );
}

#[test]
fn a_track_choice_follows_the_title_to_other_servers() {
    let env = Env::new();
    let app = env.app();
    let episode = |id: &str, show: &str, show_title: &str| Item {
        file_name: None,
        id: id.into(),
        kind: ItemKind::Episode,
        title: "Maomao".into(),
        sort_title: None,
        overview: None,
        year: None,
        runtime_ms: None,
        community_rating: None,
        official_rating: None,
        genres: vec![],
        provider_ids: ProviderIds::default(),
        series_id: Some(show.into()),
        series_title: Some(show_title.into()),
        season_id: None,
        season_number: Some(1),
        episode_number: Some(1),
        child_count: None,
        premiere_date: None,
        images: vec![],
        user: UserData::default(),
    };
    // The same show on Jellyfin and on Plex: other ids, same name (any case and punctuation).
    let jf = track_title_key(episode("e1", "jf-show", "Les Carnets de l'apothicaire"));
    let px = track_title_key(episode("901", "px-show", "Les carnets de l’apothicaire"));
    assert_ne!(jf, px);
    let subs_on = TrackPref {
        audio: Some("jpn".into()),
        audio_title: None,
        subs: Some("fre".into()),
        forced: false,
        audio_nth: None,
        subs_title: None,
        subs_nth: None,
    };
    app.set_track_pref("jellyfin:s:u".into(), jf.clone(), subs_on.clone())
        .unwrap();
    // Chosen on Jellyfin, used on Plex.
    assert_eq!(
        app.track_pref("plex:p:u".into(), px.clone()).unwrap(),
        Some(subs_on.clone())
    );
    // A later choice on Plex wins on Jellyfin too.
    std::thread::sleep(std::time::Duration::from_millis(5));
    let off = TrackPref {
        subs: None,
        ..subs_on
    };
    app.set_track_pref("plex:p:u".into(), px, off.clone())
        .unwrap();
    assert_eq!(
        app.track_pref("jellyfin:s:u".into(), jf).unwrap(),
        Some(off)
    );
    // A key from an older app (no shared part) still reads this sign-in's own choice.
    let own = app
        .track_pref("jellyfin:s:u".into(), "jf-show".into())
        .unwrap()
        .and_then(|p| p.subs);
    assert_eq!(own.as_deref(), Some("fre"));
}

#[test]
fn an_account_signs_a_new_device_in_to_its_linked_servers() {
    let env = Env::new();
    let app = env.app();
    let keep = env.block(MockServer::start());
    let at = |m: Mock| env.block(m.mount(&keep));
    at(
        Mock::given(path("/v1/account")).respond_with(ResponseTemplate::new(200).set_body_json(
            json!({
                "id": "a1", "username": "alice", "name": "Alice", "user_key": "jellyfin:srv:u1",
                "has_password": true,
                "linked": [
                    {"server_id": "srv", "kind": "jellyfin", "name": "alice"},
                    {"server_id": "gone", "kind": "plex", "name": "alice"}
                ]
            }),
        )),
    );
    at(
        Mock::given(path("/v1/servers")).respond_with(ResponseTemplate::new(200).set_body_json(
            json!([
                {"id": "srv", "kind": "jellyfin", "name": "HomeJelly", "url": env.server.uri()}
            ]),
        )),
    );
    at(Mock::given(method("POST"))
        .and(path("/v1/account/server-sign-in"))
        .and(wiremock::matchers::body_json(
            json!({"server_id": "srv", "code": "424242"}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "kind": "jellyfin", "server_id": "srv", "server_name": "HomeJelly",
            "url": env.server.uri(), "user_id": "u1", "user_name": "alice", "is_admin": false
        })))
        .expect(1));
    env.mount(
        Mock::given(method("POST"))
            .and(path("/QuickConnect/Initiate"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"Secret": "sec", "Code": "424242"})),
            ),
    );
    env.mount(
        Mock::given(path("/QuickConnect/Connect"))
            .and(query_param("secret", "sec"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    json!({"Secret": "sec", "Code": "424242", "Authenticated": true}),
                ),
            ),
    );
    env.mount(
        Mock::given(method("POST"))
            .and(path("/Users/AuthenticateWithQuickConnect"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "User": {"Id": "u1", "Name": "alice"}, "AccessToken": "qc-tok", "ServerId": "srv"
            }))),
    );
    env.mount(Mock::given(path("/System/Info/Public")).respond_with(
        ResponseTemplate::new(200).set_body_json(json!({"Id": "srv", "ServerName": "JF"})),
    ));

    env.block(app.account_use_token(keep.uri(), "aws_session".into()))
        .unwrap();
    // Only served servers this device is not signed in to.
    let linked = env.block(app.account_linked_servers()).unwrap();
    assert_eq!(linked.len(), 1);
    assert_eq!(
        (linked[0].server_name.as_str(), linked[0].user_name.as_str()),
        ("HomeJelly", "alice")
    );
    let signed = env.block(app.account_sign_in_linked()).unwrap();
    assert_eq!(signed.len(), 1);
    assert_eq!(signed[0].token, "qc-tok");
    assert_eq!(app.accounts().unwrap()[0].server_id, "srv");
    // Signed in now: nothing left to offer.
    assert!(env.block(app.account_linked_servers()).unwrap().is_empty());
}

/// "2026-11-26T12:00:00Z"-style date `days` before now.
fn iso_days_ago(days: i64) -> String {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        - days * 86_400;
    // Days to civil date (Howard Hinnant's algorithm).
    let z = t.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T12:00:00Z")
}

#[test]
fn a_stop_shows_in_continue_watching_before_the_server_answers() {
    let env = Env::new();
    let s = env.sign_in();
    let app = env.app();
    let acct = s.account.id.clone();
    env.mount(Mock::given(path("/UserViews")).respond_with(
        ResponseTemplate::new(200).set_body_json(json!({"Items": [
            {"Id": "m", "Name": "Films", "CollectionType": "movies"}
        ]})),
    ));
    env.mount(Mock::given(path("/UserItems/Resume")).respond_with(
        ResponseTemplate::new(200).set_body_json(json!({"Items": [
            {"Id": "old", "Name": "Old", "Type": "Movie", "RunTimeTicks": 60_000_000_000i64,
             "UserData": {"PlaybackPositionTicks": 6_000_000_000i64, "LastPlayedDate": "2026-01-01T00:00:00Z"}}
        ]})),
    ));
    env.mount(
        Mock::given(path("/Shows/NextUp"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": []}))),
    );
    env.mount(
        Mock::given(path("/Items/Latest")).respond_with(ResponseTemplate::new(200).set_body_json(
            json!([{"Id": "new", "Name": "New", "Type": "Movie", "RunTimeTicks": 60_000_000_000i64}]),
        )),
    );
    env.block(app.refresh_home(acct.clone(), true)).unwrap();
    let stop = |id: &str, at: u64| ProgressReport {
        item_id: id.into(),
        media_source_id: None,
        play_session_id: None,
        position_ms: at,
        duration_ms: Some(6_000_000),
        event: PlaybackEvent::Stop,
        audio_index: None,
        subtitle_index: None,
        play_method: PlayMethod::Direct,
    };
    let ids = |app: &AlwyWatch| -> Vec<String> {
        app.cached_home(acct.clone())
            .unwrap()
            .unwrap()
            .continue_watching
            .into_iter()
            .map(|i| i.id)
            .collect()
    };
    // Stopped halfway through a new film: first, at its place.
    app.note_stop(acct.clone(), stop("new", 3_000_000)).unwrap();
    assert_eq!(ids(&app), ["new", "old"]);
    let home = app.cached_home(acct.clone()).unwrap().unwrap();
    assert_eq!(home.continue_watching[0].user.position_ms, 3_000_000);
    // A barely started one changes nothing; a finished one leaves.
    app.note_stop(acct.clone(), stop("old", 1_000)).unwrap();
    assert_eq!(ids(&app), ["new", "old"]);
    app.note_stop(acct.clone(), stop("new", 5_900_000)).unwrap();
    assert_eq!(ids(&app), ["old"]);
}
