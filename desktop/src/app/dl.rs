// SPDX-License-Identifier: AGPL-3.0-or-later
//! Downloads, the person's choices: the download window (an episode, a season, the whole show
//! or the next episodes, and when they delete themselves, as on Android), the download folder
//! (Movies, Shows/<Show>/Season NN inside, like the server) and moving the downloads there.

use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use alwywatch_core::{DeleteRule, Download, DownloadState, ImageKind, ItemKind, MoveProgress};
use i18n::{tr, trn};
use slint::{Image, Model, ModelRc, SharedString, VecModel};

use super::{APP, App, EPISODE_PX, POSTER_PX, Route, failed_reason};
use crate::{Card, DownloadRow, Rail};

/// What the download window is about.
#[derive(Clone, Default)]
pub(super) struct Sheet {
    account: String,
    /// The movie or episode it opened on (none: a show's page).
    item: Option<String>,
    series: Option<String>,
    series_title: String,
    season: Option<String>,
    /// The keep choices offered, in the window's order.
    rules: Vec<DeleteRule>,
    /// Editing settings instead of downloading: one download's keep policy, or a show's.
    policy: Option<Policy>,
}

#[derive(Clone)]
enum Policy {
    Download(i64),
    /// The show's key (series id, or "title:<name>" for older downloads).
    Show(String),
}

#[derive(Default)]
pub(super) struct DlUi {
    sheet: Option<Sheet>,
    /// A folder chosen, waiting for "move them there?".
    folder: Option<PathBuf>,
    /// Shows the move's progress while it runs.
    timer: Option<slint::Timer>,
    /// The show whose downloads are open: its key (series id, or "title:<name>" for older
    /// downloads that only know their title) and its title.
    pub(super) show: Option<(String, String)>,
    /// What the Shows and Movies rows were last built from (rebuilt only when it changes).
    rails: String,
    /// Pictures already asked for (by item), so a missing one isn't asked every second.
    pub(super) asked: HashSet<String>,
    /// The servers don't answer: the home shows only what is downloaded.
    pub(super) offline: bool,
    /// Downloads mode, switched by the sidebar's Downloads (remembered, as on Android).
    pub(super) mode: bool,
    /// Checking again while offline.
    retry: Option<slint::Timer>,
}

/// A downloaded episode's show: (key, title). Older downloads have no show metadata: their
/// title tells ("Show · S1 · E2 · Episode").
fn show_of(d: &Download) -> Option<(String, String)> {
    if let Some(e) = d.episode.as_ref().filter(|e| !e.series_id.is_empty()) {
        return Some((e.series_id.clone(), e.series_title.clone()));
    }
    let parts: Vec<&str> = d.title.split(" · ").collect();
    (parts.len() >= 3 && parts[1].starts_with('S'))
        .then(|| (format!("title:{}", parts[0]), parts[0].to_owned()))
}

/// (season, episode), from the metadata or the title.
fn season_episode(d: &Download) -> (u32, u32) {
    if let Some(e) = &d.episode {
        return (e.season_number.unwrap_or(0), e.episode_number.unwrap_or(0));
    }
    let parts: Vec<&str> = d.title.split(" · ").collect();
    let n = |i: usize| {
        parts
            .get(i)
            .and_then(|p| p.get(1..))
            .and_then(|p| p.parse().ok())
            .unwrap_or(0)
    };
    (n(1), n(2))
}

/// What a download line says about its state (and whether it is a problem, in red).
fn status(d: &Download) -> (String, bool) {
    let size = match d.total {
        Some(t) if d.state != DownloadState::Completed => {
            tr!("{done} / {total}", done = gb(d.downloaded), total = gb(t))
        }
        _ => gb(d.downloaded.max(d.total.unwrap_or(0))),
    };
    let (text, problem) = match d.state {
        DownloadState::Queued => (tr!("Queued · {size}", size = size), false),
        DownloadState::Running => (tr!("Downloading · {size}", size = size), false),
        DownloadState::Paused => (tr!("Paused · {size}", size = size), false),
        DownloadState::PausedNoSpace => (
            tr!("Paused: disk full. Free some space, then resume."),
            true,
        ),
        DownloadState::Waiting => (tr!("Waiting for the network · {size}", size = size), false),
        DownloadState::Failed => (
            tr!(
                "Failed: {error}",
                error = d
                    .error
                    .as_deref()
                    .map(|e| failed_reason(e).unwrap_or_else(|| e.to_owned()))
                    .unwrap_or_default()
            ),
            true,
        ),
        DownloadState::Completed => (size, false),
    };
    // When it goes, as chosen in the download window.
    match deletes_label(d.delete_rule) {
        Some(rule) if !problem => (format!("{text} · {rule}"), problem),
        _ => (text, problem),
    }
}

/// "Deletes them once watched", for the "next episodes" line of a show.
fn deletes_them(r: DeleteRule) -> String {
    match r {
        DeleteRule::Never => tr!("Keep"),
        DeleteRule::WhenWatched => tr!("Deletes them once watched"),
        DeleteRule::DaysAfterWatched { days } => trn!(
            "Deletes them {n} day after watching",
            "Deletes them {n} days after watching",
            days
        ),
        DeleteRule::AfterDays { days } => trn!(
            "Deletes them after {n} day",
            "Deletes them after {n} days",
            days
        ),
    }
}

/// The keep choices, as on Android; a rule set elsewhere that isn't one of them is added.
fn presets(also: DeleteRule) -> Vec<DeleteRule> {
    let mut v = vec![
        DeleteRule::Never,
        DeleteRule::WhenWatched,
        DeleteRule::DaysAfterWatched { days: 1 },
        DeleteRule::DaysAfterWatched { days: 7 },
        DeleteRule::AfterDays { days: 7 },
        DeleteRule::AfterDays { days: 30 },
    ];
    if !v.contains(&also) {
        v.push(also);
    }
    v
}

