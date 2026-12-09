// SPDX-License-Identifier: AGPL-3.0-or-later
use seerr::*;
use serde_json::json;
use wiremock::matchers::{body_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn http() -> net::reqwest::Client {
    net::api_client("test").unwrap()
}

fn user() -> serde_json::Value {
    json!({"id": 3, "displayName": "", "plexUsername": "alice", "permissions": 32})
}

#[tokio::test]
async fn info_reports_plex_mode_and_logins() {
    let s = MockServer::start().await;
    Mock::given(path("/api/v1/settings/public"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "initialized": true, "applicationTitle": "Seerr", "localLogin": false,
            "mediaServerLogin": true, "mediaServerType": 1, "cacheImages": true
        })))
        .mount(&s)
        .await;
    let info = SeerrAuth::new(http()).info(&s.uri()).await.unwrap();
    assert_eq!(info.logins, vec![SeerrLogin::Plex]);
    assert!(info.cache_images);
}

#[tokio::test]
async fn plex_sign_in_keeps_session_cookie() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/auth/plex"))
        .and(body_json(json!({"authToken": "acct"})))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header(
                    "set-cookie",
                    "connect.sid=s%3Aabc.def; Path=/; HttpOnly; SameSite=Lax",
                )
                .set_body_json(user()),
        )
        .mount(&s)
        .await;
    let sess = SeerrAuth::new(http())
        .sign_in_plex(&s.uri(), "acct")
        .await
        .unwrap();
    assert_eq!(sess.cookie, "connect.sid=s%3Aabc.def");
    assert_eq!(sess.user.display_name, "alice");
}

#[tokio::test]
async fn jellyfin_quick_connect_flow() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/auth/jellyfin/quickconnect/initiate"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"code": "123456", "secret": "sec"})),
        )
        .mount(&s)
        .await;
    let auth = SeerrAuth::new(http());
    let qc = auth.quick_connect_start(&s.uri()).await.unwrap();
    let waiting = Mock::given(path("/api/v1/auth/jellyfin/quickconnect/check"))
        .and(query_param("secret", "sec"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"authenticated": false})))
        .mount_as_scoped(&s)
        .await;
    assert_eq!(
        auth.quick_connect_poll(&s.uri(), &qc.secret)
            .await
            .unwrap_err(),
        net::Error::Pending
    );
    drop(waiting);
    Mock::given(path("/api/v1/auth/jellyfin/quickconnect/check"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"authenticated": true})))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/auth/jellyfin/quickconnect/authenticate"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("set-cookie", "connect.sid=x; Path=/")
                .set_body_json(user()),
        )
        .mount(&s)
        .await;
    assert_eq!(
        auth.quick_connect_poll(&s.uri(), "sec")
            .await
            .unwrap()
            .cookie,
        "connect.sid=x"
    );
}

#[tokio::test]
async fn search_encodes_query_and_maps_results() {
    let s = MockServer::start().await;
    Mock::given(path("/api/v1/search"))
        .and(query_param("query", "the bear"))
        // TMDB text in the app's language.
        .and(query_param("language", "en"))
        .and(header("cookie", "connect.sid=x"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"page": 1, "results": [
            {"id": 136315, "mediaType": "tv", "name": "The Bear", "firstAirDate": "2022-06-23",
             "posterPath": "/p.jpg", "mediaInfo": {"status": 4}},
            {"id": 1, "mediaType": "person", "name": "Someone"},
            {"id": 550, "mediaType": "movie", "title": "Fight Club", "releaseDate": "1999-10-15"},
            {"id": 940721, "mediaType": "movie", "title": "Godzilla Minus One", "mediaInfo": {"status": 3,
             "downloadStatus": [{"size": 1000.0, "sizeLeft": 250.0}]}},
            {"id": 7, "mediaType": "movie", "title": "Approved only", "mediaInfo": {"status": 3}}
        ]})))
        .mount(&s)
        .await;
    let c = SeerrClient::new(http(), &s.uri(), "connect.sid=x", true);
    let r = c.search("the bear", 1).await.unwrap();
    assert_eq!(r.len(), 4, "people are skipped");
    // Requested and actually downloading (Radarr's queue) vs requested only.
    assert_eq!(r[2].availability, Availability::Processing);
    assert_eq!(r[2].download_progress, Some(0.75));
    assert_eq!(r[3].download_progress, None);
    assert_eq!(r[0].media_type, SeerrMediaType::Tv);
    assert_eq!(r[0].year.as_deref(), Some("2022"));
    assert_eq!(r[0].availability, Availability::PartiallyAvailable);
    assert_eq!(
        r[0].poster_url.as_deref(),
        Some(format!("{}/imageproxy/tmdb/t/p/w300_and_h450_face/p.jpg", s.uri()).as_str())
    );
    assert_eq!(r[1].availability, Availability::Unknown);
    let raw = &s.received_requests().await.unwrap()[0];
    assert!(
        raw.url.query().unwrap().contains("query=the%20bear"),
        "{}",
        raw.url
    );
}

