// SPDX-License-Identifier: AGPL-3.0-or-later
//! The download folder: readable names organised like the server (Movies, Shows/<Show>/Season),
//! choosing another folder, remembering it, moving the downloads there.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use downloads::*;

fn manager(dir: &Path) -> Downloads {
    Downloads::open(
        &dir.join("dl.sqlite"),
        &dir.join("files"),
        net::transfer_client("test").unwrap(),
    )
    .unwrap()
}

fn base(item: &str, title: &str) -> DownloadRequest {
    DownloadRequest {
        account_id: "jellyfin:s:u".into(),
        item_id: item.into(),
        title: title.into(),
        url: "http://127.0.0.1:9/never".into(),
        headers: vec![],
        file_name: format!("{item} [WEBRip-1080p].mkv"),
        expected_size: None,
        episode: None,
        delete_rule: DeleteRule::Never,
        owner: "me".into(),
        rel_path: None,
    }
}

fn movie(item: &str, title: &str, year: i32) -> DownloadRequest {
    DownloadRequest {
        rel_path: Some(
            nice_path(None, title, Some(year), "mkv")
                .to_string_lossy()
                .into_owned(),
        ),
        ..base(item, title)
    }
}

fn flynne() -> EpisodeOf {
    EpisodeOf {
        series_id: "show".into(),
        series_title: "Périphériques : Les Mondes de Flynne".into(),
        season_number: Some(1),
        episode_number: Some(2),
    }
}

fn episode(item: &str) -> DownloadRequest {
    let ep = flynne();
    DownloadRequest {
        rel_path: Some(
            nice_path(Some(&ep), "Un bonus d'empathie", None, "mkv")
                .to_string_lossy()
                .into_owned(),
        ),
        episode: Some(ep),
        ..base(
            item,
            "Périphériques : Les Mondes de Flynne · S1 · E2 · Un bonus d'empathie",
        )
    }
}

fn path_of(m: &Downloads, id: i64) -> PathBuf {
    PathBuf::from(m.get(id).unwrap().file_path)
}

const SHOW: &str = "Périphériques - Les Mondes de Flynne";

#[test]
fn names_are_organised_like_the_server() {
    assert_eq!(
        nice_path(Some(&flynne()), "Un bonus d'empathie", None, "mkv"),
        Path::new("Shows")
            .join(SHOW)
            .join("Season 01")
            .join(format!("{SHOW} - S01E02 - Un bonus d'empathie.mkv"))
    );
    assert_eq!(
        nice_path(None, "Arrival", Some(2016), "mp4"),
        Path::new("Movies")
            .join("Arrival (2016)")
            .join("Arrival (2016).mp4")
    );
    // Characters Windows refuses in a name are replaced.
    let odd = nice_path(None, "What? / Why*", None, "mkv");
    assert!(!odd.to_string_lossy().contains(['?', '*']));
}

#[test]
fn downloads_go_in_their_folders_and_twins_get_a_number() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    let ep = m.enqueue(episode("e2")).unwrap();
    let film = m.enqueue(movie("m1", "Arrival", 2016)).unwrap();
    // The same film from another server (or account).
    let twin = m
        .enqueue(DownloadRequest {
            account_id: "plex:x:y".into(),
            ..movie("m9", "Arrival", 2016)
        })
        .unwrap();
    let files = tmp.path().join("files");
    assert_eq!(
        path_of(&m, ep),
        files
            .join("Shows")
            .join(SHOW)
            .join("Season 01")
            .join(format!("{SHOW} - S01E02 - Un bonus d'empathie.mkv"))
    );
    assert!(files.join("Shows").join(SHOW).join("Season 01").is_dir());
    let movies = files.join("Movies").join("Arrival (2016)");
    assert_eq!(path_of(&m, film), movies.join("Arrival (2016).mkv"));
    assert_eq!(path_of(&m, twin), movies.join("Arrival (2016) (2).mkv"));
}

#[test]
fn chosen_folder_is_used_for_new_downloads_and_remembered() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    assert_eq!(m.dir(), tmp.path().join("files"));
    let before = m.enqueue(movie("a", "A", 2001)).unwrap();
    let other = tmp.path().join("other disk").join("AlwyWatch");
    m.set_dir(&other).unwrap();
    let after = m.enqueue(movie("b", "B", 2002)).unwrap();
    // The existing download stays where it was; the new one goes to the new folder.
    assert!(path_of(&m, before).starts_with(tmp.path().join("files")));
    assert!(path_of(&m, after).starts_with(&other));
    drop(m);
    // Opened again (next launch): the choice holds.
    assert_eq!(manager(tmp.path()).dir(), other);
}

