// SPDX-License-Identifier: AGPL-3.0-or-later
//! The keep-service protocol (shared by alwywatch-server and the apps) and its HTTP client.
//! Wire format: JSON, snake_case. Documented in `docs/keep-protocol.md`.
//!
//! Every authenticated call sends `Authorization: Bearer <token>` and `X-AlwyWatch-Server: <id>`:
//! for Jellyfin the token is the user's Jellyfin access token, for Plex the plex.tv account token.
//! The server validates it against the allow-listed media server and never stores it.

#[cfg(feature = "uniffi")]
uniffi::setup_scaffolding!();

pub mod account;
pub mod dashboard;
pub mod identity;
pub mod profile;
pub mod remote;
pub mod settings;
pub mod together;
pub mod transfer;

pub use identity::{
    LinkRequest, LinkedIdentity, MeWithIdentities, ServerSignIn, ServerSignInRequest,
};
pub use profile::{Avatar, AvatarChoice, AvatarPreset, DisplayNameRequest};

use net::Result;
use net::reqwest::{Client, Method, RequestBuilder};
use serde::{Deserialize, Serialize};

macro_rules! record {
    ($(#[$m:meta])* pub struct $name:ident { $($body:tt)* }) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
        pub struct $name { $($body)* }
    };
}

macro_rules! simple_enum {
    ($(#[$m:meta])* pub enum $name:ident { $($body:tt)* }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        #[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
        pub enum $name { $($body)* }
    };
}

pub const SERVER_HEADER: &str = "X-AlwyWatch-Server";

simple_enum! {
    pub enum ServerType { Jellyfin, Plex }
}

record! {
    /// An allow-listed media server (public, so apps can offer it without typing a URL).
    pub struct ServerEntry {
        pub id: String,
        pub kind: ServerType,
        pub name: String,
        pub url: String,
    }
}

simple_enum! {
    pub enum VoteKind {
        /// "I don't care": a signal for the admin, never deletes anything by itself.
        DontCare,
        /// Keep for N more days.
        KeepDays,
        /// Keep until I have watched it (with an optional reminder every N days).
        KeepUntilWatched,
        /// Keep forever ("it's a classic", "I love it").
        KeepForever,
    }
}

record! {
    pub struct VoteRequest {
        pub kind: VoteKind,
        /// KeepDays only.
        pub days: Option<u32>,
        /// KeepUntilWatched only: the app schedules a local reminder every N days.
        pub reminder_days: Option<u32>,
        /// KeepForever only, free text ("classic", "love it").
        pub reason: Option<String>,
    }
}

record! {
    pub struct MyVote {
        pub kind: VoteKind,
        /// KeepDays: unix seconds until which the item is kept.
        pub until: Option<i64>,
        pub reminder_days: Option<u32>,
        pub reason: Option<String>,
        pub created_at: i64,
    }
}

record! {
    #[derive(Default)]
    pub struct VoteCounts {
        pub forever: u32,
        pub until_watched: u32,
        pub days: u32,
        pub dont_care: u32,
    }
}

simple_enum! {
    pub enum Protection {
        /// Will be deleted at `deletion_date` (if the collection is active).
        None,
        /// Someone extended it: deleted at `effective_deletion_date`.
        Extended,
        /// Kept until everyone who asked has watched it.
        UntilWatched,
        Forever,
    }
}

record! {
    pub struct LeavingItem {
        /// Maintainerr item id (the Plex ratingKey in Plex mode). Stable across collections.
        pub key: String,
        pub title: String,
        pub year: Option<i32>,
        /// "movie" | "show"
        pub kind: String,
        pub poster_url: Option<String>,
        pub tmdb_id: Option<String>,
        pub tvdb_id: Option<String>,
        /// The same item on the caller's server, to open or play it.
        pub server_item_id: Option<String>,
        pub collection_id: Option<i64>,
        pub collection_title: Option<String>,
        /// False while the collection is inactive (nothing is deleted yet: review phase).
        pub collection_active: bool,
        /// Maintainerr's date (unix seconds), before any keep. May be in the past.
        pub deletion_date: Option<i64>,
        /// After extensions; None when protected (forever / until watched).
        pub effective_deletion_date: Option<i64>,
        pub protection: Protection,
        pub my_vote: Option<MyVote>,
        pub counts: VoteCounts,
        /// In a deletion list right now. False for a title kept before it got into one (or
        /// taken out of its list by a keep): nothing is scheduled for it.
        #[serde(default = "yes")]
        pub listed: bool,
        /// What deleting it frees, in bytes (all its files; a show's every episode). None
        /// while unmeasured, or from an older backend. The list comes heaviest first.
        #[serde(default)]
        pub size_bytes: Option<i64>,
    }
}

fn yes() -> bool {
    true
}

record! {
    /// A movie or show as the caller's server knows it, to keep it while it is in no deletion
    /// list (`POST /v1/keep-entry`).
    pub struct TitleLookup {
        /// Its id on the caller's server.
        pub item_id: String,
        /// "movie" | "show"
        pub kind: String,
        pub title: String,
        pub tmdb_id: Option<String>,
        pub tvdb_id: Option<String>,
    }
}

record! {
    pub struct Rights {
        pub can_keep_forever: bool,
        /// None = unlimited.
        pub max_forever: Option<u32>,
        /// Longest "keep N days" allowed; None = unlimited (Maintainerr caps at 3650).
        pub max_keep_days: Option<u32>,
    }
}

impl Default for Rights {
    fn default() -> Self {
        Self {
            can_keep_forever: true,
            max_forever: None,
            max_keep_days: None,
        }
    }
}

record! {
    pub struct Me {
        pub user_key: String,
        /// The name shown to others: the chosen display name, else the media-server name.
        pub name: String,
        /// The name from the media server (offer "Reset to <media_name>" when `name_is_custom`).
        #[serde(default)]
        pub media_name: String,
        /// A display name was chosen (`PUT /v1/me/name`).
        #[serde(default)]
        pub name_is_custom: bool,
        #[serde(default)]
        pub avatar: Avatar,
        /// The one-time welcome step (name + avatar) was done or skipped on some device: while
        /// false, apps offer it (see `docs/profile-apps.md`).
        #[serde(default)]
        pub profile_set: bool,
        pub server_id: String,
        pub is_admin: bool,
        pub rights: Rights,
        pub forever_count: u32,
        /// What works behind this server right now (apps hide the pages that don't). Missing
        /// from older servers: everything is assumed to work.
        #[serde(default)]
        pub services: Services,
    }
}

record! {
    /// The parts of the AlwyWatch server that depend on another service.
    pub struct Services {
        /// Leaving soon and keep choices: Maintainerr answers (its last sync worked).
        pub leaving_soon: bool,
        /// Requests through this server: its Seerr link is configured.
        pub requests: bool,
    }
}

record! {
    /// Admins: what the AlwyWatch server is connected to (`GET /v1/admin/status`). Read only:
    /// these are set in the server's config.toml and .env (docs/deploy.md).
    pub struct ServerStatus {
        /// alwywatch-server's version.
        pub version: String,
        /// "off" (not configured), "starting" (first reading not done), "ok", "unreachable".
        pub maintainerr: String,
        pub maintainerr_version: Option<String>,
        /// Unix seconds of the last successful reading of Maintainerr.
        pub last_sync: Option<i64>,
        /// Titles in Maintainerr's lists at that reading.
        pub leaving_items: u32,
        /// Requests through this server.
        pub seerr_bridge: bool,
        /// "Keep until watched" ends by itself for Plex users / Jellyfin users.
        pub tautulli: bool,
        pub jellyfin_key: bool,
        pub webhooks: bool,
        pub passkeys: bool,
        pub pocketid: bool,
        /// Who may create an account: "invite", "open", "closed".
        pub registration: String,
        /// Nothing is written to Maintainerr or Seerr.
        pub dry_run: bool,
    }
}

impl Default for Services {
    fn default() -> Self {
        Self {
            leaving_soon: true,
            requests: true,
        }
    }
}

record! {
    pub struct AdminUser {
        pub user_key: String,
        /// Display name (chosen, else the media-server name).
        pub name: String,
        /// The media-server name (names are not unique: show it next to `name`).
        #[serde(default)]
        pub media_name: String,
        #[serde(default)]
        pub avatar: Avatar,
        pub server_id: String,
        pub is_admin: bool,
        pub rights: Rights,
        pub forever_count: u32,
        pub last_seen: i64,
        /// The Seerr user their requests go to (linked automatically or by an admin).
        #[serde(default)]
        pub seerr_user_id: Option<i64>,
    }
}

record! {
    /// A Seerr user, for admins linking AlwyWatch users to existing Seerr accounts.
    pub struct KeepSeerrUser {
        pub id: i64,
        pub name: String,
    }
}

record! {
    /// `GET /v1/admin/forever`: who keeps what forever, and how much of it others keep too.
    pub struct ForeverStats {
        /// Distinct titles someone keeps forever.
        pub titles: u32,
        /// Of those, kept forever by two people or more.
        pub shared: u32,
        /// Most titles first.
        pub people: Vec<ForeverPerson>,
        /// Every title kept forever, most keepers first.
        pub items: Vec<ForeverTitle>,
    }
}

record! {
    pub struct ForeverPerson {
        pub user_key: String,
        /// Display name (chosen, else the media-server name).
        pub name: String,
        /// The media-server name, shown next to `name`.
        #[serde(default)]
        pub media_name: String,
        #[serde(default)]
        pub avatar: Avatar,
        pub count: u32,
        /// Also kept forever by someone else.
        pub shared: u32,
        /// Kept forever by them alone.
        pub alone: u32,
        /// Who they overlap with, most titles in common first.
        pub overlaps: Vec<ForeverOverlap>,
    }
}

record! {
    pub struct ForeverOverlap {
        pub user_key: String,
        pub name: String,
        pub both: u32,
    }
}

record! {
    pub struct ForeverTitle {
        pub key: String,
        pub title: String,
        pub year: Option<i32>,
        pub poster_url: Option<String>,
        /// user_keys of the people keeping it forever.
        pub keepers: Vec<String>,
    }
}

record! {
    /// `PUT /v1/admin/users/{user}/seerr`: link to this Seerr user, or unlink (None).
    pub struct SeerrLinkRequest {
        pub seerr_user_id: Option<i64>,
    }
}

record! {
    pub struct CountdownRequest {
        /// Spread new deletion dates over this many days (0 = all start today).
        pub stagger_days: u32,
    }
}

record! {
    pub struct CountdownResult {
        pub reset: u32,
        pub skipped: u32,
    }
}

record! {
    /// `GET /v1/seerr`: the caller's Seerr account behind the bridge.
    pub struct SeerrBridgeInfo {
        pub seerr_user_id: i64,
        pub user_name: String,
        /// Seerr's own web UI, when the operator published it.
        pub public_url: Option<String>,
        /// Whether Seerr serves images through its cache (`/imageproxy`).
        pub cache_images: bool,
    }
}

/// Seerr API through the bridge: `{keep base}{SEERR_BRIDGE_PATH}/api/v1/...`, same paths and
/// bodies as Seerr itself (an allow-listed subset), authenticated like every keep call.
pub const SEERR_BRIDGE_PATH: &str = "/v1/seerr";

record! {
    /// Body of every refusal from alwywatch-server. `error` is in the language the request's
    /// `Accept-Language` asked for; `code` is set only when the sign-in itself is the problem:
    /// [`CODE_SIGNED_OUT`] or [`CODE_NOT_ALLOWED`].
    pub struct ApiError {
        pub error: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub code: Option<String>,
    }
}

/// [`ApiError::code`]: the sign-in sent is missing, wrong or ended (HTTP 401).
pub const CODE_SIGNED_OUT: &str = "signed_out";
/// [`ApiError::code`]: signed in, but not allowed to use this (an admin page, a server that is
/// not served here; HTTP 403).
pub const CODE_NOT_ALLOWED: &str = "not_allowed";

/// A refusal from alwywatch-server as the apps handle it:
/// - with a `code` (the sign-in is the problem), or any 401: [`net::Error::Unauthorized`], so
///   the app signs in again (or tries another of its sign-ins);
/// - a message with 400, 403, 409, 422, 429, 501 or 502: [`net::Error::Invalid`] with it, to
///   show as it is;
/// - anything else (no JSON, a proxy's page): by its status, as [`net::status_error`].
pub fn said_error(status: u16, body: &[u8]) -> net::Error {
    let said = serde_json::from_slice::<ApiError>(body).ok();
    if status == 401 || said.as_ref().is_some_and(|e| e.code.is_some()) {
        return net::Error::Unauthorized;
    }
    match said {
        Some(e)
            if matches!(status, 400 | 403 | 409 | 422 | 429 | 501 | 502)
                && !e.error.trim().is_empty() =>
        {
            net::Error::invalid(e.error)
        }
        _ => net::status_error(
            net::reqwest::StatusCode::from_u16(status)
                .unwrap_or(net::reqwest::StatusCode::BAD_GATEWAY),
        ),
    }
}

// ---------------------------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct KeepClient {
    http: Client,
    base: String,
    token: String,
    server_id: String,
}

impl KeepClient {
    pub fn new(http: Client, base_url: &str, server_id: &str, token: &str) -> Self {
        Self {
            http,
            base: base_url.trim_end_matches('/').to_owned(),
            token: token.to_owned(),
            server_id: server_id.to_owned(),
        }
    }

    /// A client for an AlwyWatch account session (`aws_…` token, no media server): the
    /// account, profile, settings and Quick Connect calls work with it.
    pub fn account(http: Client, base_url: &str, token: &str) -> Self {
        Self::new(http, base_url, "", token)
    }

    /// Whether this client is an account session rather than a media sign-in.
    pub fn is_account(&self) -> bool {
        self.server_id.is_empty()
    }

    fn req(&self, method: Method, path: &str) -> RequestBuilder {
        let r = Self::public(&self.http, method, &self.base, path).bearer_auth(&self.token);
        if self.server_id.is_empty() {
            r
        } else {
            r.header(SERVER_HEADER, &self.server_id)
        }
    }

    /// Every call: JSON, and the server's messages in the app's language.
    fn public(http: &Client, method: Method, base_url: &str, path: &str) -> RequestBuilder {
        http.request(
            method,
            format!("{}/v1{path}", base_url.trim_end_matches('/')),
        )
        .header("Accept", "application/json")
        .header("Accept-Language", i18n::language())
    }

    /// Like [`net::send_json`], but a refusal that explains itself comes back as
    /// [`net::Error::Invalid`] with the server's message (in the app's language, from
    /// `Accept-Language`), for the page to show as it is: see [`said_error`].
    async fn send_said<T: serde::de::DeserializeOwned>(req: RequestBuilder) -> Result<T> {
        let res = req.send().await?;
        let status = res.status();
        if status.is_success() {
            let bytes = res.bytes().await?;
            return serde_json::from_slice(&bytes).map_err(|e| net::Error::decode(e.to_string()));
        }
        let bytes = res.bytes().await.unwrap_or_default();
        Err(said_error(status.as_u16(), &bytes))
    }

    // ----- Server setup and settings (alwywatch-server: server_settings.rs) ----------------

    /// Public: whether the server still needs its first media server (the setup page).
    pub async fn setup_state(http: &Client, base_url: &str) -> Result<settings::SetupState> {
        net::send_json(Self::public(http, Method::GET, base_url, "/setup")).await
    }

    /// Public: the first server, a Jellyfin one, with the setup code from the server's log and
    /// an administrator's login. The server starts again with it about a second later.
    pub async fn setup_jellyfin(
        http: &Client,
        base_url: &str,
        code: &str,
        r: &settings::AddJellyfin,
    ) -> Result<()> {
        let mut body = serde_json::to_value(r).map_err(|e| net::Error::invalid(e.to_string()))?;
        body["code"] = code.trim().into();
        Self::send_said::<serde_json::Value>(
            Self::public(http, Method::POST, base_url, "/setup/jellyfin").json(&body),
        )
        .await
        .map(|_| ())
    }

    /// Public: the first server, a Plex one, with the setup code and its owner's plex.tv
    /// sign-in.
    pub async fn setup_plex(
        http: &Client,
        base_url: &str,
        code: &str,
        r: &settings::AddPlex,
    ) -> Result<()> {
        let mut body = serde_json::to_value(r).map_err(|e| net::Error::invalid(e.to_string()))?;
        body["code"] = code.trim().into();
        Self::send_said::<serde_json::Value>(
            Self::public(http, Method::POST, base_url, "/setup/plex").json(&body),
        )
        .await
        .map(|_| ())
    }

    /// Admins: the server's settings (secrets as [`settings::KEPT`]) and its webhook addresses.
    pub async fn admin_settings(&self) -> Result<settings::SettingsView> {
        net::send_json(self.req(Method::GET, "/admin/settings")).await
    }

    /// Admins: saves the whole settings; the server starts again with them about a second
    /// later. An invalid setting comes back as [`net::Error::Invalid`] saying why.
    pub async fn put_admin_settings(&self, s: &settings::ServerSettings) -> Result<()> {
        Self::send_said::<serde_json::Value>(self.req(Method::PUT, "/admin/settings").json(s))
            .await
            .map(|_| ())
    }

    /// Admins: tries one connection with the settings being edited (not saved).
    pub async fn admin_settings_test(
        &self,
        t: &settings::SettingsTest,
    ) -> Result<settings::TestResult> {
        Self::send_said(self.req(Method::POST, "/admin/settings/test").json(t)).await
    }

    /// Admins: adds a Jellyfin server (or renews AlwyWatch's key there). Restarts the server.
    pub async fn admin_add_jellyfin(
        &self,
        r: &settings::AddJellyfin,
    ) -> Result<settings::AddedServer> {
        Self::send_said(self.req(Method::POST, "/admin/settings/jellyfin").json(r)).await
    }

    /// Admins: adds a Plex server the plex.tv sign-in owns. Restarts the server.
    pub async fn admin_add_plex(&self, r: &settings::AddPlex) -> Result<settings::AddedServer> {
        Self::send_said(self.req(Method::POST, "/admin/settings/plex").json(r)).await
    }

    // ----- AlwyWatch accounts (docs/keep-protocol.md "AlwyWatch accounts") ----------------

    /// Public: sign-up policy, passkeys, Pocket ID.
    pub async fn account_options(http: &Client, base_url: &str) -> Result<account::AccountOptions> {
        net::send_json(Self::public(
            http,
            Method::GET,
            base_url,
            "/account/options",
        ))
        .await
    }

    /// Public: a new account with a password.
    pub async fn account_register(
        http: &Client,
        base_url: &str,
        r: &account::RegisterRequest,
    ) -> Result<account::SignedIn> {
        net::send_json(Self::public(http, Method::POST, base_url, "/account/register").json(r))
            .await
    }

    /// Public: signs in with username and password.
    pub async fn account_login(
        http: &Client,
        base_url: &str,
        r: &account::LoginRequest,
    ) -> Result<account::SignedIn> {
        net::send_json(Self::public(http, Method::POST, base_url, "/account/login").json(r)).await
    }

    /// Public: starts a passkey sign-in: `{flow_id, options}` for the browser.
    pub async fn passkey_login_start(http: &Client, base_url: &str) -> Result<serde_json::Value> {
        net::send_json(Self::public(
            http,
            Method::POST,
            base_url,
            "/account/passkeys/login/start",
        ))
        .await
    }

    /// Public: finishes a passkey sign-in with the browser's credential.
    pub async fn passkey_login_finish(
        http: &Client,
        base_url: &str,
        flow_id: &str,
        device: &str,
        credential: &serde_json::Value,
    ) -> Result<account::SignedIn> {
        net::send_json(
            Self::public(http, Method::POST, base_url, "/account/passkeys/login/finish").json(
                &serde_json::json!({"flow_id": flow_id, "device": device, "credential": credential}),
            ),
        )
        .await
    }

    /// Account session: who I am, my ways to sign in and my devices.
    pub async fn account_me(&self) -> Result<account::AccountView> {
        net::send_json(self.req(Method::GET, "/account")).await
    }

    /// Account session: ends it.
    pub async fn account_logout(&self) -> Result<()> {
        net::send(self.req(Method::POST, "/account/logout")).await?;
        Ok(())
    }

    /// Account session: deletes the account for good (`password` when it has one). A person
    /// with Jellyfin/Plex sign-ins stays; an account-only person is deleted with its data.
    pub async fn account_delete(&self, password: Option<&str>) -> Result<()> {
        let body = serde_json::json!({ "password": password });
        net::send(self.req(Method::POST, "/account/delete").json(&body)).await?;
        Ok(())
    }

    /// Account session: sets or changes the password (other sessions end).
    pub async fn account_set_password(&self, current: Option<&str>, new: &str) -> Result<()> {
        net::send(
            self.req(Method::PUT, "/account/password")
                .json(&account::PasswordChange {
                    current: current.map(str::to_owned),
                    new: new.to_owned(),
                }),
        )
        .await?;
        Ok(())
    }

    /// Account session: sets or removes (None) the email "forgot password" writes to.
    /// `current`: the password, when the account has one.
    pub async fn account_set_email(
        &self,
        email: Option<&str>,
        current: Option<&str>,
    ) -> Result<()> {
        net::send(
            self.req(Method::PUT, "/account/email")
                .json(&account::EmailChange {
                    email: email.map(str::to_owned),
                    current: current.map(str::to_owned),
                }),
        )
        .await?;
        Ok(())
    }

    /// Public: "forgot password": emails a link to the account's address, if any (always
    /// answered the same).
    pub async fn password_forgot(
        http: &Client,
        base_url: &str,
        r: &account::ForgotRequest,
    ) -> Result<()> {
        net::send(Self::public(http, Method::POST, base_url, "/account/password/forgot").json(r))
            .await?;
        Ok(())
    }

    /// Public: sets a new password with the emailed link's token.
    pub async fn password_reset(
        http: &Client,
        base_url: &str,
        r: &account::ResetRequest,
    ) -> Result<()> {
        net::send(Self::public(http, Method::POST, base_url, "/account/password/reset").json(r))
            .await?;
        Ok(())
    }

    /// Account session: signs one of my devices out.
    pub async fn account_end_session(&self, id: &str) -> Result<()> {
        net::send(self.req(
            Method::DELETE,
            &format!("/account/sessions/{}", net::percent_encode(id)),
        ))
        .await?;
        Ok(())
    }

    /// Account session: adds a Jellyfin/Plex sign-in (checked by the server, not stored).
    pub async fn account_link(&self, server_id: &str, token: &str) -> Result<account::AccountView> {
        net::send_json(self.req(Method::POST, "/account/link").json(&LinkRequest {
            server_id: server_id.to_owned(),
            token: token.to_owned(),
        }))
        .await
    }

    /// Account session: signs this device in to `server_id` as my linked user there (see
    /// [`ServerSignInRequest`]): Jellyfin approves `code`, Plex returns my token.
    pub async fn server_sign_in(
        &self,
        server_id: &str,
        code: Option<&str>,
    ) -> Result<ServerSignIn> {
        net::send_json(self.req(Method::POST, "/account/server-sign-in").json(
            &ServerSignInRequest {
                server_id: server_id.to_owned(),
                code: code.map(str::to_owned),
            },
        ))
        .await
    }

    /// Media sign-in: a session of my AlwyWatch account for this device (made if I have none),
    /// unless I turned media sign-ins off for it (403).
    pub async fn account_session(&self, device: &str) -> Result<account::SignedIn> {
        net::send_json(
            self.req(Method::POST, "/account/session")
                .json(&serde_json::json!({ "device": device })),
        )
        .await
    }

    /// Media sign-in: adds a username and password to me (signing in without the media server).
    pub async fn account_claim(
        &self,
        username: &str,
        password: &str,
    ) -> Result<account::AccountView> {
        net::send_json(
            self.req(Method::POST, "/account/claim")
                .json(&account::ClaimRequest {
                    username: username.to_owned(),
                    password: password.to_owned(),
                }),
        )
        .await
    }

    /// Admin: an invitation to create an account.
    pub async fn account_invite(&self, days: i64, uses: i64) -> Result<account::Invite> {
        self.account_invite_with(&account::InviteRequest {
            days,
            uses,
            email: None,
            jellyfin: None,
            like: None,
            access: None,
            note: None,
            lang: None,
        })
        .await
    }

    /// Admin: an invitation, emailed and/or making a Jellyfin login too.
    pub async fn account_invite_with(&self, r: &account::InviteRequest) -> Result<account::Invite> {
        net::send_json(self.req(Method::POST, "/account/invites").json(r)).await
    }

    /// Admin: the invitations, and what one can do here.
    pub async fn account_invites(&self) -> Result<account::Invitations> {
        net::send_json(self.req(Method::GET, "/account/invites")).await
    }

    /// Admin: an invitation no longer works.
    pub async fn account_revoke_invite(&self, id: i64) -> Result<()> {
        net::send(self.req(Method::DELETE, &format!("/account/invites/{id}")))
            .await
            .map(|_| ())
    }

    /// Public: who invited, and what the account gets.
    pub async fn account_invite_info(
        http: &Client,
        base_url: &str,
        code: &str,
    ) -> Result<account::InviteInfo> {
        net::send_json(Self::public(
            http,
            Method::GET,
            base_url,
            &format!(
                "/account/invites/check/{}",
                net::percent_encode(code.trim())
            ),
        ))
        .await
    }

    /// Account session: starts adding a passkey (`{flow_id, options}` for the browser).
    pub async fn passkey_register_start(&self) -> Result<serde_json::Value> {
        net::send_json(self.req(Method::POST, "/account/passkeys/register/start")).await
    }

    pub async fn passkey_register_finish(
        &self,
        flow_id: &str,
        name: &str,
        credential: &serde_json::Value,
    ) -> Result<account::AccountView> {
        net::send_json(self.req(Method::POST, "/account/passkeys/register/finish").json(
            &serde_json::json!({"flow_id": flow_id, "name": name, "credential": credential}),
        ))
        .await
    }

    pub async fn passkey_delete(&self, id: &str) -> Result<()> {
        net::send(self.req(
            Method::DELETE,
            &format!("/account/passkeys/{}", net::percent_encode(id)),
        ))
        .await?;
        Ok(())
    }

    /// Account session: a one-time ticket to link Pocket ID in a browser
    /// (`/v1/account/oidc/start?ticket=…`).
    pub async fn oidc_ticket(&self) -> Result<String> {
        #[derive(Deserialize)]
        struct T {
            ticket: String,
        }
        let t: T = net::send_json(self.req(Method::POST, "/account/oidc/ticket")).await?;
        Ok(t.ticket)
    }

    /// Account session: whether Jellyfin/Plex sign-ins of the person may act on the account.
    /// Turning it off needs a password, passkey or Pocket ID (409 otherwise).
    pub async fn account_media_sign_in(&self, allowed: bool) -> Result<()> {
        let body = serde_json::json!({ "allowed": allowed });
        net::send(self.req(Method::PUT, "/account/media-sign-in").json(&body)).await?;
        Ok(())
    }

    /// Account session: confirms the Pocket ID the browser came back with
    /// (`/account?link=<id>`); only then is it linked.
    pub async fn oidc_link(&self, id: &str) -> Result<()> {
        let body = serde_json::json!({ "id": id });
        net::send(self.req(Method::POST, "/account/oidc/link").json(&body)).await?;
        Ok(())
    }

    pub async fn oidc_unlink(&self) -> Result<()> {
        net::send(self.req(Method::DELETE, "/account/oidc")).await?;
        Ok(())
    }

    /// Quick Connect: signs the device showing `code` in to my account (nothing sealed to
    /// send, e.g. from the web).
    pub async fn transfer_approve(&self, code: &str) -> Result<account::Approved> {
        net::send_json(self.req(
            Method::PUT,
            &format!("/transfer/{}/approve", net::percent_encode(code)),
        ))
        .await
    }

    /// Public: the allow-listed servers.
    pub async fn servers(http: &Client, base_url: &str) -> Result<Vec<ServerEntry>> {
        net::send_json(Self::public(http, Method::GET, base_url, "/servers")).await
    }

    /// New device: registers its transfer key (no sign-in needed).
    pub async fn transfer_start(
        http: &Client,
        base_url: &str,
        start: &transfer::TransferStart,
    ) -> Result<transfer::TransferStarted> {
        net::send_json(Self::public(http, Method::POST, base_url, "/transfer").json(start)).await
    }

    /// New device: the sealed bundle once a signed-in device sent it (None while waiting).
    pub async fn transfer_poll(
        http: &Client,
        base_url: &str,
        handle: &str,
    ) -> Result<Option<transfer::TransferSealed>> {
        let res = net::send(Self::public(
            http,
            Method::GET,
            base_url,
            &format!("/transfer/poll/{}", net::percent_encode(handle)),
        ))
        .await?;
        if res.status() == net::reqwest::StatusCode::ACCEPTED {
            return Ok(None);
        }
        let bytes = res.bytes().await?;
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| net::Error::decode(e.to_string()))
    }

    /// Signed-in device: who is asking for a transfer with this code.
    pub async fn transfer_peer(&self, code: &str) -> Result<transfer::TransferPeer> {
        net::send_json(self.req(
            Method::GET,
            &format!("/transfer/{}", net::percent_encode(code)),
        ))
        .await
    }

    /// Signed-in device: hands over the bundle sealed to the new device's key.
    pub async fn transfer_send(&self, code: &str, sealed: &transfer::TransferSealed) -> Result<()> {
        net::send(
            self.req(
                Method::PUT,
                &format!("/transfer/{}", net::percent_encode(code)),
            )
            .json(sealed),
        )
        .await?;
        Ok(())
    }

    /// Watch together: opens a lobby with this title (the caller is its host; nothing plays
    /// until [`KeepClient::together_start`]).
    pub async fn together_create(
        &self,
        create: &together::TogetherCreate,
    ) -> Result<together::TogetherJoined> {
        net::send_json(self.req(Method::POST, "/together").json(create)).await
    }

    /// Watch together: my rooms and the rooms I am invited to (nobody sees other rooms).
    pub async fn together_rooms(&self) -> Result<together::TogetherRooms> {
        net::send_json(self.req(Method::GET, "/together")).await
    }

    /// My rooms and invitations once their `version` differs from `after`, or after about 25 s
    /// (a long poll: call it in a loop with the last `version` to learn about invitations).
    pub async fn together_rooms_wait(&self, after: u64) -> Result<together::TogetherRooms> {
        net::send_json(
            self.req(Method::GET, &format!("/together/wait?after={after}"))
                .timeout(std::time::Duration::from_secs(together::WAIT_SECS + 15)),
        )
        .await
    }

    /// Everyone I can invite: recent watch-together partners first, then by name.
    pub async fn together_people(&self) -> Result<Vec<together::TogetherPerson>> {
        net::send_json(self.req(Method::GET, "/together/people")).await
    }

    /// The host invites people to the room.
    pub async fn together_invite(
        &self,
        code: &str,
        invite: &together::TogetherInvite,
    ) -> Result<together::TogetherState> {
        net::send_json(
            self.req(
                Method::POST,
                &format!("/together/{}/invites", net::percent_encode(code)),
            )
            .json(invite),
        )
        .await
    }

    /// The host withdraws an invitation (`member` is one of the host's member ids).
    pub async fn together_uninvite(
        &self,
        code: &str,
        member: &str,
        user_key: &str,
    ) -> Result<together::TogetherState> {
        net::send_json(self.req(
            Method::DELETE,
            &format!(
                "/together/{}/invites/{}?member={}",
                net::percent_encode(code),
                net::percent_encode(user_key),
                net::percent_encode(member)
            ),
        ))
        .await
    }

    /// An invited user says "not now": the invitation goes away.
    pub async fn together_decline(&self, code: &str) -> Result<()> {
        net::send(self.req(
            Method::DELETE,
            &format!("/together/{}/invites/me", net::percent_encode(code)),
        ))
        .await?;
        Ok(())
    }

    /// Takes a seat in a room I am invited to (or already in on another device).
    pub async fn together_join(&self, code: &str) -> Result<together::TogetherJoined> {
        net::send_json(self.req(
            Method::POST,
            &format!("/together/{}/join", net::percent_encode(code)),
        ))
        .await
    }

    /// Play/pause/seek, a new title, or (host, `started: true`) the start of a lobby.
    pub async fn together_update(
        &self,
        code: &str,
        update: &together::TogetherUpdate,
    ) -> Result<together::TogetherState> {
        net::send_json(
            self.req(
                Method::PUT,
                &format!("/together/{}", net::percent_encode(code)),
            )
            .json(update),
        )
        .await
    }

    /// The host starts the lobby: playing from `position_ms` for everyone.
    pub async fn together_start(
        &self,
        code: &str,
        member: &str,
        position_ms: u64,
    ) -> Result<together::TogetherState> {
        self.together_update(
            code,
            &together::TogetherUpdate {
                member_id: member.to_owned(),
                playing: true,
                position_ms,
                media: None,
                started: true,
                lobby: false,
            },
        )
        .await
    }

    /// The host takes the room back to the waiting room (nothing plays, everyone stays).
    pub async fn together_lobby(
        &self,
        code: &str,
        member: &str,
        position_ms: u64,
    ) -> Result<together::TogetherState> {
        self.together_update(
            code,
            &together::TogetherUpdate {
                member_id: member.to_owned(),
                playing: false,
                position_ms,
                media: None,
                started: false,
                lobby: true,
            },
        )
        .await
    }

    /// This seat has loaded the title of `round` (the start waits for every seat).
    pub async fn together_ready(
        &self,
        code: &str,
        ready: &together::TogetherReady,
    ) -> Result<together::TogetherState> {
        net::send_json(
            self.req(
                Method::POST,
                &format!("/together/{}/ready", net::percent_encode(code)),
            )
            .json(ready),
        )
        .await
    }

    /// The server clock (no sign-in needed), for [`together::ClockSync`]: measure the round
    /// trip around this call.
    pub async fn together_clock(&self) -> Result<together::TogetherClock> {
        net::send_json(
            self.req(Method::GET, "/together/clock")
                .timeout(std::time::Duration::from_secs(5)),
        )
        .await
    }

    /// The room once it changed past `after`, or after about 25 s (a long poll: give the
    /// request a longer timeout). It is also the member's heartbeat.
    pub async fn together_wait(
        &self,
        code: &str,
        member: &str,
        after: u64,
    ) -> Result<together::TogetherState> {
        net::send_json(
            self.req(
                Method::GET,
                &format!(
                    "/together/{}/wait?after={after}&member={}",
                    net::percent_encode(code),
                    net::percent_encode(member)
                ),
            )
            .timeout(std::time::Duration::from_secs(together::WAIT_SECS + 15)),
        )
        .await
    }

    /// Leaves the room for good (rejoining needs a new invitation unless another of my
    /// devices is still in it).
    pub async fn together_leave(&self, code: &str, member: &str) -> Result<()> {
        net::send(self.req(
            Method::DELETE,
            &format!(
                "/together/{}/members/{}",
                net::percent_encode(code),
                net::percent_encode(member)
            ),
        ))
        .await?;
        Ok(())
    }

    // ----- Play on the TV (`remote`) -----------------------------------------------------

    /// TV: commands past `after` (see [`remote::RemoteCommands`]), as soon as there are any or
    /// after about 25 s. Calling it is also the TV's presence: keep calling while it is open.
    pub async fn remote_listen(
        &self,
        device: &str,
        name: &str,
        after: u64,
    ) -> Result<remote::RemoteCommands> {
        net::send_json(
            self.req(
                Method::GET,
                &format!(
                    "/remote/listen?device={}&name={}&after={after}",
                    net::percent_encode(device),
                    net::percent_encode(name)
                ),
            )
            .timeout(std::time::Duration::from_secs(remote::WAIT_SECS + 15)),
        )
        .await
    }

    /// TV: what it plays now.
    pub async fn remote_report(&self, device: &str, report: &remote::RemoteReport) -> Result<()> {
        net::send(
            self.req(
                Method::PUT,
                &format!("/remote/devices/{}/state", net::percent_encode(device)),
            )
            .json(report),
        )
        .await?;
        Ok(())
    }

    /// TV: no longer there (closed, or another profile).
    pub async fn remote_leave(&self, device: &str) -> Result<()> {
        net::send(self.req(
            Method::DELETE,
            &format!("/remote/devices/{}", net::percent_encode(device)),
        ))
        .await?;
        Ok(())
    }

    /// TV: how a phone on its network reaches it directly (see [`remote::direct`]).
    pub async fn remote_direct(&self, device: &str, direct: &remote::RemoteDirect) -> Result<()> {
        net::send(
            self.req(
                Method::PUT,
                &format!("/remote/devices/{}/direct", net::percent_encode(device)),
            )
            .json(direct),
        )
        .await?;
        Ok(())
    }

    /// Phone: my TVs there now, and how to reach each directly when it can be.
    pub async fn remote_devices(&self) -> Result<Vec<remote::RemoteDeviceEntry>> {
        net::send_json(self.req(Method::GET, "/remote/devices")).await
    }

    /// Phone: asks a TV to do something.
    pub async fn remote_command(
        &self,
        device: &str,
        command: &remote::RemoteCommand,
    ) -> Result<()> {
        net::send(
            self.req(
                Method::POST,
                &format!("/remote/devices/{}/commands", net::percent_encode(device)),
            )
            .json(command),
        )
        .await?;
        Ok(())
    }

    /// Phone: the TV's state once its `version` differs from `after`, or after about 25 s.
    pub async fn remote_state(&self, device: &str, after: u64) -> Result<remote::RemoteState> {
        net::send_json(
            self.req(
                Method::GET,
                &format!(
                    "/remote/devices/{}/state?after={after}",
                    net::percent_encode(device)
                ),
            )
            .timeout(std::time::Duration::from_secs(remote::WAIT_SECS + 15)),
        )
        .await
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }

    pub fn server_id(&self) -> &str {
        &self.server_id
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    /// Links (or creates) the caller's Seerr account. 404 when the bridge is not configured.
    pub async fn seerr_bridge(&self) -> Result<SeerrBridgeInfo> {
        net::send_json(self.req(Method::GET, "/seerr")).await
    }

    pub async fn me(&self) -> Result<Me> {
        net::send_json(self.req(Method::GET, "/me")).await
    }

    /// `me` with the account's linked sign-ins ("Also signed in as …").
    pub async fn me_with_identities(&self) -> Result<MeWithIdentities> {
        net::send_json(self.req(Method::GET, "/me")).await
    }

    /// The sign-ins of my AlwyWatch account (one entry: nothing linked).
    pub async fn links(&self) -> Result<Vec<LinkedIdentity>> {
        net::send_json(self.req(Method::GET, "/me/links")).await
    }

    /// Makes my account and the account of `token` on `server_id` (another served server, the
    /// same person) one AlwyWatch account. Idempotent. Afterwards read [`KeepClient::me`]
    /// again: `user_key` may have changed (see `docs/identity-apps.md`).
    pub async fn link(&self, server_id: &str, token: &str) -> Result<Vec<LinkedIdentity>> {
        net::send_json(self.req(Method::POST, "/me/links").json(&LinkRequest {
            server_id: server_id.to_owned(),
            token: token.to_owned(),
        }))
        .await
    }

    /// Separates one of my sign-ins (not the canonical one): it becomes a new, empty account.
    pub async fn unlink(&self, user_key: &str) -> Result<Vec<LinkedIdentity>> {
        net::send_json(self.req(
            Method::DELETE,
            &format!("/me/links/{}", net::percent_encode(user_key)),
        ))
        .await
    }

    /// My settings shared across my devices (opaque key/values, see the core's settings sync).
    pub async fn settings(&self) -> Result<std::collections::HashMap<String, String>> {
        net::send_json(self.req(Method::GET, "/me/settings")).await
    }

    /// Upserts some of my shared settings.
    pub async fn set_settings(
        &self,
        values: &std::collections::HashMap<String, String>,
    ) -> Result<()> {
        net::send(self.req(Method::PUT, "/me/settings").json(values)).await?;
        Ok(())
    }

    /// Chooses my display name (validated by the server like
    /// [`profile::clean_display_name`]); returns my updated profile.
    pub async fn set_display_name(&self, name: &str) -> Result<Me> {
        net::send_json(self.req(Method::PUT, "/me/name").json(&DisplayNameRequest {
            name: name.to_owned(),
        }))
        .await
    }

    /// Ends the one-time welcome step for this account (Continue or Skip); idempotent.
    pub async fn mark_profile_set(&self) -> Result<Me> {
        net::send_json(self.req(Method::POST, "/me/profile-done")).await
    }

    /// Back to my media-server name.
    pub async fn reset_display_name(&self) -> Result<Me> {
        net::send_json(self.req(Method::DELETE, "/me/name")).await
    }

    /// Chooses a built-in avatar (an id of [`profile::avatar_presets`]).
    pub async fn set_avatar_preset(&self, preset: &str) -> Result<Me> {
        net::send_json(self.req(Method::PUT, "/me/avatar").json(&AvatarChoice {
            preset: preset.to_owned(),
        }))
        .await
    }

    /// Uploads my custom avatar: a square picture (512×512 at most, 512 KiB at most) of
    /// `content_type` `image/jpeg`, `image/png` or `image/webp`.
    pub async fn upload_avatar(&self, bytes: Vec<u8>, content_type: &str) -> Result<Me> {
        net::send_json(
            self.req(Method::PUT, "/me/avatar")
                .header("Content-Type", content_type)
                .body(bytes),
        )
        .await
    }

    /// Back to the default avatar (my initial on a colour).
    pub async fn remove_avatar(&self) -> Result<Me> {
        net::send_json(self.req(Method::DELETE, "/me/avatar")).await
    }

    /// URL of a user's custom avatar (`Avatar::custom_version`); fetch it with
    /// [`KeepClient::auth_headers`] (it is not public).
    pub fn avatar_url(&self, user_key: &str, version: u32) -> String {
        format!(
            "{}/v1/users/{}/avatar?v={version}",
            self.base,
            net::percent_encode(user_key)
        )
    }

    /// The headers every signed-in call sends (name, value): for fetching avatars.
    pub fn auth_headers(&self) -> Vec<(String, String)> {
        vec![
            ("Authorization".into(), format!("Bearer {}", self.token)),
            (SERVER_HEADER.into(), self.server_id.clone()),
        ]
    }

    pub async fn leaving_soon(&self) -> Result<Vec<LeavingItem>> {
        net::send_json(self.req(Method::GET, "/leaving-soon")).await
    }

    /// Most urgent items I have not voted on yet (swipe mode).
    pub async fn triage(&self, limit: u32) -> Result<Vec<LeavingItem>> {
        net::send_json(self.req(Method::GET, &format!("/triage?limit={limit}"))).await
    }

    /// A keep limit of my account (409) comes back as [`net::Error::Invalid`] saying it.
    pub async fn vote(&self, key: &str, vote: &VoteRequest) -> Result<LeavingItem> {
        Self::send_said(
            self.req(Method::PUT, &format!("/votes/{}", net::percent_encode(key)))
                .json(vote),
        )
        .await
    }

    /// The keep entry of a title that is in no deletion list, to vote on it.
    pub async fn keep_entry(&self, title: &TitleLookup) -> Result<LeavingItem> {
        Self::send_said(self.req(Method::POST, "/keep-entry").json(title)).await
    }

    pub async fn unvote(&self, key: &str) -> Result<LeavingItem> {
        Self::send_said(self.req(
            Method::DELETE,
            &format!("/votes/{}", net::percent_encode(key)),
        ))
        .await
    }

    pub async fn admin_users(&self) -> Result<Vec<AdminUser>> {
        net::send_json(self.req(Method::GET, "/admin/users")).await
    }

    /// Seerr's users (admins), to link AlwyWatch users to them.
    pub async fn admin_seerr_users(&self) -> Result<Vec<KeepSeerrUser>> {
        net::send_json(self.req(Method::GET, "/admin/seerr-users")).await
    }

    /// Admins: what the server is connected to.
    pub async fn admin_status(&self) -> Result<ServerStatus> {
        net::send_json(self.req(Method::GET, "/admin/status")).await
    }

    /// Admins: what plays now and the live graphs (`server`: an id or "all").
    pub async fn admin_dashboard_live(&self, server: &str) -> Result<dashboard::Live> {
        net::send_json(self.req(
            Method::GET,
            &format!(
                "/admin/dashboard/live?server={}",
                net::percent_encode(server)
            ),
        ))
        .await
    }

    /// Admins: who watched what over the last `days` days (`tz`: the viewer's offset from
    /// UTC in minutes, east positive, for the dates of the history).
    pub async fn admin_dashboard_stats(
        &self,
        server: &str,
        days: u32,
        tz: i32,
    ) -> Result<dashboard::Stats> {
        net::send_json(self.req(
            Method::GET,
            &format!(
                "/admin/dashboard/stats?server={}&days={days}&tz={tz}",
                net::percent_encode(server)
            ),
        ))
        .await
    }

    /// The bytes of a dashboard image (a poster or avatar reference from [`dashboard::Live`] or
    /// [`dashboard::Stats`]); public https references (Plex avatars) are fetched as they are.
    pub async fn admin_dashboard_image(&self, server: &str, img: &str) -> Result<Vec<u8>> {
        let url = self.admin_dashboard_image_url(server, img);
        let mut req = self.http.get(&url);
        if !img.starts_with("https://") {
            for (name, value) in self.auth_headers() {
                req = req.header(name, value);
            }
        }
        let res = net::send(req).await?;
        Ok(res.bytes().await?.to_vec())
    }

    /// The URL of a dashboard image (fetch it with [`Self::auth_headers`]); public https
    /// references come back as they are.
    pub fn admin_dashboard_image_url(&self, server: &str, img: &str) -> String {
        if img.starts_with("https://") {
            return img.to_owned();
        }
        format!(
            "{}/v1/admin/dashboard/image?server={}&img={}",
            self.base,
            net::percent_encode(server),
            net::percent_encode(img)
        )
    }

    /// Admins: keep-forever counts per person and their overlaps.
    pub async fn admin_forever(&self) -> Result<ForeverStats> {
        net::send_json(self.req(Method::GET, "/admin/forever")).await
    }

    /// Links a user's requests to an existing Seerr user (None: back to automatic).
    pub async fn admin_link_seerr(
        &self,
        user_key: &str,
        seerr_user_id: Option<i64>,
    ) -> Result<AdminUser> {
        net::send_json(
            self.req(
                Method::PUT,
                &format!("/admin/users/{}/seerr", net::percent_encode(user_key)),
            )
            .json(&SeerrLinkRequest { seerr_user_id }),
        )
        .await
    }

    pub async fn admin_set_rights(&self, user_key: &str, rights: &Rights) -> Result<AdminUser> {
        net::send_json(
            self.req(
                Method::PUT,
                &format!("/admin/users/{}/rights", net::percent_encode(user_key)),
            )
            .json(rights),
        )
        .await
    }

    pub async fn admin_countdown(
        &self,
        collection_id: i64,
        req: &CountdownRequest,
    ) -> Result<CountdownResult> {
        net::send_json(
            self.req(
                Method::POST,
                &format!("/admin/collections/{collection_id}/countdown"),
            )
            .json(req),
        )
        .await
    }
}

/// The Leaving soon entry of a title page's item: the same item on the caller's server, else
/// the same TMDB or TVDB id with the same kind ("movie" or "show"). Items not in the list are
/// not scheduled for deletion.
pub fn leaving_entry<'a>(
    list: &'a [LeavingItem],
    item_id: &str,
    kind: &str,
    tmdb: Option<&str>,
    tvdb: Option<&str>,
) -> Option<&'a LeavingItem> {
    let same = |a: &Option<String>, b: Option<&str>| matches!((a.as_deref(), b), (Some(x), Some(y)) if !x.is_empty() && x == y);
    list.iter()
        .find(|i| i.server_item_id.as_deref() == Some(item_id))
        .or_else(|| {
            list.iter()
                .find(|i| i.kind == kind && (same(&i.tmdb_id, tmdb) || same(&i.tvdb_id, tvdb)))
        })
}