pub(super) fn rule_label(r: DeleteRule) -> String {
    match r {
        DeleteRule::Never => tr!("Keep forever"),
        DeleteRule::WhenWatched => tr!("Once watched"),
        DeleteRule::DaysAfterWatched { days } => {
            trn!("{n} day after watching", "{n} days after watching", days)
        }
        DeleteRule::AfterDays { days } => trn!("After {n} day", "After {n} days", days),
    }
}

/// On a download's line: when it goes (nothing when kept).
pub(super) fn deletes_label(r: DeleteRule) -> Option<String> {
    match r {
        DeleteRule::Never => None,
        DeleteRule::WhenWatched => Some(tr!("deletes once watched")),
        DeleteRule::DaysAfterWatched { days } => Some(trn!(
            "deletes {n} day after watching",
            "deletes {n} days after watching",
            days
        )),
        DeleteRule::AfterDays { days } => Some(trn!(
            "deletes after {n} day",
            "deletes after {n} days",
            days
        )),
    }
}

fn gb(b: u64) -> String {
    tr!(
        "{size} GB",
        size = crate::localtime::decimal(b as f64 / 1e9, 1)
    )
}

impl App {
    // ----- the download window ----------------------------------------------------------------

    /// From a movie's or an episode's Download button.
    pub(super) fn download(self: &Rc<Self>, id: String) {
        let Some(account) = self.account_of(&id) else {
            return;
        };
        let item = self.state.borrow().items.get(&id).cloned();
        let episode = item
            .as_ref()
            .filter(|i| i.kind == ItemKind::Episode && i.series_id.is_some());
        let title = item.as_ref().map(|i| i.title.clone()).unwrap_or_default();
        match episode {
            Some(e) => self.open_sheet(
                Sheet {
                    account,
                    item: Some(id),
                    series: e.series_id.clone(),
                    series_title: e.series_title.clone().unwrap_or_default(),
                    season: e.season_id.clone(),
                    rules: vec![],
                    policy: None,
                },
                "episode",
                &title,
            ),
            None => self.open_sheet(
                Sheet {
                    account,
                    item: Some(id),
                    ..Default::default()
                },
                "item",
                &title,
            ),
        }
    }

    /// From a show's page.
    pub(super) fn series_download_menu(self: &Rc<Self>) {
        let ui = self.ui();
        let d = ui.get_detail();
        let series = d.id.to_string();
        let Some(account) = self.account_of(&series) else {
            return;
        };
        let season = self.state.borrow().season.clone();
        let choice = if season.is_some() { "season" } else { "next" };
        self.open_sheet(
            Sheet {
                account,
                item: None,
                series: Some(series),
                series_title: d.title.to_string(),
                season,
                rules: vec![],
                policy: None,
            },
            choice,
            &d.title,
        );
    }

    fn open_sheet(self: &Rc<Self>, mut s: Sheet, choice: &str, title: &str) {
        let ui = self.ui();
        let auto = s
            .series
            .as_ref()
            .and_then(|series| {
                self.core
                    .auto_download_of(s.account.clone(), series.clone())
            })
            .filter(|a| a.count > 0);
        let default = self.core.default_delete_rule();
        // An auto download's own choices when it is on, else the usual ones; keeping the next
        // episodes lets the watched ones go.
        let (count, rule) = match (&auto, choice) {
            (Some(a), _) => (a.count, a.rule),
            (None, "next") if default == DeleteRule::Never => (3, DeleteRule::WhenWatched),
            _ => (3, default),
        };
        s.rules = presets(rule);
        let season_title = match (&s.season, s.item.is_some()) {
            (Some(_), true) => {
                // An episode: its season's number.
                let n = s.item.as_ref().and_then(|i| {
                    self.state
                        .borrow()
                        .items
                        .get(i)
                        .and_then(|i| i.season_number)
                });
                n.map(|n| tr!("Season {n}", n = n))
                    .unwrap_or_else(|| tr!("This season"))
            }
            (Some(_), false) => {
                use slint::Model;
                ui.get_seasons()
                    .iter()
                    .find(|x| x.selected)
                    .map(|x| x.title.to_string())
                    .unwrap_or_else(|| tr!("This season"))
            }
            _ => String::new(),
        };
        ui.set_dl_sheet_title(SharedString::from(if s.series_title.is_empty() {
            title.to_owned()
        } else {
            s.series_title.clone()
        }));
        ui.set_dl_sheet_series(s.series.is_some());
        ui.set_dl_sheet_has_episode(s.item.is_some() && s.series.is_some());
        ui.set_dl_sheet_season(season_title.into());
        ui.set_dl_sheet_auto(
            auto.map(|a| {
                trn!(
                    "Keeps the next {n} episode",
                    "Keeps the next {n} episodes",
                    a.count
                )
            })
            .unwrap_or_default()
            .into(),
        );
        ui.set_dl_choice(choice.into());
        ui.set_dl_count(count as i32);
        ui.set_dl_rule(s.rules.iter().position(|r| *r == rule).unwrap_or(0) as i32);
        ui.set_dl_rules(ModelRc::new(VecModel::from(
            s.rules
                .iter()
                .map(|r| SharedString::from(rule_label(*r)))
                .collect::<Vec<_>>(),
        )));
        ui.set_dl_sheet_policy(s.policy.is_some());
        ui.set_dl_sheet_can_delete(false);
        ui.set_dl_sheet_delete_armed(false);
        self.state.borrow_mut().dl.sheet = Some(s);
        ui.set_dl_sheet_shown(true);
    }

