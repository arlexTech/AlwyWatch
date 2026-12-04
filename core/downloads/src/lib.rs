// SPDX-License-Identifier: AGPL-3.0-or-later
//! Resumable downloads of original media files.
//!
//! Each download writes to `<name>.part` and persists its offset in SQLite after every fsync
//! (every 4 MiB and on pause). A resume:
//! 1. truncates the `.part` file to the last persisted offset (anything after it may not have
//!    reached the disk before a crash),
//! 2. sends `Range: bytes=<offset>-` with `If-Range: <ETag or Last-Modified>`,
//! 3. on `206` checks `Content-Range` starts at the offset and appends; on `200` the server says
//!    the file changed (or ignores ranges), so it restarts from zero.
//!
//! Transient failures (network loss, 5xx, 429) retry with capped exponential backoff and jitter.
//! A full disk pauses the download as [`DownloadState::PausedNoSpace`] and keeps the `.part`
//! file, so freeing space and resuming continues where it stopped.

#[cfg(feature = "uniffi")]
uniffi::setup_scaffolding!();

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use net::reqwest::{Client, StatusCode, header};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

const SYNC_EVERY: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
pub enum DownloadState {
    Queued,
    Running,
    Paused,
    /// Stopped because the disk is full; the `.part` file is kept.
    PausedNoSpace,
    /// Retries exhausted on network/server errors: resumes automatically when the network is
    /// back (the platform reruns the queue), keeps its `.part` file.
    Waiting,
    Failed,
    Completed,
}

impl DownloadState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::PausedNoSpace => "no_space",
            Self::Waiting => "waiting",
            Self::Failed => "failed",
            Self::Completed => "completed",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "running" => Self::Running,
            "paused" => Self::Paused,
            "no_space" => Self::PausedNoSpace,
            "waiting" => Self::Waiting,
            "failed" => Self::Failed,
            "completed" => Self::Completed,
            _ => Self::Queued,
        }
    }
}

/// When a finished download deletes itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
pub enum DeleteRule {
    /// Kept until the user deletes it.
    #[default]
    Never,
    /// `days` after the download finished, watched or not.
    AfterDays { days: u32 },
    /// As soon as it has been watched.
    WhenWatched,
    /// `days` after it was watched.
    DaysAfterWatched { days: u32 },
}

impl DeleteRule {
    /// Whether a download finished at `completed_at` (and watched at `watched_at`) is due.
    pub fn due(self, now: i64, completed_at: Option<i64>, watched_at: Option<i64>) -> bool {
        const DAY: i64 = 86_400;
        match self {
            Self::Never => false,
            Self::AfterDays { days } => {
                completed_at.is_some_and(|t| now >= t + i64::from(days) * DAY)
            }
            Self::WhenWatched => watched_at.is_some(),
            Self::DaysAfterWatched { days } => {
                watched_at.is_some_and(|t| now >= t + i64::from(days) * DAY)
            }
        }
    }
}

/// Where an episode belongs, to group downloads by show and season.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct EpisodeOf {
    pub series_id: String,
    pub series_title: String,
    pub season_number: Option<u32>,
    pub episode_number: Option<u32>,
}

/// What to fetch. Auth headers are stored with the download so it can resume after a restart;
/// the database lives in the app's private storage, like the rest of the cache.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadRequest {
    pub account_id: String,
    pub item_id: String,
    pub title: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub file_name: String,
    pub expected_size: Option<u64>,
    pub episode: Option<EpisodeOf>,
    pub delete_rule: DeleteRule,
    /// The profile asking for it (several profiles of a device can share one download).
    pub owner: String,
    /// Where it goes in the download folder (see [`nice_path`]); None: the server's file name.
    pub rel_path: Option<String>,
}

/// Where a download goes, following the server's own folders and file name (`server_path`: the
/// file's path on the server, `/` or `\`): `Shows/<the show's folder>/<the season's folder>/
/// <file>` for an episode, `Movies/<the movie's folder>/<file>` for the rest. A show without
/// season folders gets "Season 01" from the file name ("… - S01E02 - …"); a path that is only a
/// file name (older downloads) takes the show from it too.
pub fn server_layout(episode: bool, server_path: &str) -> Option<PathBuf> {
    let parts: Vec<&str> = server_path
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();
    let (file, dirs) = parts.split_last()?;
    let file = fit(&sanitize(file), 120);
    if episode {
        let (show, season) = match dirs {
            [.., show, season] if is_season_folder(season) => {
                (Some((*show).to_owned()), Some((*season).to_owned()))
            }
            [.., show] if !is_season_folder(show) => (Some((*show).to_owned()), None),
            _ => (None, None),
        };
        let show = show.or_else(|| show_in_file_name(&file))?;
        let season = season.or_else(|| episode_code(&file).map(|(s, _)| format!("Season {s:02}")));
        let mut p = PathBuf::from("Shows").join(fit(&sanitize(&show), 80));
        if let Some(s) = season {
            p.push(fit(&sanitize(&s), 80));
        }
        Some(p.join(file))
    } else {
        let folder = match dirs.last() {
            Some(d) => (*d).to_owned(),
            // Only the file: its name without the extension and the quality tags.
            None => {
                let stem = Path::new(&file)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                stem.split(" [").next().unwrap_or(&stem).trim().to_owned()
            }
        };
        Some(
            PathBuf::from("Movies")
                .join(fit(&sanitize(&folder), 80))
                .join(file),
        )
    }
}

/// `name` cut to `max` characters (Windows' path length limit, with a deep download folder),
/// its extension kept.
fn fit(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        return name.to_owned();
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && e.len() <= 5 => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    let keep = max.saturating_sub(ext.chars().count());
    let cut: String = stem.chars().take(keep).collect();
    format!("{}{ext}", cut.trim_end())
}

/// "Season 1", "Saison 02", "Staffel 3", "Temporada 1", "S01", "Specials".
fn is_season_folder(name: &str) -> bool {
    let l = name.trim().to_lowercase();
    [
        "season",
        "saison",
        "staffel",
        "temporada",
        "stagione",
        "seizoen",
    ]
    .iter()
    .any(|w| l.starts_with(w))
        || l == "specials"
        || (l.len() > 1 && l.starts_with('s') && l[1..].chars().all(|c| c.is_ascii_digit()))
}