/// Still to review by the caller: no choice of theirs yet, and a deletion date still set
/// (not kept forever or until watched). The swipe queue and the home's Leaving soon row.
pub fn needs_review(i: &LeavingItem) -> bool {
    i.my_vote.is_none() && i.effective_deletion_date.is_some()
}

/// What the Leaving soon lists show: titles in a deletion list, and the kept ones. A title in
/// no list with only "a while" or "I don't care" on it is neither leaving nor kept (the
/// server sends it for its own page).
pub fn leaving_or_kept(list: Vec<LeavingItem>) -> Vec<LeavingItem> {
    list.into_iter()
        .filter(|i| {
            i.listed || matches!(i.protection, Protection::Forever | Protection::UntilWatched)
        })
        .collect()
}

#[cfg(test)]
mod leaving_entry_tests {
    use super::*;

    fn item(key: &str, kind: &str, server: Option<&str>, tmdb: Option<&str>) -> LeavingItem {
        LeavingItem {
            key: key.into(),
            title: key.into(),
            year: None,
            kind: kind.into(),
            poster_url: None,
            tmdb_id: tmdb.map(Into::into),
            tvdb_id: None,
            server_item_id: server.map(Into::into),
            collection_id: None,
            collection_title: None,
            collection_active: false,
            deletion_date: None,
            effective_deletion_date: None,
            protection: Protection::None,
            my_vote: None,
            counts: VoteCounts::default(),
            listed: true,
            size_bytes: None,
        }
    }