    /// A download's settings (its line's button): when it deletes itself.
    pub(super) fn dl_edit(self: &Rc<Self>, id: i32) {
        let Some(d) = self
            .core
            .downloads()
            .unwrap_or_default()
            .into_iter()
            .find(|d| d.id == i64::from(id))
        else {
            return;
        };
        let rule = d.delete_rule;
        let title = d.title.clone();
        self.open_policy(
            Sheet {
                account: d.account_id,
                item: Some(d.item_id),
                rules: presets(rule),
                policy: Some(Policy::Download(d.id)),
                ..Default::default()
            },
            "item",
            0,
            rule,
            &title,
        );
    }

    /// The open show's download settings: its next episodes kept downloaded, and when its
    /// episodes delete themselves (the ones already here included).
    pub(super) fn dl_show_settings(self: &Rc<Self>) {
        let Some((key, title)) = self.state.borrow().dl.show.clone() else {
            return;
        };
        let eps: Vec<Download> = self
            .core
            .downloads()
            .unwrap_or_default()
            .into_iter()
            .filter(|d| show_of(d).is_some_and(|(k, _)| k == key))
            .collect();
        let account = eps
            .first()
            .map(|d| d.account_id.clone())
            .or_else(|| self.account())
            .unwrap_or_default();
        let series = (!key.starts_with("title:")).then(|| key.clone());
        let auto = series
            .as_ref()
            .and_then(|s| self.core.auto_download_of(account.clone(), s.clone()))
            .filter(|a| a.count > 0);
        let rule = auto
            .as_ref()
            .map(|a| a.rule)
            .or_else(|| eps.first().map(|d| d.delete_rule))
            .unwrap_or_else(|| self.core.default_delete_rule());
        let count = auto.as_ref().map_or(0, |a| a.count);
        // Older downloads without the show's id: only when they go.
        let choice = if series.is_some() { "next" } else { "item" };
        self.open_policy(
            Sheet {
                account,
                series,
                series_title: title.clone(),
                rules: presets(rule),
                policy: Some(Policy::Show(key)),
                ..Default::default()
            },
            choice,
            count,
            rule,
            &title,
        );
    }

    fn open_policy(
        self: &Rc<Self>,
        s: Sheet,
        choice: &str,
        count: u32,
        rule: DeleteRule,
        title: &str,
    ) {
        let ui = self.ui();
        ui.set_dl_sheet_title(title.into());
        ui.set_dl_sheet_series(false);
        ui.set_dl_sheet_has_episode(false);
        ui.set_dl_sheet_season(SharedString::new());
        ui.set_dl_sheet_auto(SharedString::new());
        ui.set_dl_choice(choice.into());
        ui.set_dl_count(count as i32);
        ui.set_dl_rule(s.rules.iter().position(|r| *r == rule).unwrap_or(0) as i32);
        ui.set_dl_rules(ModelRc::new(VecModel::from(
            s.rules
                .iter()
                .map(|r| SharedString::from(rule_label(*r)))
                .collect::<Vec<_>>(),
        )));
        ui.set_dl_sheet_policy(true);
        ui.set_dl_sheet_can_delete(matches!(s.policy, Some(Policy::Download(_))));
        ui.set_dl_sheet_delete_armed(false);
        self.state.borrow_mut().dl.sheet = Some(s);
        ui.set_dl_sheet_shown(true);
    }

    /// Saves what the settings window says.
    fn save_policy(self: &Rc<Self>, s: Sheet, policy: Policy, count: u32, rule: DeleteRule) {
        match policy {
            Policy::Download(id) => {
                if let Err(e) = self.core.set_download_rule(id, rule) {
                    self.set_error(Some(e));
                }
                self.refresh_downloads();
            }
            Policy::Show(key) => {
                // The episodes already here follow the new rule too.
                for d in self.core.downloads().unwrap_or_default() {
                    if show_of(&d).is_some_and(|(k, _)| k == key) {
                        let _ = self.core.set_download_rule(d.id, rule);
                    }
                }
                let Some(series) = s.series else {
                    return self.refresh_downloads();
                };
                let (core, this) = (self.core.clone(), Rc::downgrade(self));
                slint::spawn_local(async move {
                    let r = core
                        .set_auto_download(s.account, series, s.series_title, count, rule)
                        .await;
                    let Some(t) = this.upgrade() else { return };
                    match r {
                        Ok(n) if n > 0 => t.kick_downloads(),
                        Ok(_) => {}
                        Err(e) => t.set_error(Some(e)),
                    }
                    t.refresh_downloads();
                })
                .ok();
            }
        }
    }

    pub(super) fn dl_sheet_go(self: &Rc<Self>) {
        let ui = self.ui();
        ui.set_dl_sheet_shown(false);
        let Some(mut s) = self.state.borrow_mut().dl.sheet.take() else {
            return;
        };
        let choice = ui.get_dl_choice().to_string();
        let count = ui.get_dl_count().max(0) as u32;
        let rule = s
            .rules
            .get(ui.get_dl_rule().max(0) as usize)
            .copied()
            .unwrap_or_default();
        if let Some(policy) = s.policy.take() {
            return self.save_policy(s, policy, count, rule);
        }
        let (core, this) = (self.core.clone(), Rc::downgrade(self));
        slint::spawn_local(async move {
            let account = s.account.clone();
            let r = match (choice.as_str(), &s.item, &s.series, &s.season) {
                ("item" | "episode", Some(item), _, _) => core
                    .download_item(account, item.clone(), Some(rule))
                    .await
                    .map(|_| 1),
                ("season", _, Some(series), Some(season)) => {
                    core.download_season(account, series.clone(), season.clone(), Some(rule))
                        .await
                }
                ("show", _, Some(series), _) => {
                    core.download_series(account, series.clone(), Some(rule))
                        .await
                }
                ("next", _, Some(series), _) => {
                    core.set_auto_download(
                        account,
                        series.clone(),
                        s.series_title.clone(),
                        count,
                        rule,
                    )
                    .await
                }
                _ => Ok(0),
            };
            let Some(t) = this.upgrade() else { return };
            match r {
                Ok(n) if n > 0 => {
                    t.kick_downloads();
                    t.navigate(Route::Downloads);
                }
                // Everything was there already ("next" episodes all downloaded).
                Ok(_) => t.navigate(Route::Downloads),
                Err(e) => t.set_error(Some(e)),
            }
        })
        .ok();
    }