#[tokio::test]
async fn request_tv_all_seasons_and_movie() {
    let s = MockServer::start().await;
    let created = json!({"id": 9, "status": 1, "createdAt": "2026-11-19T10:00:00.000Z",
        "media": {"mediaType": "tv", "tmdbId": 136315, "status": 2}, "requestedBy": user()});
    Mock::given(method("POST"))
        .and(path("/api/v1/request"))
        .and(body_json(
            json!({"mediaType": "tv", "mediaId": 136315, "is4k": false, "seasons": "all"}),
        ))
        .respond_with(ResponseTemplate::new(201).set_body_json(created))
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/request"))
        .and(body_json(
            json!({"mediaType": "movie", "mediaId": 550, "is4k": false}),
        ))
        .respond_with(
            ResponseTemplate::new(201).set_body_json(json!({"id": 10, "status": 2,
            "media": {"mediaType": "movie", "tmdbId": 550, "status": 3}})),
        )
        .expect(1)
        .mount(&s)
        .await;
    let c = SeerrClient::new(http(), &s.uri(), "connect.sid=x", false);
    let r = c.request(SeerrMediaType::Tv, 136315, &[]).await.unwrap();
    assert_eq!(
        (r.id, r.status, r.availability),
        (9, RequestStatus::Pending, Availability::Pending)
    );
    assert_eq!(r.requested_by, "alice");
    let m = c.request(SeerrMediaType::Movie, 550, &[]).await.unwrap();
    assert_eq!(m.status, RequestStatus::Approved);
}

#[tokio::test]
async fn my_requests_with_titles_and_season_list() {
    let s = MockServer::start().await;
    Mock::given(path("/api/v1/auth/me"))
        .respond_with(ResponseTemplate::new(200).set_body_json(user()))
        .mount(&s)
        .await;
    Mock::given(path("/api/v1/request"))
        .and(query_param("requestedBy", "3"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"pageInfo": {}, "results": [
            {"id": 9, "status": 5, "createdAt": "x", "media": {"mediaType": "movie", "tmdbId": 550, "status": 5}}
        ]})))
        .mount(&s)
        .await;
    Mock::given(path("/api/v1/movie/550"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"title": "Fight Club", "posterPath": "/f.jpg"})),
        )
        .mount(&s)
        .await;
    Mock::given(path("/api/v1/tv/1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "seasons": [{"seasonNumber": 0, "name": "Specials"}, {"seasonNumber": 1, "name": "Season 1"}, {"seasonNumber": 2}],
            "mediaInfo": {"status": 4, "seasons": [{"seasonNumber": 1, "status": 5}]}
        })))
        .mount(&s)
        .await;
    let c = SeerrClient::new(http(), &s.uri(), "connect.sid=x", false);
    let reqs = c.requests(20, false).await.unwrap();
    assert_eq!(reqs[0].status, RequestStatus::Completed);
    assert_eq!(reqs[0].title.as_deref(), Some("Fight Club"));
    assert_eq!(
        reqs[0].poster_url.as_deref(),
        Some("https://image.tmdb.org/t/p/w300_and_h450_face/f.jpg")
    );
    let seasons = c.seasons(1).await.unwrap();
    assert_eq!(seasons.len(), 2, "specials hidden");
    assert_eq!(seasons[0].availability, Availability::Available);
    assert_eq!(seasons[1].name, "Season 2");
    assert_eq!(seasons[1].availability, Availability::Unknown);
}