/// (season, episode) of "… S01E02 …" (any case).
fn episode_code(file: &str) -> Option<(u32, u32)> {
    let b = file.as_bytes();
    (0..b.len()).find_map(|i| {
        if !b[i].eq_ignore_ascii_case(&b's') || (i > 0 && b[i - 1].is_ascii_alphanumeric()) {
            return None;
        }
        let digits = |from: usize| {
            let n = b[from..].iter().take_while(|c| c.is_ascii_digit()).count();
            (n > 0).then(|| (file[from..from + n].parse::<u32>().ok(), from + n))
        };
        let (season, at) = digits(i + 1)?;
        if !b.get(at)?.eq_ignore_ascii_case(&b'e') {
            return None;
        }
        let (episode, _) = digits(at + 1)?;
        Some((season?, episode?))
    })
}

/// The show in "The Peripheral (2022) - S01E02 - Empathy Bonus.mkv".
fn show_in_file_name(file: &str) -> Option<String> {
    let b = file.as_bytes();
    let at = (0..b.len()).find(|&i| {
        b[i..].starts_with(b" - ")
            && b.get(i + 3).is_some_and(|c| c.eq_ignore_ascii_case(&b's'))
            && b.get(i + 4).is_some_and(u8::is_ascii_digit)
            && episode_code(&file[i + 3..]).is_some()
    })?;
    let show = file[..at].trim();
    (!show.is_empty()).then(|| show.to_owned())
}

/// Where a download goes in the download folder, named like media libraries do:
/// `Shows/<Show>/Season 01/<Show> - S01E02 - <Episode>.mkv` for an episode,
/// `Movies/<Title> (<Year>)/<Title> (<Year>).mkv` for the rest. `ext` without its dot.
pub fn nice_path(
    episode: Option<&EpisodeOf>,
    title: &str,
    year: Option<i32>,
    ext: &str,
) -> PathBuf {
    // Short enough for Windows' path length limit with a deep download folder.
    let part = |s: &str| {
        // "Show : Subtitle" and "Show: Subtitle" both read "Show - Subtitle".
        let s = s.replace(':', " -");
        let s = sanitize(&s.split_whitespace().collect::<Vec<_>>().join(" "));
        match s.char_indices().nth(80) {
            Some((i, _)) => s[..i].trim_end().to_owned(),
            None => s,
        }
    };
    let file = |name: String| {
        if ext.is_empty() {
            name
        } else {
            format!("{name}.{ext}")
        }
    };
    match episode {
        Some(e) if !e.series_title.is_empty() => {
            let show = part(&e.series_title);
            let mut p = PathBuf::from("Shows").join(&show);
            let code = match (e.season_number, e.episode_number) {
                (Some(s), Some(n)) => {
                    p.push(format!("Season {s:02}"));
                    format!("S{s:02}E{n:02}")
                }
                (Some(s), None) => {
                    p.push(format!("Season {s:02}"));
                    format!("S{s:02}")
                }
                _ => String::new(),
            };
            let name = [show.as_str(), code.as_str(), &part(title)]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" - ");
            p.join(file(name))
        }
        _ => {
            let name = match year {
                Some(y) => format!("{} ({y})", part(title)),
                None => part(title),
            };
            PathBuf::from("Movies").join(&name).join(file(name))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct Download {
    pub id: i64,
    pub account_id: String,
    pub item_id: String,
    pub title: String,
    pub file_path: String,
    pub state: DownloadState,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub error: Option<String>,
    pub created_at: i64,
    pub episode: Option<EpisodeOf>,
    pub delete_rule: DeleteRule,
    pub completed_at: Option<i64>,
    pub watched_at: Option<i64>,
    /// Profiles that want it: everyone can watch it, the file goes when none is left.
    pub owners: Vec<String>,
}

/// Errors of the manager. `Display` is English, with the technical detail, for debugging;
/// what the person reads is [`Error::user_message`] (and, for a stored download, its
/// [`Download::error`]), in the selected language.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("download not found")]
    NotFound,
    #[error("disk full")]
    NoSpace,
    #[error("paused")]
    Paused,
    #[error("server refused the download (HTTP {0})")]
    Refused(u16),
    /// Retried: why, for the person, then the detail.
    #[error("{1}")]
    Transient(Reason, String),
    #[error("{1}")]
    Fatal(Reason, String),
}

/// Why a download stopped, as the person is told. Stored as [`Reason::code`] and worded when
/// read, so a change of language rewords it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// Lost connection, timeout, answer cut short.
    Network,
    /// The server failed for now (5xx, 429, 408).
    Server(u16),
    /// The server refused for good (4xx): signed out, not allowed, gone.
    Refused(u16),
    /// The server's answer made no sense (a 206 without a usable range).
    BadAnswer,
    /// The file changed on the server or could not be resumed: it starts over.
    Restart,
    NoSpace,
    /// Writing the file failed for another reason than space.
    Storage,
    /// The app's own database.
    App,
}

impl Reason {
    /// The stored form: stable, never shown.
    pub fn code(self) -> String {
        match self {
            Reason::Network => "network".into(),
            Reason::Server(s) => format!("server:{s}"),
            Reason::Refused(s) => format!("refused:{s}"),
            Reason::BadAnswer => "bad-answer".into(),
            Reason::Restart => "restart".into(),
            Reason::NoSpace => "no-space".into(),
            Reason::Storage => "storage".into(),
            Reason::App => "app".into(),
        }
    }

    /// Reads a stored code back; older rows hold English text, matched as well as can be
    /// (anything unknown was a network problem).
    pub fn from_code(code: &str) -> Reason {
        let status = |s: &str| s.parse::<u16>().ok();
        if let Some((kind, s)) = code.split_once(':')
            && let Some(s) = status(s)
        {
            match kind {
                "server" => return Reason::Server(s),
                "refused" => return Reason::Refused(s),
                _ => {}
            }
        }
        match code {
            "network" => Reason::Network,
            "bad-answer" => Reason::BadAnswer,
            "restart" => Reason::Restart,
            "no-space" | "disk full" => Reason::NoSpace,
            "storage" => Reason::Storage,
            "app" => Reason::App,
            legacy => {
                let http = legacy
                    .split("HTTP ")
                    .nth(1)
                    .and_then(|r| status(r.get(..3)?));
                match http {
                    Some(s) if legacy.contains("refused") => Reason::Refused(s),
                    Some(s) => Reason::Server(s),
                    None if legacy.starts_with("database") => Reason::App,
                    None => Reason::Network,
                }
            }
        }
    }

    /// In the selected language. Statuses stay as "HTTP <status>" (apps read them back).
    pub fn text(self) -> String {
        use i18n::tr;
        match self {
            Reason::Network => tr!("Network problem"),
            Reason::Server(status) => {
                tr!("The server had a problem (HTTP {status})", status = status)
            }
            Reason::Refused(status) => tr!(
                "The server refused the download (HTTP {status})",
                status = status
            ),
            Reason::BadAnswer => tr!("The server sent an answer this app can't read"),
            Reason::Restart => tr!("The file changed on the server: starting over"),
            Reason::NoSpace => tr!("Storage full"),
            Reason::Storage => tr!("Couldn't write the file on this device"),
            Reason::App => tr!("Something went wrong in the app"),
        }
    }
}