    pub(super) fn dl_sheet_stop_auto(self: &Rc<Self>) {
        let ui = self.ui();
        ui.set_dl_sheet_shown(false);
        let Some(s) = self.state.borrow_mut().dl.sheet.take() else {
            return;
        };
        let Some(series) = s.series else { return };
        let (core, this) = (self.core.clone(), Rc::downgrade(self));
        slint::spawn_local(async move {
            let r = core
                .set_auto_download(s.account, series, s.series_title, 0, DeleteRule::Never)
                .await;
            if let (Some(t), Err(e)) = (this.upgrade(), r) {
                t.set_error(Some(e));
            }
        })
        .ok();
    }

    // ----- settings: folder and default rule --------------------------------------------------

    pub(super) fn load_download_settings(&self) {
        let ui = self.ui();
        ui.set_download_dir(self.core.downloads_dir().into());
        ui.set_delete_rule_label(rule_label(self.core.default_delete_rule()).into());
    }

    /// The choice menu's lines for the default rule: (index, label, current).
    pub(super) fn delete_rule_choices(&self) -> Vec<(String, String, bool)> {
        let now = self.core.default_delete_rule();
        presets(now)
            .into_iter()
            .enumerate()
            .map(|(i, r)| (i.to_string(), rule_label(r), r == now))
            .collect()
    }

    pub(super) fn delete_rule_pick(&self, id: &str) {
        let now = self.core.default_delete_rule();
        if let Some(r) = id
            .parse::<usize>()
            .ok()
            .and_then(|i| presets(now).get(i).copied())
            && let Err(e) = self.core.set_default_delete_rule(r)
        {
            self.set_error(Some(e));
        }
        self.load_download_settings();
    }

    /// Settings → Downloads → Change folder…: the system's folder picker (off the UI thread).
    pub(super) fn download_folder_change(&self) {
        let start = PathBuf::from(self.core.downloads_dir());
        let _ = std::thread::Builder::new()
            .name("folder-dialog".into())
            .spawn(move || {
                let picked = rfd::FileDialog::new()
                    .set_title(tr!("Choose the download folder"))
                    .set_directory(&start)
                    .pick_folder();
                let _ = slint::invoke_from_event_loop(move || {
                    if let (Some(t), Some(dir)) = (APP.with(|a| a.borrow().upgrade()), picked) {
                        t.folder_chosen(dir);
                    }
                });
            });
    }

    fn folder_chosen(self: &Rc<Self>, dir: PathBuf) {
        if dir.as_os_str() == self.core.downloads_dir().as_str() {
            return;
        }
        // What there is to move: files on the disk.
        let files: Vec<u64> = self
            .core
            .downloads()
            .unwrap_or_default()
            .iter()
            .filter_map(|d| {
                let p = PathBuf::from(&d.file_path);
                let part = PathBuf::from(format!("{}.part", d.file_path));
                std::fs::metadata(&p)
                    .or_else(|_| std::fs::metadata(&part))
                    .ok()
                    .map(|m| m.len())
            })
            .collect();
        if files.is_empty() {
            return self.set_folder(dir);
        }
        let ui = self.ui();
        ui.set_folder_ask(
            trn!(
                "Move your {n} download ({size}) to {folder}?",
                "Move your {n} downloads ({size}) to {folder}?",
                files.len() as u32,
                size = gb(files.iter().sum()),
                folder = dir.to_string_lossy()
            )
            .into(),
        );
        self.state.borrow_mut().dl.folder = Some(dir);
    }

    fn set_folder(&self, dir: PathBuf) {
        let ui = self.ui();
        match self
            .core
            .set_downloads_dir(dir.to_string_lossy().into_owned())
        {
            Ok(()) => ui.set_download_move_status(
                tr!("New downloads go to this folder. The others stay where they are.").into(),
            ),
            Err(e) => ui.set_download_move_status(
                tr!("Couldn't use this folder: {error}", error = e.to_string()).into(),
            ),
        }
        self.load_download_settings();
    }

    pub(super) fn folder_answer(self: &Rc<Self>, answer: &str) {
        self.ui().set_folder_ask(SharedString::new());
        let Some(dir) = self.state.borrow_mut().dl.folder.take() else {
            return;
        };
        match answer {
            "move" => self.move_downloads(dir),
            "new" => self.set_folder(dir),
            _ => {}
        }
    }

    /// Settings → Downloads → Organise existing downloads: into Movies and Shows, where they are.
    pub(super) fn download_tidy(self: &Rc<Self>) {
        self.move_downloads(PathBuf::from(self.core.downloads_dir()));
    }