#[tokio::test]
async fn requests_list_fetches_every_title_and_keeps_the_order() {
    let s = MockServer::start().await;
    let results: Vec<_> = (1..=10)
        .map(|i| {
            let kind = if i % 2 == 0 { "tv" } else { "movie" };
            json!({"id": i, "status": 2, "createdAt": "x", "media": {"mediaType": kind, "tmdbId": 100 + i, "status": 3}})
        })
        .collect();
    Mock::given(path("/api/v1/request"))
        .and(query_param("take", "10"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"pageInfo": {}, "results": results})),
        )
        .mount(&s)
        .await;
    for i in 1..=10u64 {
        let (kind, key) = if i % 2 == 0 {
            ("tv", "name")
        } else {
            ("movie", "title")
        };
        Mock::given(path(format!("/api/v1/{kind}/{}", 100 + i)))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({key: format!("Title {i}")}))
                    // The first ones answer last.
                    .set_delay(std::time::Duration::from_millis(15 * (10 - i))),
            )
            .expect(1)
            .mount(&s)
            .await;
    }
    let c = SeerrClient::new(http(), &s.uri(), "connect.sid=x", false);
    let reqs = c.requests(10, true).await.unwrap();
    let titles: Vec<_> = reqs.iter().map(|r| r.title.clone().unwrap()).collect();
    assert_eq!(
        titles,
        (1..=10).map(|i| format!("Title {i}")).collect::<Vec<_>>()
    );
    assert!(reqs.iter().zip(1..).all(|(r, i)| r.tmdb_id == 100 + i));
}

#[tokio::test]
async fn expired_session_is_unauthorized() {
    let s = MockServer::start().await;
    Mock::given(path("/api/v1/auth/me"))
        .respond_with(ResponseTemplate::new(403))
        .mount(&s)
        .await;
    let c = SeerrClient::new(http(), &s.uri(), "connect.sid=old", false);
    assert_eq!(c.me().await.unwrap_err(), net::Error::Unauthorized);
}

#[tokio::test]
async fn title_page_and_saga() {
    let s = MockServer::start().await;
    Mock::given(path("/api/v1/movie/940721"))
        .and(query_param("language", "en"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 940721, "title": "Godzilla Minus One", "releaseDate": "2023-11-03", "runtime": 125,
            "tagline": "Postwar Japan.", "overview": "...", "genres": [{"name": "Action"}], "voteAverage": 7.7,
            "posterPath": "/p.jpg", "backdropPath": "/b.jpg", "mediaInfo": {"status": 3},
            "collection": {"id": 1268, "name": "Godzilla (Reiwa)"},
            "credits": {"cast": [{"name": "Ryunosuke Kamiki", "character": "Shikishima", "profilePath": "/c.jpg"}]}
        })))
        .mount(&s)
        .await;
    Mock::given(path("/api/v1/collection/1268"))
        .and(query_param("language", "en"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 1268, "name": "Godzilla (Reiwa)", "parts": [
                {"id": 2, "title": "Later", "releaseDate": "2026-01-01"},
                {"id": 1, "title": "Shin Godzilla", "releaseDate": "2016-07-29", "mediaInfo": {"status": 5}}
            ]
        })))
        .mount(&s)
        .await;
    let c = SeerrClient::new(http(), &s.uri(), "connect.sid=x", false);
    let d = c.title(SeerrMediaType::Movie, 940721).await.unwrap();
    assert_eq!(
        (d.year.as_deref(), d.runtime_min),
        (Some("2023"), Some(125))
    );
    assert_eq!(d.availability, Availability::Processing);
    assert_eq!(d.collection.as_ref().unwrap().id, 1268);
    assert_eq!(d.cast[0].character.as_deref(), Some("Shikishima"));
    assert_eq!(
        d.backdrop_url.as_deref(),
        Some("https://image.tmdb.org/t/p/w1280/b.jpg")
    );
    let col = c.collection(1268).await.unwrap();
    assert_eq!(col.parts.len(), 2, "parts without a media type are films");
    assert_eq!(col.parts[0].title, "Shin Godzilla", "release order");
    assert_eq!(col.parts[0].availability, Availability::Available);
}