impl Error {
    /// The reason to tell the person (none for a pause or a missing download).
    pub fn reason(&self) -> Option<Reason> {
        match self {
            Error::NotFound | Error::Paused => None,
            Error::NoSpace => Some(Reason::NoSpace),
            Error::Refused(s) => Some(Reason::Refused(*s)),
            Error::Transient(r, _) | Error::Fatal(r, _) => Some(*r),
        }
    }

    /// What to show the person, in the selected language.
    pub fn user_message(&self) -> String {
        match self {
            Error::NotFound => i18n::tr!("This download is no longer on this device."),
            Error::Paused => i18n::tr!("Paused"),
            e => e.reason().map(Reason::text).unwrap_or_default(),
        }
    }

    fn code(&self) -> String {
        self.reason().map(Reason::code).unwrap_or_default()
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Fatal(Reason::App, format!("database: {e}"))
    }
}

fn io_err(e: io::Error) -> Error {
    if is_disk_full(&e) {
        Error::NoSpace
    } else {
        Error::Fatal(Reason::Storage, e.to_string())
    }
}

/// ENOSPC / EDQUOT on Unix, ERROR_DISK_FULL / ERROR_HANDLE_DISK_FULL on Windows.
pub fn is_disk_full(e: &io::Error) -> bool {
    if matches!(
        e.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
    ) {
        return true;
    }
    match e.raw_os_error() {
        #[cfg(unix)]
        Some(28) | Some(122) => true,
        #[cfg(windows)]
        Some(112) | Some(39) => true,
        _ => false,
    }
}

/// Where downloaded bytes go. A trait so tests can simulate a full disk or a slow device.
pub trait Sink: Send {
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()>;
    /// Makes everything written so far durable.
    fn sync(&mut self) -> io::Result<()>;
}

pub struct FileSink(pub std::fs::File);

impl Sink for FileSink {
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        io::Write::write_all(&mut self.0, buf)
    }
    fn sync(&mut self) -> io::Result<()> {
        self.0.sync_data()
    }
}

pub type SinkFactory = dyn Fn(&Path) -> io::Result<Box<dyn Sink>> + Send + Sync;

/// Retry schedule for transient failures.
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    pub base: Duration,
    pub max: Duration,
    /// Consecutive failures before giving up (the user can resume a failed download).
    pub max_attempts: u32,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            base: Duration::from_secs(1),
            max: Duration::from_secs(300),
            max_attempts: 12,
        }
    }
}

impl RetryPolicy {
    /// Exponential backoff with +/-25% jitter (jitter from the clock, no RNG dependency).
    pub fn delay(&self, attempt: u32) -> Duration {
        let exp = self.base.saturating_mul(1u32 << attempt.min(16));
        let d = exp.min(self.max);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let jitter = (nanos % 500) as f64 / 1000.0 - 0.25; // [-0.25, 0.25)
        d.mul_f64(1.0 + jitter)
    }
}

/// Progress of moving the downloads to another folder ([`Downloads::move_to`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct MoveProgress {
    pub files_done: u32,
    pub files_total: u32,
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// Files that couldn't move (open in a player, say): they stay where they were.
    pub files_failed: u32,
}

pub struct Downloads {
    db: Mutex<Connection>,
    /// Where new downloads go: the person's choice (kept in the database, shared by every
    /// profile like the downloads), else the platform's default.
    dir: Mutex<PathBuf>,
    /// Downloads are being moved to another folder: none may start meanwhile.
    moving: AtomicBool,
    http: Client,
    retry: RetryPolicy,
    sink: Box<SinkFactory>,
    /// Live byte counts of running downloads (the DB is only updated on fsync).
    live: Mutex<HashMap<i64, u64>>,
    /// Pause flags of running downloads.
    stop: Mutex<HashMap<i64, Arc<AtomicBool>>>,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Keeps a file name safe on every platform (no separators, no reserved characters).
pub fn sanitize(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_control() || r#"<>:"/\|?*"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let s = s.trim().trim_matches('.').to_owned();
    if s.is_empty() { "download".into() } else { s }
}

struct Row {
    url: String,
    headers: Vec<(String, String)>,
    path: PathBuf,
    offset: u64,
    total: Option<u64>,
    validator: Option<String>,
    state: DownloadState,
}

impl Downloads {
    pub fn open(db_path: &Path, dir: &Path, http: Client) -> Result<Self> {
        Self::with_options(
            db_path,
            dir,
            http,
            RetryPolicy::default(),
            Box::new(|p: &Path| {
                let f = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(p)?;
                Ok(Box::new(FileSink(f)) as Box<dyn Sink>)
            }),
        )
    }

    pub fn with_options(
        db_path: &Path,
        dir: &Path,
        http: Client,
        retry: RetryPolicy,
        sink: Box<SinkFactory>,
    ) -> Result<Self> {
        std::fs::create_dir_all(dir).map_err(io_err)?;
        if let Some(p) = db_path.parent() {
            std::fs::create_dir_all(p).map_err(io_err)?;
        }
        let db = Connection::open(db_path)?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS downloads (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                account_id TEXT NOT NULL,
                item_id TEXT NOT NULL,
                title TEXT NOT NULL,
                url TEXT NOT NULL,
                headers TEXT NOT NULL,
                path TEXT NOT NULL,
                offset INTEGER NOT NULL DEFAULT 0,
                total INTEGER,
                validator TEXT,
                state TEXT NOT NULL,
                error TEXT,
                created_at INTEGER NOT NULL,
                UNIQUE(account_id, item_id)
             );",
        )?;
        // Columns added after the first release: add them to older databases.
        for column in [
            "series_id TEXT",
            "series_title TEXT",
            "season_number INTEGER",
            "episode_number INTEGER",
            "delete_rule TEXT",
            "completed_at INTEGER",
            "watched_at INTEGER",
            "owners TEXT",
            "rel_path TEXT",
        ] {
            match db.execute(&format!("ALTER TABLE downloads ADD COLUMN {column}"), []) {
                Ok(_) => {}
                Err(e) if e.to_string().contains("duplicate column") => {}
                Err(e) => return Err(e.into()),
            }
        }
        // A crash while running leaves 'running' rows: they are simply resumable.
        db.execute(
            "UPDATE downloads SET state = 'queued' WHERE state = 'running'",
            [],
        )?;
        db.execute(
            "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
            [],
        )?;
        // The folder the person chose, when it is there (a disk unplugged: the default
        // meanwhile, the choice stays).
        let chosen: Option<String> = db
            .query_row("SELECT value FROM meta WHERE key = 'dir'", [], |r| r.get(0))
            .optional()?;
        let dir = chosen
            .map(PathBuf::from)
            .filter(|d| std::fs::create_dir_all(d).is_ok())
            .unwrap_or_else(|| dir.to_owned());
        Ok(Self {
            db: Mutex::new(db),
            dir: Mutex::new(dir),
            moving: AtomicBool::new(false),
            http,
            retry,
            sink,
            live: Mutex::new(HashMap::new()),
            stop: Mutex::new(HashMap::new()),
        })
    }