    fn move_downloads(self: &Rc<Self>, dir: PathBuf) {
        let ui = self.ui();
        ui.set_download_moving(true);
        ui.set_download_move_status(tr!("Getting ready…").into());
        // The progress, four times a second while it moves.
        let timer = slint::Timer::default();
        let w = Rc::downgrade(self);
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(250),
            move || {
                let Some(t) = w.upgrade() else { return };
                if let Some(p) = t.core.downloads_move_progress()
                    && p.files_total > 0
                {
                    t.ui().set_download_move_status(Self::move_text(p).into());
                }
            },
        );
        self.state.borrow_mut().dl.timer = Some(timer);
        let (core, this) = (self.core.clone(), Rc::downgrade(self));
        slint::spawn_local(async move {
            let r = core
                .move_downloads(dir.to_string_lossy().into_owned())
                .await;
            let Some(t) = this.upgrade() else { return };
            t.state.borrow_mut().dl.timer = None;
            let ui = t.ui();
            ui.set_download_moving(false);
            ui.set_download_move_status(
                match r {
                    Ok(p) if p.files_total == 0 => tr!("Everything is already in place."),
                    Ok(p) if p.files_failed > 0 => format!(
                        "{} {}",
                        trn!(
                            "Done: {n} download moved.",
                            "Done: {n} downloads moved.",
                            p.files_done
                        ),
                        trn!(
                            "{n} couldn't move (playing, or in use by another app): it stayed where it was.",
                            "{n} couldn't move (playing, or in use by another app): they stayed where they were.",
                            p.files_failed
                        )
                    ),
                    Ok(p) => trn!(
                        "Done: {n} download moved.",
                        "Done: {n} downloads moved.",
                        p.files_done
                    ),
                    Err(e) => tr!(
                        "Couldn't move everything: {error}. What was moved stays moved, the rest stays where it was.",
                        error = e.to_string()
                    ),
                }
                .into(),
            );
            t.load_download_settings();
            t.refresh_downloads();
            // Downloads stopped for the move go on (from the new place).
            t.kick_downloads();
        })
        .ok();
    }

    fn move_text(p: MoveProgress) -> String {
        tr!(
            "Moving {done} of {total} · {copied} of {size}",
            done = (p.files_done + p.files_failed + 1).min(p.files_total),
            total = p.files_total,
            copied = gb(p.bytes_done),
            size = gb(p.bytes_total)
        )
    }
}

// ----- the Downloads page (as on Android) ------------------------------------------------------

impl App {
    /// The Downloads page, every second while shown: what is downloading, the shows and the
    /// movies (or one show's episodes, by season).
    pub(super) fn refresh_downloads(self: &Rc<Self>) {
        let all = self.core.downloads().unwrap_or_default();
        let ui = self.ui();
        ui.set_dl_any(!all.is_empty());
        let active: Vec<DownloadRow> = all
            .iter()
            .filter(|d| d.state != DownloadState::Completed)
            .map(|d| self.dl_row(d, None))
            .collect();
        self.set_dl_rows(ui.get_downloads(), active, |m| ui.set_downloads(m));
        self.refresh_rails(&all);
        let movies: Vec<DownloadRow> = all
            .iter()
            .filter(|d| d.state == DownloadState::Completed && show_of(d).is_none())
            .map(|d| self.dl_row(d, None))
            .collect();
        self.set_dl_rows(ui.get_dl_movie_rows(), movies, |m| ui.set_dl_movie_rows(m));
        self.update_dl_labels(&all);
        let open = self.state.borrow().dl.show.clone();
        if let Some((key, title)) = open {
            self.refresh_show(&all, &key, &title);
        }
    }

    /// "12.4 GB on this device", and "Downloading 2 · 45% · manage" while something downloads.
    pub(super) fn update_dl_labels(&self, all: &[Download]) {
        let ui = self.ui();
        let size: u64 = all.iter().map(|d| d.downloaded).sum();
        ui.set_dl_size_label(
            tr!(
                "{size} GB on this device",
                size = crate::localtime::decimal(size as f64 / 1e9, 1)
            )
            .into(),
        );
        let running: Vec<&Download> = all
            .iter()
            .filter(|d| d.state != DownloadState::Completed)
            .collect();
        let total: u64 = running.iter().filter_map(|d| d.total).sum();
        let done: u64 = running.iter().map(|d| d.downloaded).sum();
        ui.set_dl_progress_label(
            match (running.len(), total) {
                (0, _) => String::new(),
                (n, 0) => tr!("Downloading {count} · manage", count = n),
                (n, t) => tr!(
                    "Downloading {count} · {percent}% · manage",
                    count = n,
                    percent = done * 100 / t
                ),
            }
            .into(),
        );
    }

    fn dl_row(&self, d: &Download, label: Option<String>) -> DownloadRow {
        let (status, problem) = status(d);
        // "Show · S1 · E2 · Episode": the show, then the episode on its own line.
        let (title, line2) = match label {
            Some(l) => (l, String::new()),
            None => {
                let parts: Vec<&str> = d.title.split(" · ").collect();
                if parts.len() >= 3 {
                    (parts[0].to_owned(), parts[1..].join(" · "))
                } else {
                    (d.title.clone(), String::new())
                }
            }
        };
        DownloadRow {
            id: d.id as i32,
            account: d.account_id.clone().into(),
            item: d.item_id.clone().into(),
            title: title.into(),
            line2: line2.into(),
            status: status.into(),
            progress: d
                .total
                .filter(|t| *t > 0)
                .map(|t| d.downloaded as f32 / t as f32)
                .unwrap_or(0.0),
            completed: d.state == DownloadState::Completed,
            active: matches!(
                d.state,
                DownloadState::Running | DownloadState::Queued | DownloadState::Waiting
            ),
            image: Image::default(),
            watched: d.watched_at.is_some(),
            header: SharedString::new(),
            problem,
        }
    }