    #[test]
    fn to_review_is_unvoted_and_still_dated() {
        let mut open = item("a", "movie", None, None);
        open.effective_deletion_date = Some(100);
        let mut voted = open.clone();
        voted.my_vote = Some(MyVote {
            kind: VoteKind::DontCare,
            until: None,
            reminder_days: None,
            reason: None,
            created_at: 0,
        });
        // Kept forever or until watched by others: no date, nothing to decide.
        let kept = item("c", "movie", None, None);
        assert!(needs_review(&open));
        assert!(!needs_review(&voted));
        assert!(!needs_review(&kept));
    }

    #[test]
    fn by_server_item_then_provider_id_of_the_same_kind() {
        let list = vec![
            item("a", "movie", Some("jf1"), Some("10")),
            item("b", "show", None, Some("20")),
            item("c", "movie", None, Some("20")),
        ];
        assert_eq!(
            leaving_entry(&list, "jf1", "movie", None, None)
                .unwrap()
                .key,
            "a"
        );
        assert_eq!(
            leaving_entry(&list, "x", "movie", Some("20"), None)
                .unwrap()
                .key,
            "c"
        );
        assert_eq!(
            leaving_entry(&list, "x", "show", Some("20"), None)
                .unwrap()
                .key,
            "b"
        );
        assert!(leaving_entry(&list, "x", "movie", Some(""), None).is_none());
        assert!(leaving_entry(&list, "x", "movie", None, None).is_none());
    }
}