    /// Adds a download (or returns the existing one for the same item). Does not start it.
    pub fn enqueue(&self, req: DownloadRequest) -> Result<i64> {
        let db = lock(&self.db);
        if let Some((id, owners)) = db
            .query_row(
                "SELECT id, owners FROM downloads WHERE account_id = ?1 AND item_id = ?2",
                params![req.account_id, req.item_id],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?)),
            )
            .optional()?
        {
            // Already there (maybe for another profile): this profile wants it too.
            let mut owners = parse_owners(owners);
            if !owners.contains(&req.owner) {
                owners.push(req.owner.clone());
                db.execute(
                    "UPDATE downloads SET owners = ?2 WHERE id = ?1",
                    params![id, serde_json::to_string(&owners).unwrap_or_default()],
                )?;
            }
            return Ok(id);
        }
        // A readable place ("Shows/…/Season 01/…"), else "<item id> - <file name>"; the same
        // title from two servers gets " (2)".
        let rel = req.rel_path.clone().unwrap_or_else(|| {
            sanitize(&format!("{} - {}", sanitize(&req.item_id), req.file_name))
        });
        let path = free_path(&db, &self.dir().join(&rel));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(io_err)?;
        }
        let ep = req.episode.as_ref();
        db.execute(
            "INSERT INTO downloads(account_id, item_id, title, url, headers, path, total, state, created_at,
                                   series_id, series_title, season_number, episode_number, delete_rule, owners,
                                   rel_path)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'queued', ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                req.account_id,
                req.item_id,
                req.title,
                req.url,
                serde_json::to_string(&req.headers).unwrap_or_default(),
                path.to_string_lossy(),
                req.expected_size.map(|s| s as i64),
                now(),
                ep.map(|e| e.series_id.as_str()),
                ep.map(|e| e.series_title.as_str()),
                ep.and_then(|e| e.season_number),
                ep.and_then(|e| e.episode_number),
                serde_json::to_string(&req.delete_rule).unwrap_or_default(),
                serde_json::to_string(&[&req.owner]).unwrap_or_default(),
                req.rel_path,
            ],
        )?;
        Ok(db.last_insert_rowid())
    }

    pub fn list(&self) -> Result<Vec<Download>> {
        let db = lock(&self.db);
        let mut stmt = db.prepare(
            "SELECT id, account_id, item_id, title, path, state, offset, total, error, created_at,
                    series_id, series_title, season_number, episode_number, delete_rule,
                    completed_at, watched_at, owners
             FROM downloads ORDER BY created_at DESC, id DESC",
        )?;
        let live = lock(&self.live).clone();
        let rows = stmt.query_map([], |r| {
            let id: i64 = r.get(0)?;
            let offset = r.get::<_, i64>(6)? as u64;
            Ok(Download {
                id,
                account_id: r.get(1)?,
                item_id: r.get(2)?,
                title: r.get(3)?,
                file_path: r.get(4)?,
                state: DownloadState::parse(&r.get::<_, String>(5)?),
                downloaded: live.get(&id).copied().unwrap_or(offset).max(offset),
                total: r.get::<_, Option<i64>>(7)?.map(|t| t as u64),
                error: r
                    .get::<_, Option<String>>(8)?
                    .map(|c| Reason::from_code(&c).text()),
                created_at: r.get(9)?,
                episode: r.get::<_, Option<String>>(10)?.map(|series_id| EpisodeOf {
                    series_id,
                    series_title: r
                        .get::<_, Option<String>>(11)
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    season_number: r.get(12).ok().flatten(),
                    episode_number: r.get(13).ok().flatten(),
                }),
                delete_rule: r
                    .get::<_, Option<String>>(14)?
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default(),
                completed_at: r.get(15)?,
                watched_at: r.get(16)?,
                owners: parse_owners(r.get(17)?),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn get(&self, id: i64) -> Result<Download> {
        self.list()?
            .into_iter()
            .find(|d| d.id == id)
            .ok_or(Error::NotFound)
    }

    /// The local file of a completed download, for offline playback.
    pub fn completed_file(&self, account_id: &str, item_id: &str) -> Result<Option<String>> {
        let path: Option<String> = lock(&self.db)
            .query_row(
                "SELECT path FROM downloads WHERE account_id = ?1 AND item_id = ?2 AND state = 'completed'",
                params![account_id, item_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(path.filter(|p| Path::new(p).exists()))
    }

    /// Ids that should run (queued, waiting for the network, or interrupted by a crash).
    pub fn pending(&self) -> Result<Vec<i64>> {
        let db = lock(&self.db);
        let mut stmt = db.prepare(
            "SELECT id FROM downloads WHERE state IN ('queued', 'running', 'waiting') ORDER BY id",
        )?;
        let ids = stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }

    /// Asks a running download to stop at the next chunk; a queued one, or one waiting for
    /// the network, is just marked paused (it would otherwise start again by itself).
    pub fn pause(&self, id: i64) -> Result<()> {
        if let Some(flag) = lock(&self.stop).get(&id) {
            flag.store(true, Ordering::SeqCst);
        }
        self.set_state(id, DownloadState::Paused, None, &["queued", "waiting"])
            .map(|_| ())
    }

    /// Makes a paused/failed/no-space download eligible to run again.
    pub fn resume(&self, id: i64) -> Result<()> {
        self.set_state(
            id,
            DownloadState::Queued,
            None,
            &["paused", "no_space", "failed"],
        )
        .map(|_| ())
    }

    /// Records that an item was watched (offline or not), for the deletion rules. Keeps the
    /// first time: watching again does not push the deadline.
    pub fn mark_watched(&self, account_id: &str, item_id: &str, at: i64) -> Result<()> {
        lock(&self.db).execute(
            "UPDATE downloads SET watched_at = COALESCE(watched_at, ?3)
             WHERE account_id = ?1 AND item_id = ?2",
            params![account_id, item_id, at],
        )?;
        Ok(())
    }

    /// Changes the deletion rule of one download.
    pub fn set_delete_rule(&self, id: i64, rule: DeleteRule) -> Result<()> {
        lock(&self.db).execute(
            "UPDATE downloads SET delete_rule = ?2 WHERE id = ?1",
            params![id, serde_json::to_string(&rule).unwrap_or_default()],
        )?;
        Ok(())
    }

    /// Deletes the finished downloads whose rule says so; returns how many.
    /// Releases `owner`'s finished downloads whose rule says so (the file stays while another
    /// profile wants it); returns how many were released.
    pub fn apply_rules(&self, now: i64, owner: &str) -> Result<u32> {
        let due: Vec<i64> = self
            .list()?
            .into_iter()
            .filter(|d| d.state == DownloadState::Completed && d.owners.iter().any(|o| o == owner))
            .filter(|d| d.delete_rule.due(now, d.completed_at, d.watched_at))
            .map(|d| d.id)
            .collect();
        for id in &due {
            self.release(*id, owner)?;
        }
        Ok(due.len() as u32)
    }

    /// `owner` no longer wants this download; the file is deleted when nobody else does.
    /// Returns true when it was deleted.
    pub fn release(&self, id: i64, owner: &str) -> Result<bool> {
        let owners = {
            let db = lock(&self.db);
            let owners: Option<String> = db
                .query_row("SELECT owners FROM downloads WHERE id = ?1", [id], |r| {
                    r.get(0)
                })
                .optional()?
                .ok_or(Error::NotFound)?;
            let mut owners = parse_owners(owners);
            owners.retain(|o| o != owner);
            if !owners.is_empty() {
                db.execute(
                    "UPDATE downloads SET owners = ?2 WHERE id = ?1",
                    params![id, serde_json::to_string(&owners).unwrap_or_default()],
                )?;
            }
            owners
        };
        if owners.is_empty() {
            self.remove(id)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// A profile goes away: releases all its downloads.
    pub fn release_all(&self, owner: &str) -> Result<()> {
        for d in self.list()? {
            if d.owners.iter().any(|o| o == owner) {
                self.release(d.id, owner)?;
            }
        }
        Ok(())
    }

    /// Where new downloads go.
    pub fn dir(&self) -> PathBuf {
        lock(&self.dir).clone()
    }

    /// New downloads go to `dir` from now on (made if needed, and checked writable); the
    /// existing ones stay where they are (see [`Downloads::move_to`]). Remembered.
    pub fn set_dir(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir).map_err(io_err)?;
        let probe = dir.join(".alwywatch-write-test");
        std::fs::write(&probe, b"").map_err(io_err)?;
        let _ = std::fs::remove_file(&probe);
        lock(&self.db).execute(
            "INSERT INTO meta(key, value) VALUES ('dir', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [dir.to_string_lossy()],
        )?;
        *lock(&self.dir) = dir.to_owned();
        Ok(())
    }

    /// Moves every download's file (finished or not) to `dir`, which also becomes the folder of
    /// new downloads. Blocking: copies when `dir` is on another disk, `progress` after each
    /// step. Running downloads are stopped first and queued again after; none starts meanwhile.
    /// A file is deleted from its old place only once its copy is complete: on an error the
    /// download stays where it was (and the ones already moved stay moved).
    pub fn move_to(&self, dir: &Path, progress: &dyn Fn(MoveProgress)) -> Result<MoveProgress> {
        if self.moving.swap(true, Ordering::SeqCst) {
            return Err(Error::Fatal(
                Reason::App,
                "downloads are already moving".into(),
            ));
        }
        struct Moving<'a>(&'a AtomicBool);
        impl Drop for Moving<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        let _moving = Moving(&self.moving);
        self.set_dir(dir)?;
        // Stop what runs (it ends at its next chunk) and wait for it, up to half a minute.
        let running: Vec<i64> = {
            let stop = lock(&self.stop);
            for flag in stop.values() {
                flag.store(true, Ordering::SeqCst);
            }
            stop.keys().copied().collect()
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !lock(&self.stop).is_empty() {
            if std::time::Instant::now() > deadline {
                return Err(Error::Fatal(
                    Reason::App,
                    "a download did not stop in time".into(),
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        // Each download's readable place in the new folder (older downloads, queued before
        // there were readable names, get one from what they know: no movie year then).
        let rows: Vec<(i64, PathBuf, PathBuf)> = {
            let db = lock(&self.db);
            let mut stmt = db.prepare(
                "SELECT id, path, rel_path, title, series_id, series_title, season_number,
                        episode_number, item_id FROM downloads ORDER BY id",
            )?;
            stmt.query_map([], |r| {
                let path = PathBuf::from(r.get::<_, String>(1)?);
                let rel = match r.get::<_, Option<String>>(2)? {
                    Some(rel) => PathBuf::from(rel),
                    None => {
                        let title: String = r.get(3)?;
                        let episode = r.get::<_, Option<String>>(4)?.map(|series_id| EpisodeOf {
                            series_id,
                            series_title: r
                                .get::<_, Option<String>>(5)
                                .ok()
                                .flatten()
                                .unwrap_or_default(),
                            season_number: r.get(6).ok().flatten(),
                            episode_number: r.get(7).ok().flatten(),
                        });
                        // "Show · S1 · E2 · Episode": the episode's own title is the last part.
                        let own = match &episode {
                            Some(_) => title.rsplit(" · ").next().unwrap_or(&title),
                            None => &title,
                        };
                        let ext = path
                            .extension()
                            .map(|e| e.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        // Its name was "<item id> - <the server's file name>": laid out from that
                        // file name when it tells the show, else from the titles.
                        let item: String = r.get(8)?;
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        let server_name = name
                            .strip_prefix(&format!("{} - ", sanitize(&item)))
                            .unwrap_or(&name);
                        server_layout(episode.is_some(), server_name)
                            .unwrap_or_else(|| nice_path(episode.as_ref(), own, None, &ext))
                    }
                };
                Ok((r.get::<_, i64>(0)?, path, rel))
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        // What there is to move: the finished file or its .part, where it still exists and
        // isn't at its place already.
        let todo: Vec<(i64, PathBuf, PathBuf, bool, u64)> = rows
            .into_iter()
            .filter_map(|(id, path, rel)| {
                let target = dir.join(rel);
                if same_place(&path, &target) {
                    return None;
                }
                let src = [path.clone(), part_path(&path)]
                    .into_iter()
                    .find(|p| p.is_file())?;
                let is_part = src != path;
                let size = std::fs::metadata(&src).map(|m| m.len()).unwrap_or(0);
                Some((id, target, src, is_part, size))
            })
            .collect();
        let mut p = MoveProgress {
            files_total: todo.len() as u32,
            bytes_total: todo.iter().map(|t| t.4).sum(),
            ..Default::default()
        };
        progress(p);
        let result = (|| -> Result<()> {
            for (id, target, src, is_part, size) in &todo {
                let size = *size;
                let target = free_path(&lock(&self.db), target);
                let dst = if *is_part {
                    part_path(&target)
                } else {
                    target.clone()
                };
                let base = p.bytes_done;
                let moved = dst
                    .parent()
                    .map_or(Ok(()), |d| std::fs::create_dir_all(d).map_err(io_err))
                    .and_then(|()| {
                        move_file(src, &dst, &mut |copied| {
                            p.bytes_done = base + copied;
                            progress(p);
                        })
                    });
                match moved {
                    Ok(()) => {}
                    // No room left: the others won't fit either.
                    Err(Error::NoSpace) => return Err(Error::NoSpace),
                    // This one can't move (open in a player, say): it stays, the rest goes.
                    Err(_) => {
                        p.bytes_done = base + size;
                        p.files_failed += 1;
                        progress(p);
                        continue;
                    }
                }
                lock(&self.db).execute(
                    "UPDATE downloads SET path = ?2 WHERE id = ?1",
                    params![id, target.to_string_lossy()],
                )?;
                tidy_empty_folders(src);
                p.bytes_done = base + size;
                p.files_done += 1;
                progress(p);
            }
            Ok(())
        })();
        // What we stopped goes on (from the new place).
        for id in running {
            let _ = self.set_state(id, DownloadState::Queued, None, &["paused"]);
        }
        result.map(|()| p)
    }

    /// Deletes the download and its files.
    pub fn remove(&self, id: i64) -> Result<()> {
        if let Some(flag) = lock(&self.stop).get(&id) {
            flag.store(true, Ordering::SeqCst);
        }
        let path: Option<String> = lock(&self.db)
            .query_row("SELECT path FROM downloads WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        let Some(path) = path else {
            return Err(Error::NotFound);
        };
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(part_path(Path::new(&path)));
        lock(&self.db).execute("DELETE FROM downloads WHERE id = ?1", [id])?;
        Ok(())
    }

    fn set_state(
        &self,
        id: i64,
        state: DownloadState,
        error: Option<&str>,
        only_from: &[&str],
    ) -> Result<bool> {
        let db = lock(&self.db);
        let current: Option<String> = db
            .query_row("SELECT state FROM downloads WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        let Some(current) = current else {
            return Err(Error::NotFound);
        };
        if only_from.is_empty() || only_from.contains(&current.as_str()) {
            db.execute(
                "UPDATE downloads SET state = ?2, error = ?3 WHERE id = ?1",
                params![id, state.as_str(), error],
            )?;
            return Ok(true);
        }
        Ok(false)
    }

    fn row(&self, id: i64) -> Result<Row> {
        lock(&self.db)
            .query_row(
                "SELECT url, headers, path, offset, total, validator, state FROM downloads WHERE id = ?1",
                [id],
                |r| {
                    Ok(Row {
                        url: r.get(0)?,
                        headers: serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_default(),
                        path: PathBuf::from(r.get::<_, String>(2)?),
                        offset: r.get::<_, i64>(3)? as u64,
                        total: r.get::<_, Option<i64>>(4)?.map(|t| t as u64),
                        validator: r.get(5)?,
                        state: DownloadState::parse(&r.get::<_, String>(6)?),
                    })
                },
            )
            .optional()?
            .ok_or(Error::NotFound)
    }

    fn save_progress(
        &self,
        id: i64,
        offset: u64,
        total: Option<u64>,
        validator: Option<&str>,
    ) -> Result<()> {
        lock(&self.db).execute(
            "UPDATE downloads SET offset = ?2, total = COALESCE(?3, total), validator = COALESCE(?4, validator) WHERE id = ?1",
            params![id, offset as i64, total.map(|t| t as i64), validator],
        )?;
        Ok(())
    }

    /// Runs one download to completion, retrying transient failures. Returns its final state.
    pub async fn run(&self, id: i64) -> Result<DownloadState> {
        let flag = Arc::new(AtomicBool::new(false));
        {
            let mut stop = lock(&self.stop);
            // Files are moving to another folder: wait, as for the network (the app runs the
            // queue again once they are there).
            if self.moving.load(Ordering::SeqCst) {
                return Ok(DownloadState::Waiting);
            }
            if stop.contains_key(&id) {
                // Already running here: a second writer would interleave bytes in the .part.
                return Ok(DownloadState::Running);
            }
            stop.insert(id, flag.clone());
        }
        // Only from a runnable state, in one locked step: a pause (or a removal) that landed
        // between the caller listing the queue and now wins.
        let started = self.set_state(
            id,
            DownloadState::Running,
            None,
            &["queued", "waiting", "running"],
        );
        if !matches!(started, Ok(true)) {
            lock(&self.stop).remove(&id);
            return self.row(id).map(|r| r.state);
        }
        // Whatever way the run ends (an early `?` included), this id is no longer running.
        struct Running<'a>(&'a Downloads, i64);
        impl Drop for Running<'_> {
            fn drop(&mut self) {
                lock(&self.0.stop).remove(&self.1);
                lock(&self.0.live).remove(&self.1);
            }
        }
        let running = Running(self, id);
        let mut failures = 0u32;
        let result = loop {
            let before = self.row(id)?.offset;
            let outcome = self.attempt(id, &flag).await;
            // Counted while nothing moves: a long download on a shaky network that keeps
            // advancing between drops must not give up after a dozen of them.
            if matches!(outcome, Err(Error::Transient(..)))
                && self.row(id).map(|r| r.offset > before).unwrap_or(false)
            {
                failures = 0;
            }
            match outcome {
                Ok(()) => break Ok(DownloadState::Completed),
                Err(Error::Paused) => break Ok(DownloadState::Paused),
                Err(Error::NoSpace) => {
                    self.set_state(
                        id,
                        DownloadState::PausedNoSpace,
                        Some(&Reason::NoSpace.code()),
                        &[],
                    )?;
                    break Ok(DownloadState::PausedNoSpace);
                }
                Err(Error::Transient(why, _)) if failures + 1 >= self.retry.max_attempts => {
                    self.set_state(id, DownloadState::Waiting, Some(&why.code()), &[])?;
                    break Ok(DownloadState::Waiting);
                }
                Err(Error::Transient(why, _)) => {
                    let wait = self.retry.delay(failures);
                    failures += 1;
                    lock(&self.db).execute(
                        "UPDATE downloads SET error = ?2 WHERE id = ?1",
                        params![id, why.code()],
                    )?;
                    // Sleep in small steps so a pause is honoured quickly.
                    let deadline = tokio::time::Instant::now() + wait;
                    while tokio::time::Instant::now() < deadline {
                        if flag.load(Ordering::SeqCst) {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(50).min(wait)).await;
                    }
                    if flag.load(Ordering::SeqCst) {
                        break Ok(DownloadState::Paused);
                    }
                }
                Err(e) => {
                    self.set_state(id, DownloadState::Failed, Some(&e.code()), &[])?;
                    break Ok(DownloadState::Failed);
                }
            }
        };
        drop(running);
        if let Ok(DownloadState::Paused) = result {
            // A remove() during the run deletes the row; ignore NotFound then.
            let _ = self.set_state(id, DownloadState::Paused, None, &[]);
        }
        result
    }

    async fn attempt(&self, id: i64, stop: &AtomicBool) -> Result<()> {
        let row = self.row(id)?;
        let part = part_path(&row.path);
        // Never trust bytes past the last fsync'd offset.
        let mut offset = row.offset;
        match std::fs::metadata(&part) {
            Ok(m) if m.len() >= offset => {
                if m.len() > offset {
                    std::fs::OpenOptions::new()
                        .write(true)
                        .open(&part)
                        .and_then(|f| f.set_len(offset))
                        .map_err(io_err)?;
                }
            }
            // .part shorter than recorded: it was altered outside the app, start over.
            Ok(_) => offset = 0,
            Err(_) => offset = 0,
        }
        if offset == 0 {
            let _ = std::fs::remove_file(&part);
        }

        let mut req = self.http.get(&row.url);
        for (k, v) in &row.headers {
            req = req.header(k, v);
        }
        if offset > 0 {
            req = req.header(header::RANGE, format!("bytes={offset}-"));
            if let Some(v) = &row.validator {
                req = req.header(header::IF_RANGE, v);
            }
        }
        let mut res = req
            .send()
            .await
            .map_err(|e| Error::Transient(Reason::Network, e.to_string()))?;
        let status = res.status();
        let validator = res
            .headers()
            .get(header::ETAG)
            .or_else(|| res.headers().get(header::LAST_MODIFIED))
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let total = match status {
            StatusCode::PARTIAL_CONTENT => {
                let (start, total) = res
                    .headers()
                    .get(header::CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(parse_content_range)
                    .ok_or_else(|| {
                        Error::Transient(
                            Reason::BadAnswer,
                            "206 without a valid Content-Range".into(),
                        )
                    })?;
                if start != offset {
                    // Server resumed from somewhere else: start over cleanly.
                    self.save_progress(id, 0, None, None)?;
                    return Err(Error::Transient(
                        Reason::Restart,
                        format!("server resumed at {start}, expected {offset}"),
                    ));
                }
                total
            }
            StatusCode::OK => {
                if offset > 0 {
                    // If-Range mismatch (file changed on the server) or no range support: a
                    // new whole file, whose size and validator replace the old ones even when
                    // missing (an old validator would make every resume restart from zero, an
                    // old size would never be reached).
                    offset = 0;
                    let _ = std::fs::remove_file(&part);
                    lock(&self.db).execute(
                        "UPDATE downloads SET offset = 0, total = ?2, validator = ?3 WHERE id = ?1",
                        params![id, res.content_length().map(|t| t as i64), validator],
                    )?;
                }
                res.content_length()
            }
            StatusCode::RANGE_NOT_SATISFIABLE if row.total == Some(offset) && offset > 0 => {
                return self.finish(id, &row.path, &part);
            }
            StatusCode::RANGE_NOT_SATISFIABLE => {
                self.save_progress(id, 0, None, None)?;
                let _ = std::fs::remove_file(&part);
                return Err(Error::Transient(
                    Reason::Restart,
                    "range not satisfiable, restarting".into(),
                ));
            }
            s if s.is_server_error()
                || s == StatusCode::TOO_MANY_REQUESTS
                || s == StatusCode::REQUEST_TIMEOUT =>
            {
                return Err(Error::Transient(
                    Reason::Server(s.as_u16()),
                    format!("server returned HTTP {}", s.as_u16()),
                ));
            }
            s => return Err(Error::Refused(s.as_u16())),
        };
        // Keep the validator from the first full response; a 206 must match it anyway.
        let keep_validator = if status == StatusCode::OK {
            validator.as_deref()
        } else {
            None
        };
        self.save_progress(id, offset, total, keep_validator)?;

        // Its folder ("Shows/…/Season 01") may have been tidied away since it was queued.
        if let Some(parent) = part.parent() {
            std::fs::create_dir_all(parent).map_err(io_err)?;
        }
        let mut sink = (self.sink)(&part).map_err(io_err)?;
        let mut since_sync = 0u64;
        loop {
            if stop.load(Ordering::SeqCst) {
                sink.sync().map_err(io_err)?;
                self.save_progress(id, offset, None, None)?;
                return Err(Error::Paused);
            }
            let chunk = match res.chunk().await {
                Ok(Some(c)) => c,
                Ok(None) => break,
                Err(e) => {
                    // Keep what reached the disk, then retry from there.
                    if sink.sync().is_ok() {
                        self.save_progress(id, offset, None, None)?;
                    }
                    return Err(Error::Transient(Reason::Network, e.to_string()));
                }
            };
            if let Err(e) = sink.write_all(&chunk) {
                let err = io_err(e);
                // Persist only what is known durable.
                if sink.sync().is_ok() {
                    self.save_progress(id, offset, None, None)?;
                }
                return Err(err);
            }
            offset += chunk.len() as u64;
            since_sync += chunk.len() as u64;
            lock(&self.live).insert(id, offset);
            if since_sync >= SYNC_EVERY {
                sink.sync().map_err(io_err)?;
                self.save_progress(id, offset, None, None)?;
                since_sync = 0;
            }
        }
        sink.sync().map_err(io_err)?;
        self.save_progress(id, offset, None, None)?;
        drop(sink);
        if let Some(t) = total
            && offset != t
        {
            return Err(Error::Transient(
                Reason::Network,
                format!("connection closed at {offset} of {t} bytes"),
            ));
        }
        self.finish(id, &row.path, &part)
    }

    fn finish(&self, id: i64, path: &Path, part: &Path) -> Result<()> {
        std::fs::rename(part, path).map_err(io_err)?;
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        lock(&self.db).execute(
            "UPDATE downloads SET state = 'completed', error = NULL, offset = ?2, total = ?2,
                    completed_at = COALESCE(completed_at, strftime('%s', 'now')) WHERE id = ?1",
            params![id, size as i64],
        )?;
        Ok(())
    }
}

/// The profile that existed before profiles: owns downloads made before they were tracked.
pub const DEFAULT_OWNER: &str = "default";

fn parse_owners(v: Option<String>) -> Vec<String> {
    v.and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| vec![DEFAULT_OWNER.to_owned()])
}

/// Whether two file paths name the same place (however their folders are written).
fn same_place(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    let dir = |p: &Path| p.parent().and_then(|d| d.canonicalize().ok());
    a.file_name() == b.file_name() && dir(a).is_some() && dir(a) == dir(b)
}

/// After a file left `from`: removes the folders of the readable layout ("Season 01", the
/// show's, the movie's) it left empty, up to "Shows"/"Movies" included. Never anything else
/// (a flat older download leaves its folder alone).
fn tidy_empty_folders(from: &Path) {
    let layout = |p: &Path| {
        p.ancestors().skip(1).any(|a| {
            matches!(
                a.file_name().and_then(|n| n.to_str()),
                Some("Shows" | "Movies")
            )
        })
    };
    if !layout(from) {
        return;
    }
    // Up to "Shows"/"Movies" themselves, kept (they may be a folder the person chose).
    let mut dir = from.parent();
    while let Some(d) = dir {
        let top = matches!(
            d.file_name().and_then(|n| n.to_str()),
            Some("Shows" | "Movies")
        );
        if top || std::fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

/// `path`, or "name (2).ext", "name (3).ext"… when a file (or its `.part`) or another
/// download already has it.
fn free_path(db: &Connection, path: &Path) -> PathBuf {
    let used = |p: &Path| {
        db.query_row(
            "SELECT 1 FROM downloads WHERE path = ?1",
            [p.to_string_lossy()],
            |_| Ok(()),
        )
        .optional()
        .ok()
        .flatten()
        .is_some()
    };
    let taken = |p: &Path| p.exists() || part_path(p).exists() || used(p);
    if !taken(path) {
        return path.to_owned();
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (2..)
        .map(|n| path.with_file_name(format!("{stem} ({n}){ext}")))
        .find(|p| !taken(p))
        .unwrap_or_else(|| path.to_owned())
}

/// Moves a file: renamed on the same disk, else copied (`copied` after each chunk, with the
/// bytes so far) and deleted only once the copy is complete and on the disk. A failed copy
/// is removed, the original kept.
fn move_file(src: &Path, dst: &Path, copied: &mut dyn FnMut(u64)) -> Result<()> {
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    let mut copy = || -> io::Result<()> {
        use std::io::{Read, Write};
        let mut from = std::fs::File::open(src)?;
        let mut to = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dst)?;
        let mut buf = vec![0u8; 4 * 1024 * 1024];
        let mut done = 0u64;
        loop {
            let n = from.read(&mut buf)?;
            if n == 0 {
                break;
            }
            to.write_all(&buf[..n])?;
            done += n as u64;
            copied(done);
        }
        to.sync_all()
    };
    // The original can't go (open in a player): the copy goes instead, nothing changes.
    if let Err(e) = copy().and_then(|()| std::fs::remove_file(src)) {
        let _ = std::fs::remove_file(dst);
        return Err(io_err(e));
    }
    Ok(())
}

pub fn part_path(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".part");
    PathBuf::from(p)
}

/// `bytes 100-199/1000` -> (100, Some(1000)); `bytes 100-199/*` -> (100, None).
fn parse_content_range(v: &str) -> Option<(u64, Option<u64>)> {
    let rest = v.trim().strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let start = range.split_once('-')?.0.trim().parse().ok()?;
    let total = if total.trim() == "*" {
        None
    } else {
        Some(total.trim().parse().ok()?)
    };
    Some((start, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons_survive_storage_and_old_rows_are_read() {
        for r in [
            Reason::Network,
            Reason::Server(503),
            Reason::Refused(403),
            Reason::BadAnswer,
            Reason::Restart,
            Reason::NoSpace,
            Reason::Storage,
            Reason::App,
        ] {
            assert_eq!(Reason::from_code(&r.code()), r);
        }
        // Rows written before reasons were codes.
        assert_eq!(Reason::from_code("disk full"), Reason::NoSpace);
        assert_eq!(
            Reason::from_code("server refused the download (HTTP 404)"),
            Reason::Refused(404)
        );
        assert_eq!(
            Reason::from_code("server returned HTTP 502"),
            Reason::Server(502)
        );
        assert_eq!(
            Reason::from_code("error sending request for url"),
            Reason::Network
        );
        // No raw English detail reaches the person.
        let e = Error::Transient(Reason::Network, "connection reset by peer".into());
        assert!(!e.user_message().contains("reset"));
        assert!(Error::Refused(403).user_message().contains("HTTP 403"));
    }

    #[test]
    fn content_range_parsing() {
        assert_eq!(
            parse_content_range("bytes 100-199/1000"),
            Some((100, Some(1000)))
        );
        assert_eq!(parse_content_range("bytes 0-0/*"), Some((0, None)));
        assert_eq!(parse_content_range("items 1-2/3"), None);
    }

    #[test]
    fn sanitizes_file_names() {
        assert_eq!(sanitize("a/b\\c:d*?.mkv"), "a_b_c_d__.mkv");
        assert_eq!(sanitize(" .. "), "download");
        assert_eq!(sanitize("Film (2016).mkv"), "Film (2016).mkv");
    }

    #[test]
    fn backoff_grows_and_caps() {
        let p = RetryPolicy {
            base: Duration::from_secs(1),
            max: Duration::from_secs(60),
            max_attempts: 5,
        };
        let d0 = p.delay(0).as_secs_f64();
        assert!((0.75..=1.25).contains(&d0));
        let d3 = p.delay(3).as_secs_f64();
        assert!((6.0..=10.0).contains(&d3));
        assert!(p.delay(30).as_secs_f64() <= 75.0);
    }

    #[test]
    fn disk_full_detection() {
        assert!(is_disk_full(&io::Error::from(io::ErrorKind::StorageFull)));
        #[cfg(unix)]
        assert!(is_disk_full(&io::Error::from_raw_os_error(28)));
        assert!(!is_disk_full(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
    }
}

#[cfg(test)]
mod rule_tests {
    use super::DeleteRule;
    const DAY: i64 = 86_400;

    #[test]
    fn rules() {
        let done = Some(0);
        assert!(!DeleteRule::Never.due(100 * DAY, done, Some(0)));
        assert!(!DeleteRule::AfterDays { days: 7 }.due(6 * DAY, done, None));
        assert!(DeleteRule::AfterDays { days: 7 }.due(7 * DAY, done, None));
        assert!(!DeleteRule::WhenWatched.due(DAY, done, None));
        assert!(DeleteRule::WhenWatched.due(DAY, done, Some(DAY)));
        assert!(!DeleteRule::DaysAfterWatched { days: 2 }.due(2 * DAY, done, Some(DAY)));
        assert!(DeleteRule::DaysAfterWatched { days: 2 }.due(3 * DAY, done, Some(DAY)));
    }
}