    /// Updates rows in place (the buttons under the pointer stay: a new list each second
    /// rebuilt them, losing clicks mid-press), keeping the pictures already there.
    fn set_dl_rows(
        self: &Rc<Self>,
        model: ModelRc<DownloadRow>,
        mut rows: Vec<DownloadRow>,
        set: impl Fn(ModelRc<DownloadRow>),
    ) {
        // The list on screen (made the first time): the pictures arriving later go there.
        let on_screen = model
            .as_any()
            .downcast_ref::<VecModel<DownloadRow>>()
            .is_some();
        let model = if on_screen {
            model
        } else {
            let m = ModelRc::new(VecModel::<DownloadRow>::default());
            set(m.clone());
            m
        };
        let Some(vm) = model.as_any().downcast_ref::<VecModel<DownloadRow>>() else {
            return;
        };
        for (i, r) in rows.iter_mut().enumerate() {
            if let Some(old) = vm.row_data(i).filter(|o| o.id == r.id) {
                r.image = old.image;
            }
        }
        if vm.row_count() == rows.len() {
            for (i, r) in rows.iter().enumerate() {
                if vm.row_data(i).as_ref() != Some(r) {
                    vm.set_row_data(i, r.clone());
                }
            }
        } else {
            vm.set_vec(rows.clone());
        }
        // Their pictures (an episode's still, a movie's), from the cache of what was browsed.
        for (i, r) in rows.iter().enumerate() {
            if r.image.size().width > 0 {
                continue;
            }
            let (account, item) = (r.account.to_string(), r.item.to_string());
            if !self
                .state
                .borrow_mut()
                .dl
                .asked
                .insert(format!("{i}|{item}"))
            {
                continue;
            }
            let (m, id) = (model.clone(), r.id);
            self.with_item(account, item, move |t, it| {
                t.load_image(&it, ImageKind::Thumb, EPISODE_PX, move |_, img| {
                    if let Some(vm) = m.as_any().downcast_ref::<VecModel<DownloadRow>>()
                        && let Some(mut row) = vm.row_data(i)
                        && row.id == id
                    {
                        row.image = img;
                        vm.set_row_data(i, row);
                    }
                });
            });
        }
    }

    /// A downloaded title's details: kept with the download, else (older downloads, online)
    /// asked of its server once and kept from then on.
    fn with_item(
        self: &Rc<Self>,
        account: String,
        item: String,
        then: impl FnOnce(&Rc<Self>, alwywatch_core::Item) + 'static,
    ) {
        if item.starts_with("title:") {
            return;
        }
        if let Some(it) = self
            .core
            .cached_item(account.clone(), item.clone())
            .ok()
            .flatten()
            .map(|r| r.item)
        {
            self.own_ids(std::iter::once(&it.id), &account);
            return then(self, it);
        }
        let (core, this) = (self.core.clone(), Rc::downgrade(self));
        slint::spawn_local(async move {
            let Ok(r) = core.refresh_item(account.clone(), item, false).await else {
                return;
            };
            if let Some(t) = this.upgrade() {
                t.own_ids(std::iter::once(&r.item.id), &account);
                then(&t, r.item);
            }
        })
        .ok();
    }

    /// The Shows row, rebuilt when what it holds changes.
    fn refresh_rails(self: &Rc<Self>, all: &[Download]) {
        let done: Vec<&Download> = all
            .iter()
            .filter(|d| d.state == DownloadState::Completed)
            .collect();
        // Shows in the order of their latest download (the list is newest first).
        let mut shows: Vec<((String, String), String, u32)> = Vec::new();
        for d in &done {
            if let Some(key) = show_of(d) {
                match shows.iter_mut().find(|s| s.0 == key) {
                    Some(s) => s.2 += 1,
                    None => shows.push((key, d.account_id.clone(), 1)),
                }
            }
        }
        let sig = format!(
            "{:?}",
            shows.iter().map(|s| (&s.0.0, s.2)).collect::<Vec<_>>()
        );
        if self.state.borrow().dl.rails == sig {
            return;
        }
        self.state.borrow_mut().dl.rails = sig;
        let ui = self.ui();
        let rail = |title: String, cards: Vec<Card>| {
            let model = Rc::new(VecModel::from(cards));
            (
                Rail {
                    title: title.into(),
                    items: ModelRc::from(model.clone()),
                    landscape: false,
                    see_all: SharedString::new(),
                    subtitle: SharedString::new(),
                    ..Default::default()
                },
                model,
            )
        };
        let card = |id: String, title: String, subtitle: String, played: bool| Card {
            id: id.into(),
            title: title.into(),
            subtitle: subtitle.into(),
            image: Image::default(),
            progress: 0.0,
            played,
            server: SharedString::new(),
        };
        let (r, model) = rail(
            tr!("Shows"),
            shows
                .iter()
                .map(|((key, title), _, n)| {
                    card(
                        key.clone(),
                        title.clone(),
                        trn!("{n} episode", "{n} episodes", *n),
                        false,
                    )
                })
                .collect(),
        );
        ui.set_dl_shows(r);
        for (row, ((key, _), account, _)) in shows.iter().enumerate() {
            self.poster(account, key, model.clone(), row);
        }
    }

    /// A card's poster.
    fn poster(self: &Rc<Self>, account: &str, item: &str, model: Rc<VecModel<Card>>, row: usize) {
        self.with_item(account.to_owned(), item.to_owned(), move |t, it| {
            t.load_image(&it, ImageKind::Primary, POSTER_PX, move |_, img| {
                if let Some(mut c) = model.row_data(row) {
                    c.image = img;
                    model.set_row_data(row, c);
                }
            });
        });
    }