#[tokio::test]
async fn season_info_reads_requests_and_the_download_queue() {
    let s = MockServer::start().await;
    Mock::given(path("/api/v1/tv/7"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "seasons": [
                {"seasonNumber": 0, "name": "Specials", "episodeCount": 3},
                {"seasonNumber": 1, "name": "Saison 1", "episodeCount": 8},
                {"seasonNumber": 2, "episodeCount": 8},
                {"seasonNumber": 3, "episodeCount": 8},
                {"seasonNumber": 4, "episodeCount": 8},
                {"seasonNumber": 5, "episodeCount": 0}
            ],
            "mediaInfo": {
                "status": 4,
                "seasons": [
                    {"seasonNumber": 1, "status": 5},
                    {"seasonNumber": 3, "status": 3}
                ],
                "requests": [
                    // Waiting for approval: season 2 asked for.
                    {"id": 1, "status": 1, "is4k": false, "seasons": [{"seasonNumber": 2, "status": 1}]},
                    // Declined, completed and 4K requests don't count.
                    {"id": 2, "status": 3, "is4k": false, "seasons": [{"seasonNumber": 4}]},
                    {"id": 3, "status": 5, "is4k": false, "seasons": [{"seasonNumber": 5}]},
                    {"id": 4, "status": 1, "is4k": true, "seasons": [{"seasonNumber": 5}]}
                ],
                "downloadStatus": [
                    {"size": 100.0, "sizeLeft": 50.0, "episode": {"seasonNumber": 3, "episodeNumber": 1}}
                ]
            }
        })))
        .mount(&s)
        .await;
    let c = SeerrClient::new(http(), &s.uri(), "connect.sid=x", false);
    let info = c.season_info(7).await.unwrap();
    assert_eq!(info.len(), 6, "specials kept for the plan to decide");
    assert_eq!((info[1].name.as_str(), info[1].episodes), ("Saison 1", 8));
    assert_eq!(info[2].name, "Season 2");
    assert!(info[2].requested && !info[4].requested && !info[5].requested);
    assert!(info[3].downloading && !info[2].downloading);
    let plan = season_plan(&info, &[1]);
    let states: Vec<_> = plan.seasons.iter().map(|c| (c.number, c.state)).collect();
    assert_eq!(
        states,
        vec![
            (1, SeasonState::OnServer),
            (2, SeasonState::Requested),
            (3, SeasonState::Downloading),
            (4, SeasonState::Requestable),
            (5, SeasonState::Requestable),
        ]
    );
    assert_eq!(plan.missing, vec![4, 5]);
}

#[tokio::test]
async fn ratings_from_imdb_and_rotten_tomatoes() {
    let s = MockServer::start().await;
    Mock::given(path("/api/v1/movie/1/ratingscombined"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "rt": {"title": "A", "year": 2023, "criticsRating": "Certified Fresh", "criticsScore": 98,
                   "audienceRating": "Spilled", "audienceScore": 41, "url": "https://example.org/a"},
            "imdb": {"title": "A", "url": "https://example.org/b", "criticsScore": 7.8, "criticsScoreCount": 9}
        })))
        .mount(&s)
        .await;
    Mock::given(path("/api/v1/tv/2/ratings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "title": "B", "year": 2020, "criticsRating": "Rotten", "criticsScore": 30, "url": "https://example.org/c"
        })))
        .mount(&s)
        .await;
    Mock::given(path("/api/v1/movie/3/ratingscombined"))
        .respond_with(
            ResponseTemplate::new(404).set_body_json(json!({"message": "No ratings found."})),
        )
        .mount(&s)
        .await;
    let c = SeerrClient::new(http(), &s.uri(), "connect.sid=x", false);
    let m = c.ratings(SeerrMediaType::Movie, 1).await.unwrap();
    assert_eq!(
        (m.imdb, m.critics, m.audience),
        (Some(7.8), Some(98), Some(41))
    );
    assert!(m.critics_fresh && !m.audience_fresh);
    let t = c.ratings(SeerrMediaType::Tv, 2).await.unwrap();
    assert_eq!((t.imdb, t.critics, t.audience), (None, Some(30), None));
    assert!(!t.critics_fresh);
    let none = c.ratings(SeerrMediaType::Movie, 3).await.unwrap();
    assert_eq!(
        (none.imdb, none.critics),
        (None, None),
        "none found is no scores"
    );
}