#[cfg(test)]
mod said_tests {
    use super::*;

    fn body(v: serde_json::Value) -> Vec<u8> {
        v.to_string().into_bytes()
    }

    #[test]
    fn a_refusal_that_explains_itself_is_shown_and_a_lost_sign_in_stays_one() {
        let said = |status, v| said_error(status, &body(v));
        // The server's own words, whatever the status the page could show them for.
        for status in [400, 403, 409, 422, 429, 501, 502] {
            assert_eq!(
                said(
                    status,
                    serde_json::json!({"error": "vous pouvez garder 7 jours au plus"})
                ),
                net::Error::invalid("vous pouvez garder 7 jours au plus"),
                "{status}"
            );
        }
        // The sign-in itself: sign in again, or try another sign-in.
        for (status, code) in [(401, CODE_SIGNED_OUT), (403, CODE_NOT_ALLOWED)] {
            assert_eq!(
                said(
                    status,
                    serde_json::json!({"error": "connexion terminée", "code": code})
                ),
                net::Error::Unauthorized
            );
        }
        // Any 401, even without a code (an older server, a proxy).
        assert_eq!(
            said(401, serde_json::json!({"error": "x"})),
            net::Error::Unauthorized
        );
        assert_eq!(said_error(401, b""), net::Error::Unauthorized);
        // No message, or one the page has nothing to show for: by the status.
        assert_eq!(
            said_error(409, b"<html>"),
            net::Error::Status { status: 409 }
        );
        assert_eq!(
            said(409, serde_json::json!({"error": " "})),
            net::Error::Status { status: 409 }
        );
        assert_eq!(
            said(404, serde_json::json!({"error": "no such item"})),
            net::Error::NotFound
        );
        assert_eq!(
            said(500, serde_json::json!({"error": "x"})),
            net::Error::Status { status: 500 }
        );
    }

    #[test]
    fn every_call_asks_for_the_apps_language() {
        net::init_tls();
        let http = Client::new();
        let k = KeepClient::new(http.clone(), "https://watch.example.org/", "srv", "tok");
        let r = k.req(Method::GET, "/me").build().unwrap();
        assert_eq!(r.url().as_str(), "https://watch.example.org/v1/me");
        assert_eq!(r.headers()["accept-language"], i18n::language());
        assert_eq!(r.headers()[SERVER_HEADER], "srv");
        let r = KeepClient::public(&http, Method::GET, "https://watch.example.org", "/servers")
            .build()
            .unwrap();
        assert_eq!(r.headers()["accept-language"], i18n::language());
    }
}