    fn refresh_show(self: &Rc<Self>, all: &[Download], key: &str, title: &str) {
        let mut eps: Vec<&Download> = all
            .iter()
            .filter(|d| show_of(d).is_some_and(|(k, t)| k == key || t == title))
            .collect();
        eps.sort_by_key(|d| season_episode(d));
        let ui = self.ui();
        ui.set_dl_show_subtitle(trn!("{n} downloaded", "{n} downloaded", eps.len() as u32).into());
        let account = eps
            .first()
            .map(|d| d.account_id.clone())
            .or_else(|| self.account())
            .unwrap_or_default();
        let series = (!key.starts_with("title:")).then(|| key.to_owned());
        ui.set_dl_show_can_open(series.is_some());
        let auto = series
            .as_ref()
            .and_then(|s| self.core.auto_download_of(account.clone(), s.clone()))
            .filter(|a| a.count > 0);
        ui.set_dl_show_auto(
            auto.as_ref()
                .map(|a| {
                    trn!(
                        "Keeps the next {n} episode",
                        "Keeps the next {n} episodes",
                        a.count
                    )
                })
                .unwrap_or_else(|| tr!("New episodes aren't downloaded by themselves"))
                .into(),
        );
        // When they go: the "next episodes" rule, else the episodes' own.
        let rule = auto
            .map(|a| a.rule)
            .or_else(|| eps.first().map(|d| d.delete_rule))
            .unwrap_or_default();
        ui.set_dl_show_auto_rule(deletes_them(rule).into());
        let mut last = None;
        let rows: Vec<DownloadRow> = eps
            .iter()
            .map(|d| {
                let (season, episode) = season_episode(d);
                let own = d.title.rsplit(" · ").next().unwrap_or(&d.title).to_owned();
                let mut row = self.dl_row(
                    d,
                    Some(tr!("E{number} · {title}", number = episode, title = own)),
                );
                if last != Some(season) {
                    last = Some(season);
                    row.header = if season == 0 {
                        tr!("Episodes")
                    } else {
                        tr!("Season {number}", number = season)
                    }
                    .into();
                }
                row
            })
            .collect();
        self.set_dl_rows(ui.get_dl_show_rows(), rows, |m| ui.set_dl_show_rows(m));
    }

    pub(super) fn dl_open_show(self: &Rc<Self>, key: String) {
        let all = self.core.downloads().unwrap_or_default();
        let Some((_, title)) = all.iter().filter_map(show_of).find(|(k, _)| *k == key) else {
            return;
        };
        let ui = self.ui();
        ui.set_dl_armed(-1);
        ui.set_dl_show_title(title.clone().into());
        // A fresh list: the rows of another show must not lend it their pictures.
        ui.set_dl_show_rows(ModelRc::new(VecModel::<DownloadRow>::default()));
        self.state.borrow_mut().dl.asked.clear();
        self.state.borrow_mut().dl.show = Some((key.clone(), title.clone()));
        self.refresh_show(&all, &key, &title);
    }

    pub(super) fn dl_show_close(&self) {
        self.state.borrow_mut().dl.show = None;
        let ui = self.ui();
        ui.set_dl_armed(-1);
        ui.set_dl_show_title(SharedString::new());
    }

    /// "Open the show": its page, on the server the episodes came from.
    pub(super) fn dl_show_open(self: &Rc<Self>) {
        let Some((key, _)) = self.state.borrow().dl.show.clone() else {
            return;
        };
        if key.starts_with("title:") {
            return;
        }
        let account = self
            .core
            .downloads()
            .unwrap_or_default()
            .into_iter()
            .find(|d| show_of(d).is_some_and(|(k, _)| k == key))
            .map(|d| d.account_id);
        if let Some(account) = account {
            self.own_ids(std::iter::once(&key), &account);
        }
        self.navigate(Route::Detail(key));
    }
}

// ----- offline (as on Android) -----------------------------------------------------------------

impl App {
    /// The name the server card uses: the server of the current account.
    fn server_name(&self) -> String {
        let current = self.account();
        self.core
            .accounts()
            .unwrap_or_default()
            .into_iter()
            .find(|a| Some(&a.id) == current.as_ref())
            .map(|a| a.server_name)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| tr!("your server"))
    }
    /// The home's answer: `reached` when a server answered. Unreachable, the home shows what is
    /// downloaded, says why, and checks again every half minute.
    pub(super) fn reach_done(self: &Rc<Self>, reached: bool, why: Option<String>) {
        let ui = self.ui();
        let was = self.state.borrow().dl.offline;

        if reached {
            self.state.borrow_mut().dl.offline = false;
            ui.set_downloads_mode(self.downloads_only());
            self.state.borrow_mut().dl.retry = None;
            ui.set_reach_title(SharedString::new());
            ui.set_reach_detail(SharedString::new());
            ui.set_reach_failed(false);
            return;
        }
        self.state.borrow_mut().dl.offline = true;
        ui.set_downloads_mode(true);
        self.update_dl_labels(&self.core.downloads().unwrap_or_default());
        ui.set_reach_failed(true);
        ui.set_reach_title(tr!("Can't reach {server}", server = self.server_name()).into());
        ui.set_reach_detail(why.unwrap_or_else(|| tr!("You're offline.")).into());
        if !was {
            let timer = slint::Timer::default();
            let w = Rc::downgrade(self);
            timer.start(
                slint::TimerMode::Repeated,
                Duration::from_secs(30),
                move || {
                    if let Some(t) = w.upgrade()
                        && t.ui().get_page() == crate::Page::Home
                    {
                        t.load_home();
                    }
                },
            );
            self.state.borrow_mut().dl.retry = Some(timer);
        }
    }

    /// Retry: the card stays until the server answers (nothing shown while checking).
    pub(super) fn reach_retry(self: &Rc<Self>) {
        self.load_home();
    }

    /// The same home with only what is downloaded (as Android's downloads mode): in-progress
    /// and next episodes that are here, downloaded movies and shows in their library's row.
    pub(super) fn offline_home(&self, mut home: alwywatch_core::Home) -> alwywatch_core::Home {
        use alwywatch_core::{Item, LibraryKind};
        let done: Vec<Download> = self
            .core
            .downloads()
            .unwrap_or_default()
            .into_iter()
            .filter(|d| d.state == DownloadState::Completed)
            .collect();
        let here: HashSet<&str> = done.iter().map(|d| d.item_id.as_str()).collect();
        home.continue_watching
            .retain(|i| here.contains(i.id.as_str()));
        home.resume.retain(|i| here.contains(i.id.as_str()));
        home.next_up.retain(|i| here.contains(i.id.as_str()));
        let cached = |account: &str, id: &str| {
            self.core
                .cached_item(account.to_owned(), id.to_owned())
                .ok()
                .flatten()
                .map(|r| r.item)
        };
        let (mut movies, mut shows): (Vec<Item>, Vec<Item>) = (Vec::new(), Vec::new());
        for d in &done {
            let item = cached(&d.account_id, &d.item_id);
            if let Some(i) = &item {
                self.own_ids(std::iter::once(&i.id), &d.account_id);
            }
            let series = d
                .episode
                .as_ref()
                .map(|e| (e.series_id.clone(), e.series_title.clone()))
                .or_else(|| {
                    let i = item.as_ref()?;
                    Some((
                        i.series_id.clone()?,
                        i.series_title.clone().unwrap_or_default(),
                    ))
                });
            match (series, item) {
                (Some((sid, title)), ep) if !sid.is_empty() => {
                    if shows.iter().any(|s| s.id == sid) {
                        continue;
                    }
                    // The show itself when it was browsed, else made from its episode (its
                    // show's poster).
                    let show = cached(&d.account_id, &sid).or_else(|| {
                        let mut s = ep?;
                        s.id = sid.clone();
                        s.kind = ItemKind::Series;
                        s.title = title;
                        s.series_id = None;
                        s.season_id = None;
                        s.images.retain(|r| r.kind == ImageKind::SeriesPrimary);
                        for r in &mut s.images {
                            r.kind = ImageKind::Primary;
                        }
                        Some(s)
                    });
                    if let Some(s) = show {
                        self.own_ids(std::iter::once(&s.id), &d.account_id);
                        shows.push(s);
                    }
                }
                (_, Some(i)) if i.kind == ItemKind::Movie => movies.push(i),
                _ => {}
            }
        }
        // One library per kind gets them (downloads don't know their library).
        let mut used: Vec<LibraryKind> = Vec::new();
        for rail in &mut home.latest {
            let kind = rail.library.kind;
            rail.notes.clear();
            rail.items = if used.contains(&kind) {
                vec![]
            } else {
                used.push(kind);
                match kind {
                    LibraryKind::Movies => movies.clone(),
                    LibraryKind::Shows => shows.clone(),
                    LibraryKind::Other => vec![],
                }
            };
        }
        home
    }
}