#[test]
fn a_folder_that_cannot_be_made_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    // A file where the folder should be.
    let blocked = tmp.path().join("blocked");
    std::fs::write(&blocked, b"x").unwrap();
    assert!(m.set_dir(&blocked.join("sub")).is_err());
    assert_eq!(m.dir(), tmp.path().join("files"));
}

#[test]
fn moves_finished_and_partial_files_with_progress_and_tidies_up() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    let done = m.enqueue(movie("a", "Arrival", 2016)).unwrap();
    let partial = m.enqueue(episode("e2")).unwrap();
    let missing = m.enqueue(movie("c", "Coco", 2017)).unwrap();
    std::fs::write(path_of(&m, done), vec![1u8; 3000]).unwrap();
    std::fs::write(part_path(&path_of(&m, partial)), vec![2u8; 1000]).unwrap();
    let old_missing = path_of(&m, missing);
    let old = tmp.path().join("files");

    let to = tmp.path().join("new");
    let seen = Mutex::new(Vec::new());
    let end = m.move_to(&to, &|p| seen.lock().unwrap().push(p)).unwrap();

    assert_eq!((end.files_done, end.files_total), (2, 2));
    assert_eq!((end.bytes_done, end.bytes_total), (4000, 4000));
    assert_eq!(seen.lock().unwrap().first().map(|p| p.files_done), Some(0));
    // Same layout at the new place, same bytes, and the database follows.
    assert_eq!(
        path_of(&m, done),
        to.join("Movies")
            .join("Arrival (2016)")
            .join("Arrival (2016).mkv")
    );
    assert_eq!(std::fs::read(path_of(&m, done)).unwrap(), vec![1u8; 3000]);
    assert!(path_of(&m, partial).starts_with(to.join("Shows").join(SHOW).join("Season 01")));
    assert_eq!(
        std::fs::read(part_path(&path_of(&m, partial))).unwrap(),
        vec![2u8; 1000]
    );
    // The folders left empty went; the one still holding a (queued) download stayed.
    assert!(!old.join("Shows").join(SHOW).exists());
    // "Shows" itself stays (it may be a folder the person chose).
    assert!(old.join("Shows").is_dir());
    assert!(!old.join("Movies").join("Arrival (2016)").exists());
    assert!(old.join("Movies").join("Coco (2017)").is_dir());
    // Nothing on disk for that one: left as it was.
    assert_eq!(path_of(&m, missing), old_missing);
    // And new downloads go there too.
    assert_eq!(m.dir(), to);
}

#[test]
fn older_flat_downloads_are_organised_when_moved_even_to_the_same_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    // Queued before readable names: "<item id> - <server file name>" at the folder's root.
    let id = m
        .enqueue(DownloadRequest {
            episode: Some(flynne()),
            rel_path: None,
            ..episode("7962e2cd")
        })
        .unwrap();
    let flat = path_of(&m, id);
    assert_eq!(flat.parent(), Some(tmp.path().join("files").as_path()));
    std::fs::write(&flat, b"video").unwrap();

    let end = m.move_to(&tmp.path().join("files"), &|_| {}).unwrap();

    assert_eq!(end.files_done, 1);
    assert_eq!(
        path_of(&m, id),
        tmp.path()
            .join("files")
            .join("Shows")
            .join(SHOW)
            .join("Season 01")
            .join(format!("{SHOW} - S01E02 - Un bonus d'empathie.mkv"))
    );
    assert_eq!(std::fs::read(path_of(&m, id)).unwrap(), b"video");
    assert!(!flat.exists());
    // The download folder itself is never removed.
    assert!(tmp.path().join("files").is_dir());
}

#[test]
fn moving_keeps_both_files_when_a_name_is_taken() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    let id = m.enqueue(movie("a", "Arrival", 2016)).unwrap();
    std::fs::write(path_of(&m, id), b"mine").unwrap();
    let to = tmp.path().join("new");
    let there = to.join("Movies").join("Arrival (2016)");
    std::fs::create_dir_all(&there).unwrap();
    std::fs::write(there.join("Arrival (2016).mkv"), b"someone else's").unwrap();

    m.move_to(&to, &|_| {}).unwrap();

    assert_eq!(path_of(&m, id), there.join("Arrival (2016) (2).mkv"));
    assert_eq!(std::fs::read(path_of(&m, id)).unwrap(), b"mine");
    assert_eq!(
        std::fs::read(there.join("Arrival (2016).mkv")).unwrap(),
        b"someone else's"
    );
}

#[test]
fn moving_to_where_they_already_are_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    let id = m.enqueue(movie("a", "Arrival", 2016)).unwrap();
    std::fs::write(path_of(&m, id), b"x").unwrap();
    let before = path_of(&m, id);
    let end = m.move_to(&tmp.path().join("files"), &|_| {}).unwrap();
    assert_eq!(end.files_total, 0);
    assert_eq!(path_of(&m, id), before);
}

const PERIPHERAL: &str =
    "The Peripheral (2022) - S01E02 - Empathy Bonus [WEBRip-1080p][EAC3 5.1][x265].mkv";

#[test]
fn server_folders_are_followed() {
    // Jellyfin on Linux, Plex on Windows: the show's and season's folders, the server's name.
    for path in [
        format!("/media/Shows/The Peripheral (2022)/Season 01/{PERIPHERAL}"),
        format!(r"D:\TV\The Peripheral (2022)\Season 01\{PERIPHERAL}"),
    ] {
        assert_eq!(
            server_layout(true, &path),
            Some(
                Path::new("Shows")
                    .join("The Peripheral (2022)")
                    .join("Season 01")
                    .join(PERIPHERAL)
            )
        );
    }
    // No season folders on the server: one from the file name.
    assert_eq!(
        server_layout(true, &format!("/tv/The Peripheral (2022)/{PERIPHERAL}")),
        Some(
            Path::new("Shows")
                .join("The Peripheral (2022)")
                .join("Season 01")
                .join(PERIPHERAL)
        )
    );
    assert_eq!(
        server_layout(
            false,
            "/media/Movies/Arrival (2016)/Arrival (2016) [Bluray-1080p].mkv"
        ),
        Some(
            Path::new("Movies")
                .join("Arrival (2016)")
                .join("Arrival (2016) [Bluray-1080p].mkv")
        )
    );
    // Only a file name (older downloads): the show, or the movie, from it.
    assert_eq!(
        server_layout(true, PERIPHERAL),
        Some(
            Path::new("Shows")
                .join("The Peripheral (2022)")
                .join("Season 01")
                .join(PERIPHERAL)
        )
    );
    assert_eq!(
        server_layout(false, "Arrival (2016) [Bluray-1080p].mkv"),
        Some(
            Path::new("Movies")
                .join("Arrival (2016)")
                .join("Arrival (2016) [Bluray-1080p].mkv")
        )
    );
    // An episode file that names no show: nothing to go by (the titles are used instead).
    assert_eq!(server_layout(true, "Episode 3.mkv"), None);
}

#[test]
fn your_older_downloads_get_the_servers_layout() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    // As queued before: "<item id> - <server file name>", flat, the app's (French) titles.
    let id = m
        .enqueue(DownloadRequest {
            file_name: PERIPHERAL.into(),
            rel_path: None,
            ..episode("7962e2cd68ae5584e91a9460aa7fd2cc")
        })
        .unwrap();
    std::fs::write(path_of(&m, id), b"video").unwrap();

    m.move_to(&tmp.path().join("files"), &|_| {}).unwrap();

    assert_eq!(
        path_of(&m, id),
        tmp.path()
            .join("files")
            .join("Shows")
            .join("The Peripheral (2022)")
            .join("Season 01")
            .join(PERIPHERAL)
    );
}

#[test]
fn long_server_names_are_cut_keeping_the_extension() {
    let long = "A".repeat(300);
    let p = server_layout(
        true,
        &format!("/tv/{long}/Season 01/{long} - S01E02 - x [WEBRip-1080p].mkv"),
    )
    .unwrap();
    for part in p.iter() {
        assert!(part.to_string_lossy().chars().count() <= 120, "{part:?}");
    }
    assert_eq!(p.extension().unwrap(), "mkv");
}

#[test]
fn a_file_that_cannot_move_stays_and_the_others_go() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    let stuck = m.enqueue(movie("a", "Arrival", 2016)).unwrap();
    let fine = m.enqueue(movie("b", "Brazil", 1985)).unwrap();
    std::fs::write(path_of(&m, stuck), b"stuck").unwrap();
    std::fs::write(path_of(&m, fine), b"ok").unwrap();
    let before = path_of(&m, stuck);
    // A file where its new folder must go: that one can't move.
    let to = tmp.path().join("new");
    std::fs::create_dir_all(to.join("Movies")).unwrap();
    std::fs::write(to.join("Movies").join("Arrival (2016)"), b"in the way").unwrap();
    let end = m.move_to(&to, &|_| {}).unwrap();
    assert_eq!((end.files_done, end.files_failed), (1, 1));
    assert!(path_of(&m, fine).starts_with(&to));
    assert_eq!(path_of(&m, stuck), before);
    assert_eq!(std::fs::read(before).unwrap(), b"stuck");
}