// ----- downloads mode (as on Android) ----------------------------------------------------------

/// Android's key: the same choice on every app of this device's profile.
const MODE_KEY: &str = "ui.downloads_mode";

impl App {
    /// The home shows only what is downloaded: switched on, or the servers don't answer.
    pub(super) fn downloads_only(&self) -> bool {
        let dl = &self.state.borrow().dl;
        dl.mode || dl.offline
    }

    pub(super) fn load_downloads_mode(&self) {
        let on = self
            .core
            .get_setting(MODE_KEY.into())
            .ok()
            .flatten()
            .as_deref()
            == Some("1");
        self.state.borrow_mut().dl.mode = on;
        self.ui().set_downloads_mode(self.downloads_only());
        self.ui().set_downloads_mode_chosen(on);
    }

    /// The sidebar's Downloads: the home with only what is downloaded, or back to everything.
    pub(super) fn downloads_mode_toggle(self: &Rc<Self>) {
        let on = !self.state.borrow().dl.mode;
        self.state.borrow_mut().dl.mode = on;
        let _ = self
            .core
            .set_setting(MODE_KEY.into(), if on { "1" } else { "0" }.into());
        self.ui().set_downloads_mode(self.downloads_only());
        self.ui().set_downloads_mode_chosen(on);
        if on {
            self.update_dl_labels(&self.core.downloads().unwrap_or_default());
        }
        self.navigate(Route::Home);
    }
}

// ----- a title's download (its page's button) --------------------------------------------------

impl App {
    /// The settings window's Delete (confirmed): this profile no longer wants the download (the
    /// file goes when no other profile does).
    pub(super) fn dl_sheet_delete(self: &Rc<Self>) {
        let ui = self.ui();
        ui.set_dl_sheet_shown(false);
        ui.set_dl_sheet_delete_armed(false);
        let Some(s) = self.state.borrow_mut().dl.sheet.take() else {
            return;
        };
        if let Some(Policy::Download(id)) = s.policy
            && let Err(e) = self.core.remove_download(id)
        {
            self.set_error(Some(e));
        }
        self.refresh_downloads();
        self.update_detail_download();
    }

    /// The title page's download button: what state its download is in ("" when none).
    pub(super) fn update_detail_download(&self) {
        let ui = self.ui();
        let id = ui.get_detail().id.to_string();
        let account = self.account_of(&id);
        let dl = self
            .core
            .downloads()
            .unwrap_or_default()
            .into_iter()
            .filter(|d| d.item_id == id)
            // The one from this title's server first.
            .max_by_key(|d| Some(&d.account_id) == account.as_ref());
        let pct = |d: &Download| {
            d.total
                .filter(|t| *t > 0)
                .map(|t| format!("{}%", d.downloaded * 100 / t))
                .unwrap_or_else(|| gb(d.downloaded))
        };
        let label = dl.as_ref().map(|d| match d.state {
            DownloadState::Completed => tr!(
                "Downloaded · {progress}",
                progress = gb(d.total.unwrap_or(d.downloaded).max(d.downloaded))
            ),
            DownloadState::Paused | DownloadState::PausedNoSpace => {
                tr!("Paused · {progress}", progress = pct(d))
            }
            DownloadState::Waiting => tr!("Waiting for network"),
            DownloadState::Failed => tr!("Download failed"),
            DownloadState::Queued if d.downloaded == 0 => tr!("Starting…"),
            _ => tr!("Downloading {progress}", progress = pct(d)),
        });
        ui.set_detail_dl_label(label.unwrap_or_default().into());
        ui.set_detail_dl_id(dl.map_or(-1, |d| d.id as i32));
    }

    /// The server card's "Go to downloads": downloads mode on (as the sidebar's Downloads).
    pub(super) fn reach_downloads(self: &Rc<Self>) {
        if !self.state.borrow().dl.mode {
            self.downloads_mode_toggle();
        }
    }
}
