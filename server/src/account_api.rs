// SPDX-License-Identifier: AGPL-3.0-or-later
//! HTTP side of AlwyWatch accounts (see `accounts.rs`, docs/keep-protocol.md "Accounts").
//!
//! An account session (`Authorization: Bearer aws_…`, no `X-AlwyWatch-Server`) reaches the
//! account itself, the person's profile and synced settings, and Quick Connect approvals;
//! keep votes, rooms and Seerr still need a media-server sign-in.

use axum::Json;
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use i18n::tr_in;
use serde::{Deserialize, Serialize};

use keep_service::ServerType;
use keep_service::account::{
    AccountOptions, AccountView, Approved, EmailChange, ForgotRequest, LinkedView, PasskeyView,
    ResetRequest, SessionView, SignedIn,
};

use crate::accounts::{self, AccountError, AccountRow, SESSION_PREFIX};
use crate::api::{Caller, Error};
use crate::auth::AuthError;
use crate::config::Registration;
use crate::keep::Shared;

const SERVER_HEADER: &str = "x-alwywatch-server";

fn internal(e: impl ToString) -> Error {
    let lang = crate::lang::current();
    let msg = e.to_string();
    eprintln!("[account] internal error: {msg}");
    Error::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        tr_in!(lang, "internal error"),
    )
}

fn too_many() -> Error {
    let lang = crate::lang::current();
    Error::new(
        StatusCode::TOO_MANY_REQUESTS,
        tr_in!(lang, "too many attempts, try again in a few minutes"),
    )
}

fn account_err(e: AccountError) -> Error {
    let lang = crate::lang::current();
    match e {
        AccountError::PasswordTooShort => Error::new(
            StatusCode::BAD_REQUEST,
            tr_in!(
                lang,
                "the password needs at least {n} characters",
                n = accounts::MIN_PASSWORD
            ),
        ),
        AccountError::PasswordTooLong => Error::new(
            StatusCode::BAD_REQUEST,
            tr_in!(lang, "this password is too long"),
        ),
        AccountError::BadUsername => Error::new(
            StatusCode::BAD_REQUEST,
            tr_in!(
                lang,
                "a username has 3 to 32 letters, digits, dots, dashes or underscores"
            ),
        ),
        AccountError::CantStorePassword => internal("could not hash a password"),
        AccountError::UsernameTaken => {
            Error::new(StatusCode::CONFLICT, tr_in!(lang, "this username is taken"))
        }
        AccountError::Db(e) => internal(e),
    }
}

fn bearer(h: &HeaderMap) -> Option<&str> {
    h.get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|t| !t.is_empty())
}

/// A signed-in AlwyWatch account session.
pub struct Session {
    pub account: AccountRow,
    /// The session's id (see `accounts::SessionRow::id`).
    pub id: String,
}

impl FromRequestParts<Shared> for Session {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, s: &Shared) -> Result<Self, Error> {
        let lang = crate::lang::current();
        let token = bearer(&parts.headers)
            .filter(|t| t.starts_with(SESSION_PREFIX))
            .ok_or(Error::new(
                StatusCode::UNAUTHORIZED,
                tr_in!(lang, "sign in to your AlwyWatch account"),
            ))?;
        let ip = crate::limit::client(&parts.headers);
        if s.limits.failed_auth.blocked(&ip) {
            return Err(too_many());
        }
        match s.db.session(token).map_err(internal)? {
            Some((account, id)) => Ok(Session { account, id }),
            None => {
                s.limits.failed_auth.hit(&ip);
                Err(Error::new(
                    StatusCode::UNAUTHORIZED,
                    tr_in!(lang, "this sign-in has ended, sign in again"),
                ))
            }
        }
    }
}

/// Whoever is signed in, with a media-server sign-in or an account session: the person.
pub struct Person {
    pub user_key: String,
    /// The account of the session, or the person's account (if any) for a media sign-in.
    pub account: Option<AccountRow>,
    /// The media sign-in, when the request came with one.
    pub media: Option<crate::auth::Identity>,
}

impl FromRequestParts<Shared> for Person {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, s: &Shared) -> Result<Self, Error> {
        if parts.headers.contains_key(SERVER_HEADER) {
            let Caller(id) = Caller::from_request_parts(parts, s).await?;
            let account = s.db.account_of_person(&id.user_key).map_err(internal)?;
            return Ok(Person {
                user_key: id.user_key.clone(),
                account,
                media: Some(id),
            });
        }
        let Session { account, .. } = Session::from_request_parts(parts, s).await?;
        Ok(Person {
            user_key: account.person.clone(),
            account: Some(account),
            media: None,
        })
    }
}

/// An AlwyWatch admin, signed in with a media sign-in (as [`Admin`]) or with an account session
/// whose person has a recent admin sign-in on a server still served (the rule a linked
/// sign-in gets). For account-level admin actions (invitations): the identity's `user_key` is
/// the person; its `signed_in_key` names the account, so no media-server admin check passes
/// through it.
pub struct AccountAdmin(pub crate::auth::Identity);

impl FromRequestParts<Shared> for AccountAdmin {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, s: &Shared) -> Result<Self, Error> {
        let lang = crate::lang::current();
        if parts.headers.contains_key(SERVER_HEADER) {
            let crate::api::Admin(id) = crate::api::Admin::from_request_parts(parts, s).await?;
            return Ok(AccountAdmin(id));
        }
        let Session { account, .. } = Session::from_request_parts(parts, s).await?;
        let ids = s.db.identities_of(&account.person).map_err(internal)?;
        let now = crate::db::now();
        let admin = ids
            .iter()
            .find(|i| {
                i.is_admin
                    && now - i.last_seen < crate::api::LINKED_ADMIN_FRESH
                    && s.config.server(&i.server_id).is_some()
            })
            .cloned()
            .ok_or(Error::not_allowed(tr_in!(lang, "administrators only")))?;
        let name =
            s.db.person_name(&account.person)
                .map_err(internal)?
                .unwrap_or_else(|| admin.media_name.clone());
        Ok(AccountAdmin(crate::auth::Identity {
            user_key: account.person.clone(),
            signed_in_key: format!("account:{}", account.id),
            user_id: admin.user_id,
            name,
            media_name: admin.media_name,
            avatar: Default::default(),
            server_id: admin.server_id,
            kind: admin.kind,
            is_admin: true,
            identities: ids,
        }))
    }
}

// ----- what the server offers ---------------------------------------------------------------

pub async fn options(State(s): State<Shared>) -> Json<AccountOptions> {
    let a = &s.config.accounts;
    Json(AccountOptions {
        registration: match a.registration {
            Registration::Invite => "invite",
            Registration::Open => "open",
            Registration::Closed => "closed",
        }
        .into(),
        passkeys: a.rp.is_some(),
        pocketid: a.pocketid.is_some(),
        password_reset: a.mail.is_some() && crate::invites::site(&s).is_some(),
    })
}

// ----- sign-up and sign-in ------------------------------------------------------------------

fn view(s: &Shared, a: &AccountRow, current: Option<&str>) -> Result<AccountView, Error> {
    let db = &s.db;
    Ok(AccountView {
        id: a.id.clone(),
        username: a.username.clone(),
        name: db
            .person_name(&a.person)
            .map_err(internal)?
            .or_else(|| a.username.clone())
            .unwrap_or_default(),
        user_key: a.person.clone(),
        has_password: a.has_password,
        email: a.email.clone(),
        passkeys: db
            .passkeys(&a.id)
            .map_err(internal)?
            .into_iter()
            .map(|p| PasskeyView {
                id: p.cred_id,
                name: p.name,
                created: p.created,
                last_used: p.last_used,
            })
            .collect(),
        pocketid: db.has_oidc(&a.id).map_err(internal)?,
        sessions: db
            .sessions(&a.id)
            .map_err(internal)?
            .into_iter()
            .map(|x| SessionView {
                current: current == Some(x.id.as_str()),
                id: x.id,
                device: x.device,
                created: x.created,
                last_seen: x.last_seen,
            })
            .collect(),
        linked: db
            .identities_of(&a.person)
            .map_err(internal)?
            .into_iter()
            .map(|i| LinkedView {
                server_id: i.server_id,
                kind: format!("{:?}", i.kind).to_lowercase(),
                name: i.media_name,
            })
            .collect(),
        media_sign_in: !a.media_locked,
    })
}

fn signed_in(s: &Shared, a: &AccountRow, device: &str) -> Result<Json<SignedIn>, Error> {
    let token = s.db.new_session(&a.id, device).map_err(internal)?;
    let current = accounts::sha256_hex(token.as_bytes())[..12].to_owned();
    Ok(Json(SignedIn {
        account: view(s, a, Some(&current))?,
        token,
        jellyfin: None,
    }))
}

#[derive(Deserialize)]
pub struct Register {
    username: String,
    password: String,
    #[serde(default)]
    invite: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    device: String,
}

/// An optional email address as typed: trimmed, None when empty, refused when not one.
fn email_of(e: Option<&str>) -> Result<Option<String>, Error> {
    match e.map(str::trim).filter(|e| !e.is_empty()) {
        None => Ok(None),
        Some(e) if crate::mail::valid_address(e) => Ok(Some(e.to_owned())),
        Some(e) => {
            let lang = crate::lang::current();
            Err(Error::new(
                StatusCode::BAD_REQUEST,
                tr_in!(lang, "'{address}' is not an email address", address = e),
            ))
        }
    }
}

/// Password hashing takes tens of milliseconds of CPU: off the async workers, so it never holds
/// other requests up.
async fn hash_off(password: &str) -> Result<String, Error> {
    let pw = password.to_owned();
    tokio::task::spawn_blocking(move || accounts::hash_password(&pw))
        .await
        .map_err(internal)?
        .map_err(account_err)
}

/// `verify_password` off the async workers; without a hash it takes as long and says no.
async fn verify_off(hash: Option<String>, password: &str) -> bool {
    let pw = password.to_owned();
    tokio::task::spawn_blocking(move || match hash {
        Some(h) => accounts::verify_password(&h, &pw),
        None => {
            accounts::verify_nothing(&pw);
            false
        }
    })
    .await
    .unwrap_or(false)
}

/// `POST /v1/account/register`: a new account with a password (and a new person).
pub async fn register(
    State(s): State<Shared>,
    headers: HeaderMap,
    Json(r): Json<Register>,
) -> Result<Json<SignedIn>, Error> {
    let lang = crate::lang::current();
    let ip = crate::limit::client(&headers);
    if s.limits.account_signups.blocked(&ip) {
        return Err(too_many());
    }
    let username = r.username.trim().to_owned();
    accounts::check_username(&username).map_err(account_err)?;
    accounts::check_password(&r.password).map_err(account_err)?;
    let email = email_of(r.email.as_deref())?;
    // Whether this person may sign up at all comes first: nothing about which usernames exist
    // is said to someone who can't.
    let code = r
        .invite
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_owned);
    let invite = match &code {
        Some(c) => s.db.invite(c).map_err(internal)?,
        None => None,
    };
    match s.config.accounts.registration {
        Registration::Closed => {
            return Err(Error::new(
                StatusCode::FORBIDDEN,
                tr_in!(lang, "new accounts are not open on this server"),
            ));
        }
        Registration::Invite if invite.is_none() => {
            s.limits.account_signups.hit(&ip);
            return Err(Error::new(
                StatusCode::FORBIDDEN,
                tr_in!(lang, "this invitation is unknown, used up or expired"),
            ));
        }
        _ => {}
    }
    // Only failures count towards the limit (probing for usernames, or for invitations): a
    // family joining one evening on the same home connection must not be stopped at five.
    if s.db
        .account_by_username(&username)
        .map_err(internal)?
        .is_some()
    {
        s.limits.account_signups.hit(&ip);
        return Err(account_err(AccountError::UsernameTaken));
    }
    // From here on it runs to its end even if the client goes away: a Jellyfin login made
    // halfway, with nobody left to finish or undo it, must never happen.
    let task = tokio::spawn(make_account(
        s.clone(),
        username,
        r.password,
        code.filter(|_| invite.is_some()),
        invite,
        email,
        r.device,
    ));
    let made = task.await.map_err(internal)?;
    if made.is_err() {
        s.limits.account_signups.hit(&ip);
    }
    made
}

async fn make_account(
    s: Shared,
    username: String,
    password: String,
    code: Option<String>,
    invite: Option<accounts::InviteRow>,
    email: Option<String>,
    device: String,
) -> Result<Json<SignedIn>, Error> {
    let lang = crate::lang::current();
    // The invitation is taken first (only one sign-up can have its last use), and given back
    // if anything below fails.
    if let Some(c) = &code
        && !s.db.use_invite_for(c, &username).map_err(internal)?
    {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            tr_in!(lang, "this invitation is unknown, used up or expired"),
        ));
    }
    let give_back = |s: &Shared| {
        if let Some(c) = &code
            && let Err(e) = s.db.unuse_invite(c, &username)
        {
            eprintln!("[invite] could not give an invitation back: {e}");
        }
    };
    let hash = match hash_off(&password).await {
        Ok(h) => h,
        Err(e) => {
            give_back(&s);
            return Err(e);
        }
    };
    let jellyfin = match &invite {
        Some(i) => match crate::invites::make_jellyfin_login(&s, i, &username, &password).await {
            Ok(j) => j,
            Err(e) => {
                give_back(&s);
                return Err(e);
            }
        },
        None => None,
    };
    let a = match s
        .db
        .create_account(Some(&username), Some(&hash), None, &username)
    {
        Ok(a) => a,
        Err(e) => {
            if let Some((server, key, id)) = &jellyfin {
                crate::invites::remove_jellyfin_login(&s, server, key, id).await;
            }
            give_back(&s);
            return Err(account_err(e));
        }
    };
    s.db.log(&a.person, "account", "created with a password");
    if email.is_some() {
        s.db.set_email(&a.id, email.as_deref()).map_err(internal)?;
    }
    let mut new_login = None;
    if let Some((server, key, _)) = &jellyfin {
        match crate::invites::join_jellyfin_login(&s, server, key, &a.person, &username, &password)
            .await
        {
            Ok(()) => {
                s.db.log(
                    &a.person,
                    "account",
                    &format!("Jellyfin login made on {}", server.name),
                );
            }
            // The login exists with its access; the app signs in to it right after, which
            // links it like any sign-in.
            Err(e) => eprintln!("[invite] the new Jellyfin login could not join its account: {e}"),
        }
        new_login = Some(keep_service::account::NewJellyfinLogin {
            server_id: server.id.clone(),
            name: server.name.clone(),
            url: server.public_url.clone(),
            username: username.clone(),
        });
    }
    // Linking may have changed the account's person: read it again.
    let a = s.db.account(&a.id).map_err(internal)?.unwrap_or(a);
    let Json(mut out) = signed_in(&s, &a, &device)?;
    out.jellyfin = new_login;
    Ok(Json(out))
}

#[derive(Deserialize)]
pub struct Login {
    username: String,
    password: String,
    #[serde(default)]
    device: String,
}

/// `POST /v1/account/login`.
pub async fn login(
    State(s): State<Shared>,
    headers: HeaderMap,
    Json(r): Json<Login>,
) -> Result<Json<SignedIn>, Error> {
    let lang = crate::lang::current();
    let ip = crate::limit::client(&headers);
    let user = format!("u:{}", r.username.trim().to_lowercase());
    // Per address, and per username across all addresses with a much higher bar: a stranger
    // guessing someone's password doesn't lock the owner out (their address has its own
    // count), and guessing it from many addresses together stays far too slow.
    if s.limits.account_logins.blocked(&ip) || s.limits.username_logins.blocked(&user) {
        return Err(too_many());
    }
    let found =
        s.db.account_by_username(r.username.trim())
            .map_err(internal)?;
    let ok = verify_off(found.as_ref().and_then(|(_, h)| h.clone()), &r.password).await;
    let Some((a, _)) = found.filter(|_| ok) else {
        s.limits.account_logins.hit(&ip);
        s.limits.username_logins.hit(&user);
        return Err(Error::new(
            StatusCode::UNAUTHORIZED,
            tr_in!(lang, "wrong username or password"),
        ));
    };
    let mut out = signed_in(&s, &a, &r.device)?;
    out.0.jellyfin = same_name_jellyfin(&s, &a, r.username.trim());
    Ok(out)
}

/// The person's Jellyfin login with this account's username on one of this server's Jellyfin
/// servers (an invitation makes it with the same username and password): a new device signs
/// in to it with the password just typed, as right after sign-up. Only such a login: trying the
/// password on any other could count failed sign-ins against it, and Jellyfin locks users out
/// after a few.
fn same_name_jellyfin(
    s: &Shared,
    a: &AccountRow,
    username: &str,
) -> Option<keep_service::account::NewJellyfinLogin> {
    let ids = s.db.identities_of(&a.person).ok()?;
    ids.iter()
        .filter(|i| i.kind == ServerType::Jellyfin && i.media_name.eq_ignore_ascii_case(username))
        .find_map(|i| {
            let server = s
                .config
                .servers
                .iter()
                .find(|x| x.id == i.server_id && x.kind == ServerType::Jellyfin)?;
            Some(keep_service::account::NewJellyfinLogin {
                server_id: server.id.clone(),
                name: server.name.clone(),
                url: server.public_url.clone(),
                username: i.media_name.clone(),
            })
        })
}

/// `POST /v1/account/logout`: ends this session.
pub async fn logout(State(s): State<Shared>, session: Session) -> Result<StatusCode, Error> {
    s.db.end_session(&session.account.id, &session.id)
        .map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, Default)]
pub struct DeleteAccount {
    #[serde(default)]
    password: Option<String>,
}

/// `POST /v1/account/delete`: deletes the account for good (see `Db::delete_account`). An
/// account with a password needs it again: a session left open on a device is not enough.
pub async fn delete_account(
    State(s): State<Shared>,
    headers: HeaderMap,
    session: Session,
    Json(r): Json<DeleteAccount>,
) -> Result<StatusCode, Error> {
    let lang = crate::lang::current();
    let a = &session.account;
    if let Some(hash) = s.db.password_hash(&a.id).map_err(internal)? {
        let ip = crate::limit::client(&headers);
        if s.limits.account_logins.blocked(&ip) {
            return Err(too_many());
        }
        if !verify_off(Some(hash), r.password.as_deref().unwrap_or("")).await {
            s.limits.account_logins.hit(&ip);
            return Err(Error::new(
                StatusCode::FORBIDDEN,
                tr_in!(lang, "the password is wrong"),
            ));
        }
    }
    if let Some(person) = s.db.delete_account(a).map_err(internal)? {
        crate::api::forget_avatar_file(&s, &person).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /v1/account`.
pub async fn me(State(s): State<Shared>, session: Session) -> Result<Json<AccountView>, Error> {
    Ok(Json(view(&s, &session.account, Some(&session.id))?))
}

#[derive(Deserialize)]
pub struct Claim {
    username: String,
    password: String,
}

/// `POST /v1/account/claim` (media sign-in): adds a username and password to the person, so
/// they can also sign in without a media server (e.g. once Plex is gone).
pub async fn claim(
    State(s): State<Shared>,
    Caller(id): Caller,
    Json(r): Json<Claim>,
) -> Result<Json<AccountView>, Error> {
    let lang = crate::lang::current();
    if !s.limits.claims.allow(&id.user_key) {
        return Err(too_many());
    }
    let username = r.username.trim();
    accounts::check_username(username).map_err(account_err)?;
    accounts::check_password(&r.password).map_err(account_err)?;
    let hash = hash_off(&r.password).await?;
    let a = match s.db.account_of_person(&id.user_key).map_err(internal)? {
        Some(a) if a.media_locked => return Err(media_locked()),
        Some(a) => {
            s.db.set_username(&a.id, username).map_err(account_err)?;
            s.db.set_password(&a.id, Some(&hash)).map_err(internal)?;
            // A new password ends every session, as changing it does.
            s.db.end_other_sessions(&a.id, None).map_err(internal)?;
            s.db.account(&a.id).map_err(internal)?.ok_or(Error::new(
                StatusCode::NOT_FOUND,
                tr_in!(lang, "no such account"),
            ))?
        }
        None => {
            s.db.create_account(Some(username), Some(&hash), Some(&id.user_key), &id.name)
                .map_err(account_err)?
        }
    };
    Ok(Json(view(&s, &a, None)?))
}

#[derive(Deserialize, Default)]
pub struct FromMedia {
    #[serde(default)]
    device: String,
}

/// `POST /v1/account/session` (media sign-in): a session of the person's AlwyWatch account
/// for this device, making the account if the person has none yet. A media sign-in can already
/// set the account's password (`claim`), so this gives it nothing more; refused when the
/// account's owner turned media sign-ins off for it.
pub async fn session_from_media(
    State(s): State<Shared>,
    Caller(id): Caller,
    Json(r): Json<FromMedia>,
) -> Result<Json<SignedIn>, Error> {
    if !s.limits.claims.allow(&id.user_key) {
        return Err(too_many());
    }
    let a = match s.db.account_of_person(&id.user_key).map_err(internal)? {
        Some(a) if a.media_locked => return Err(media_locked()),
        Some(a) => a,
        None => {
            s.db.create_account(None, None, Some(&id.user_key), &id.name)
                .map_err(account_err)?
        }
    };
    signed_in(&s, &a, &r.device)
}

/// The account's owner turned media sign-ins off for it.
fn media_locked() -> Error {
    let lang = crate::lang::current();
    Error::new(
        StatusCode::FORBIDDEN,
        tr_in!(
            lang,
            "Plex and Jellyfin sign-ins are turned off for this AlwyWatch account: sign in to the account itself"
        ),
    )
}

#[derive(Deserialize)]
pub struct MediaSignIn {
    allowed: bool,
}

/// `PUT /v1/account/media-sign-in`: whether a Jellyfin/Plex sign-in of the person may act on
/// the account (set its username and password, sign new devices in to it). Never forced:
/// the owner's choice, offered once the account has a way of its own to sign in.
pub async fn set_media_sign_in(
    State(s): State<Shared>,
    session: Session,
    Json(r): Json<MediaSignIn>,
) -> Result<StatusCode, Error> {
    let lang = crate::lang::current();
    let a = &session.account;
    if !r.allowed && s.db.sign_in_methods(&a.id).map_err(internal)? == 0 {
        return Err(Error::new(
            StatusCode::CONFLICT,
            tr_in!(
                lang,
                "add a password, passkey or Pocket ID first: it would be your only way in"
            ),
        ));
    }
    s.db.set_media_locked(&a.id, !r.allowed).map_err(internal)?;
    s.db.log(
        &a.person,
        "account",
        if r.allowed {
            "media sign-ins turned on"
        } else {
            "media sign-ins turned off"
        },
    );
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /v1/account/password/forgot`: emails a link to set a new password to the accounts a
/// username or email address names. Always the same answer, sent before the email goes out:
/// neither the reply nor its timing says which accounts exist.
pub async fn forgot_password(
    State(s): State<Shared>,
    headers: HeaderMap,
    Json(r): Json<ForgotRequest>,
) -> Result<StatusCode, Error> {
    let lang = crate::lang::current();
    let ip = crate::limit::client(&headers);
    if !s.limits.password_resets.allow(&ip) {
        return Err(too_many());
    }
    if s.config.accounts.mail.is_none() || crate::invites::site(&s).is_none() {
        return Err(Error::new(
            StatusCode::NOT_IMPLEMENTED,
            tr_in!(
                lang,
                "this server can't send emails: ask the person who runs it to set a new password for you"
            ),
        ));
    }
    let login = r.login.trim().to_owned();
    if login.is_empty() || login.len() > 254 {
        return Ok(StatusCode::NO_CONTENT);
    }
    let lang = if r.lang.is_empty() {
        lang.to_owned()
    } else {
        r.lang
    };
    tokio::spawn(async move {
        let (Some(mailer), Some(site)) =
            (s.config.accounts.mail.as_ref(), crate::invites::site(&s))
        else {
            return;
        };
        let found = match s.db.accounts_to_reset(&login) {
            Ok(f) => f,
            Err(e) => return eprintln!("[account] forgot password: {e}"),
        };
        for a in found {
            let (Some(to), Some(username)) = (a.email.as_deref(), a.username.as_deref()) else {
                continue;
            };
            // One email every 5 minutes per account at most.
            let token = match s.db.new_reset(&a.id, 300) {
                Ok(Some(t)) => t,
                Ok(None) => continue,
                Err(e) => {
                    eprintln!("[account] forgot password: {e}");
                    continue;
                }
            };
            let link = format!("{site}/reset/{token}");
            let (subject, text, html) = reset_email(&lang, username, &link);
            match mailer.send(to, "AlwyWatch", &subject, text, html).await {
                Ok(()) => {
                    s.db.log(&a.person, "account", "password reset link emailed")
                }
                Err(e) => eprintln!("[account] a password reset email failed: {e}"),
            }
        }
    });
    Ok(StatusCode::NO_CONTENT)
}

/// The "forgot password" email: (subject, text, HTML).
fn reset_email(lang: &str, username: &str, link: &str) -> (String, String, String) {
    use crate::mail::esc;
    use i18n::tr_in;
    let subject = tr_in!(lang, "Set a new AlwyWatch password");
    let intro = tr_in!(
        lang,
        "Someone asked to set a new password for the AlwyWatch account “{username}”.",
        username = username
    );
    let button = tr_in!(lang, "Set a new password");
    let expiry = tr_in!(
        lang,
        "This link works once, for an hour. Devices signed in to the account are signed out."
    );
    let ignore = tr_in!(
        lang,
        "Not you? Ignore this email: your password stays as it is."
    );
    let button_text = tr_in!(lang, "{button}: {link}", button = button, link = link);
    let text = format!("{intro}\n\n{button_text}\n\n{expiry}\n{ignore}\n");
    let html = format!(
        "<!doctype html><html lang=\"{}\"><body style=\"margin:0;background:#f6f6f8;font-family:system-ui,\
         -apple-system,Segoe UI,Roboto,sans-serif\"><div style=\"max-width:520px;margin:0 auto;\
         padding:32px 20px\"><div style=\"background:#fff;border-radius:16px;padding:28px\">\
         <div style=\"font-size:22px;font-weight:700;margin-bottom:16px\">AlwyWatch</div>\
         <p style=\"font-size:16px;line-height:1.5;color:#222\">{}</p>\
         <p style=\"margin:28px 0\"><a href=\"{}\" style=\"background:#7c6cf0;color:#fff;\
         text-decoration:none;padding:12px 22px;border-radius:10px;font-weight:600;\
         display:inline-block\">{}</a></p>\
         <p style=\"font-size:13px;color:#777;line-height:1.5\">{}<br>{}</p>\
         <p style=\"font-size:12px;color:#999;word-break:break-all\">{}</p>\
         </div></div></body></html>",
        esc(lang),
        esc(&intro),
        esc(link),
        esc(&button),
        esc(&expiry),
        esc(&ignore),
        esc(link),
    );
    (subject, text, html)
}

/// `POST /v1/account/password/reset`: the emailed link's token and a new password. Every
/// device signed in to the account is signed out.
pub async fn reset_password(
    State(s): State<Shared>,
    headers: HeaderMap,
    Json(r): Json<ResetRequest>,
) -> Result<StatusCode, Error> {
    let lang = crate::lang::current();
    let ip = crate::limit::client(&headers);
    if s.limits.account_logins.blocked(&ip) {
        return Err(too_many());
    }
    // Before the link is used: a too-short password doesn't spend it.
    accounts::check_password(&r.password).map_err(account_err)?;
    let Some(id) = s.db.take_reset(&r.token).map_err(internal)? else {
        s.limits.account_logins.hit(&ip);
        return Err(Error::new(
            StatusCode::GONE,
            tr_in!(
                lang,
                "this link was already used or has expired: ask for a new one"
            ),
        ));
    };
    let hash = hash_off(&r.password).await?;
    s.db.set_password(&id, Some(&hash)).map_err(internal)?;
    s.db.end_other_sessions(&id, None).map_err(internal)?;
    if let Some(a) = s.db.account(&id).map_err(internal)? {
        s.db.log(&a.person, "account", "new password from an emailed link");
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `PUT /v1/account/email`: sets or removes where "forgot password" writes (asks for the
/// password when there is one: whoever holds a session must not be able to take the account
/// over with a reset sent to them).
pub async fn set_email(
    State(s): State<Shared>,
    headers: HeaderMap,
    session: Session,
    Json(r): Json<EmailChange>,
) -> Result<StatusCode, Error> {
    let lang = crate::lang::current();
    let a = &session.account;
    if let Some(hash) = s.db.password_hash(&a.id).map_err(internal)? {
        let ip = crate::limit::client(&headers);
        if s.limits.account_logins.blocked(&ip) {
            return Err(too_many());
        }
        if !verify_off(Some(hash), r.current.as_deref().unwrap_or("")).await {
            s.limits.account_logins.hit(&ip);
            return Err(Error::new(
                StatusCode::FORBIDDEN,
                tr_in!(lang, "the current password is wrong"),
            ));
        }
    }
    let email = email_of(r.email.as_deref())?;
    s.db.set_email(&a.id, email.as_deref()).map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct PasswordChange {
    #[serde(default)]
    current: Option<String>,
    new: String,
}

/// `PUT /v1/account/password`: sets or changes the password; other sessions end.
pub async fn set_password(
    State(s): State<Shared>,
    headers: HeaderMap,
    session: Session,
    Json(r): Json<PasswordChange>,
) -> Result<StatusCode, Error> {
    let lang = crate::lang::current();
    let a = &session.account;
    if let Some(hash) = s.db.password_hash(&a.id).map_err(internal)? {
        let ip = crate::limit::client(&headers);
        if s.limits.account_logins.blocked(&ip) {
            return Err(too_many());
        }
        if !verify_off(Some(hash), r.current.as_deref().unwrap_or("")).await {
            s.limits.account_logins.hit(&ip);
            return Err(Error::new(
                StatusCode::FORBIDDEN,
                tr_in!(lang, "the current password is wrong"),
            ));
        }
    }
    if a.username.is_none() {
        return Err(Error::new(
            StatusCode::BAD_REQUEST,
            tr_in!(lang, "choose a username first"),
        ));
    }
    let hash = hash_off(&r.new).await?;
    s.db.set_password(&a.id, Some(&hash)).map_err(internal)?;
    s.db.end_other_sessions(&a.id, Some(&session.id))
        .map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct Username {
    username: String,
}

/// `PUT /v1/account/username`.
pub async fn set_username(
    State(s): State<Shared>,
    session: Session,
    Json(r): Json<Username>,
) -> Result<StatusCode, Error> {
    let u = r.username.trim();
    accounts::check_username(u).map_err(account_err)?;
    s.db.set_username(&session.account.id, u)
        .map_err(account_err)?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /v1/account/sessions/{id}`: signs a device out.
pub async fn end_session(
    State(s): State<Shared>,
    session: Session,
    Path(id): Path<String>,
) -> Result<StatusCode, Error> {
    let lang = crate::lang::current();
    if s.db
        .end_session(&session.account.id, &id)
        .map_err(internal)?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Error::new(
            StatusCode::NOT_FOUND,
            tr_in!(lang, "no such session"),
        ))
    }
}

// ----- linking a media-server sign-in -------------------------------------------------------

#[derive(Deserialize)]
pub struct LinkMedia {
    server_id: String,
    token: String,
}

/// `POST /v1/account/link`: proves a Jellyfin/Plex sign-in (its token is checked with that
/// server, never stored) and merges it into the account's person.
pub async fn link_media(
    State(s): State<Shared>,
    headers: HeaderMap,
    session: Session,
    Json(r): Json<LinkMedia>,
) -> Result<Json<AccountView>, Error> {
    let lang = crate::lang::current();
    let person = session.account.person.clone();
    if !s.limits.links.allow(&person) {
        return Err(too_many());
    }
    let server = s
        .config
        .server(&r.server_id)
        .ok_or(Error::not_allowed(tr_in!(
            lang,
            "this server is not served here"
        )))?;
    let ip = crate::limit::client(&headers);
    if s.limits.failed_auth.blocked(&ip) {
        return Err(too_many());
    }
    let other = s
        .auth
        .identify(server, &r.token)
        .await
        .map_err(|e| match e {
            AuthError::Denied => {
                s.limits.failed_auth.hit(&ip);
                Error::new(
                    StatusCode::UNAUTHORIZED,
                    tr_in!(lang, "that sign-in was refused (wrong or expired token)"),
                )
            }
            AuthError::Unavailable => Error::new(
                StatusCode::BAD_GATEWAY,
                tr_in!(lang, "media server unreachable"),
            ),
        })?;
    let outcome = crate::api::link_person(&s, &person, &other).await?;
    s.db.log(
        &outcome,
        "link",
        &format!("account {} + {}", session.account.id, other.signed_in_key),
    );
    let a =
        s.db.account(&session.account.id)
            .map_err(internal)?
            .ok_or(Error::new(
                StatusCode::NOT_FOUND,
                tr_in!(lang, "no such account"),
            ))?;
    Ok(Json(view(&s, &a, Some(&session.id))?))
}

// ----- invitations --------------------------------------------------------------------------

// ----- passkeys -----------------------------------------------------------------------------

fn rp(s: &Shared) -> Result<&crate::passkey::RelyingParty, Error> {
    let lang = crate::lang::current();
    s.config.accounts.rp.as_ref().ok_or(Error::new(
        StatusCode::NOT_IMPLEMENTED,
        tr_in!(lang, "passkeys need ALWYWATCH_PUBLIC_URL on the server"),
    ))
}

fn passkey_err(e: crate::passkey::PasskeyError) -> Error {
    let lang = crate::lang::current();
    use crate::passkey::PasskeyError as E;
    match e {
        E::Expired => Error::new(
            StatusCode::BAD_REQUEST,
            tr_in!(lang, "this took too long, try again"),
        ),
        E::Invalid(m) => Error::new(
            StatusCode::BAD_REQUEST,
            tr_in!(lang, "passkey refused: {reason}", reason = m),
        ),
        E::UnknownCredential => Error::new(
            StatusCode::UNAUTHORIZED,
            tr_in!(lang, "this passkey is not known here"),
        ),
    }
}

/// `POST /v1/account/passkeys/register/start`.
pub async fn passkey_register_start(
    State(s): State<Shared>,
    session: Session,
) -> Result<Json<serde_json::Value>, Error> {
    let rp = rp(&s)?;
    let a = &session.account;
    let exclude: Vec<String> =
        s.db.passkeys(&a.id)
            .map_err(internal)?
            .into_iter()
            .map(|p| p.cred_id)
            .collect();
    let name =
        s.db.person_name(&a.person)
            .map_err(internal)?
            .unwrap_or_default();
    let user = a.username.clone().unwrap_or_else(|| name.clone());
    Ok(Json(
        s.passkeys.register_start(rp, &a.id, &user, &name, &exclude),
    ))
}

#[derive(Deserialize)]
pub struct PasskeyRegister {
    flow_id: String,
    #[serde(default)]
    name: Option<String>,
    credential: crate::passkey::RegisterCredential,
}

/// `POST /v1/account/passkeys/register/finish`.
pub async fn passkey_register_finish(
    State(s): State<Shared>,
    session: Session,
    Json(r): Json<PasskeyRegister>,
) -> Result<Json<AccountView>, Error> {
    let lang = crate::lang::current();
    let rp = rp(&s)?;
    let (account, key) = s
        .passkeys
        .register_finish(rp, &r.flow_id, &r.credential)
        .map_err(passkey_err)?;
    if account != session.account.id {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            tr_in!(lang, "not your passkey flow"),
        ));
    }
    let name: String = r
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or("Passkey")
        .chars()
        .take(60)
        .collect();
    s.db.add_passkey(&accounts::PasskeyRow {
        cred_id: key.cred_id,
        account,
        name,
        alg: key.alg,
        public_key: key.public_key,
        sign_count: key.sign_count,
        created: crate::db::now(),
        last_used: None,
    })
    .map_err(|_| {
        Error::new(
            StatusCode::CONFLICT,
            tr_in!(lang, "this passkey is already registered"),
        )
    })?;
    Ok(Json(view(&s, &session.account, Some(&session.id))?))
}

/// `POST /v1/account/passkeys/login/start`.
pub async fn passkey_login_start(
    State(s): State<Shared>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, Error> {
    // Bounded per address: nobody pushes everyone's sign-in out of the waiting list.
    if !s.limits.flow_starts.allow(&crate::limit::client(&headers)) {
        return Err(too_many());
    }
    Ok(Json(s.passkeys.login_start(rp(&s)?)))
}

#[derive(Deserialize)]
pub struct PasskeyLogin {
    flow_id: String,
    #[serde(default)]
    device: String,
    credential: crate::passkey::LoginCredential,
}

/// `POST /v1/account/passkeys/login/finish`.
pub async fn passkey_login_finish(
    State(s): State<Shared>,
    headers: HeaderMap,
    Json(r): Json<PasskeyLogin>,
) -> Result<Json<SignedIn>, Error> {
    let lang = crate::lang::current();
    let ip = crate::limit::client(&headers);
    if s.limits.account_logins.blocked(&ip) {
        return Err(too_many());
    }
    let rp = rp(&s)?;
    let stored = std::cell::RefCell::new(None);
    let result = s
        .passkeys
        .login_finish(rp, &r.flow_id, &r.credential, |id| {
            let p = s.db.passkey(id).ok().flatten()?;
            let out = (p.alg, p.public_key.clone(), p.sign_count);
            *stored.borrow_mut() = Some(p);
            Some(out)
        });
    let (cred_id, count) = match result {
        Ok(x) => x,
        Err(e) => {
            s.limits.account_logins.hit(&ip);
            return Err(passkey_err(e));
        }
    };
    let p = stored.into_inner().ok_or(Error::new(
        StatusCode::UNAUTHORIZED,
        tr_in!(lang, "this passkey is not known here"),
    ))?;
    s.db.passkey_used(&cred_id, count).map_err(internal)?;
    let a =
        s.db.account(&p.account)
            .map_err(internal)?
            .ok_or(Error::new(
                StatusCode::UNAUTHORIZED,
                tr_in!(lang, "no such account"),
            ))?;
    signed_in(&s, &a, &r.device)
}

#[derive(Deserialize)]
pub struct Rename {
    name: String,
}

/// `PUT /v1/account/passkeys/{id}`: renames.
pub async fn passkey_rename(
    State(s): State<Shared>,
    session: Session,
    Path(id): Path<String>,
    Json(r): Json<Rename>,
) -> Result<StatusCode, Error> {
    let lang = crate::lang::current();
    let name: String = r.name.trim().chars().take(60).collect();
    if name.is_empty() {
        return Err(Error::new(
            StatusCode::BAD_REQUEST,
            tr_in!(lang, "give it a name"),
        ));
    }
    if s.db
        .rename_passkey(&session.account.id, &id, &name)
        .map_err(internal)?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Error::new(
            StatusCode::NOT_FOUND,
            tr_in!(lang, "no such passkey"),
        ))
    }
}

/// Refuses to remove the last way into an account that has no media sign-in either.
fn keep_one_way_in(s: &Shared, a: &AccountRow) -> Result<(), Error> {
    let lang = crate::lang::current();
    let methods = s.db.sign_in_methods(&a.id).map_err(internal)?;
    // A media sign-in is a way back in (it can set a password), unless that was turned off.
    let media = !a.media_locked && !s.db.identities_of(&a.person).map_err(internal)?.is_empty();
    if methods <= 1 && !media {
        return Err(Error::new(
            StatusCode::CONFLICT,
            tr_in!(
                lang,
                "this is your only way to sign in: add a password, passkey or Pocket ID first"
            ),
        ));
    }
    Ok(())
}

/// `DELETE /v1/account/passkeys/{id}`.
pub async fn passkey_delete(
    State(s): State<Shared>,
    session: Session,
    Path(id): Path<String>,
) -> Result<StatusCode, Error> {
    let lang = crate::lang::current();
    keep_one_way_in(&s, &session.account)?;
    if s.db
        .delete_passkey(&session.account.id, &id)
        .map_err(internal)?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Error::new(
            StatusCode::NOT_FOUND,
            tr_in!(lang, "no such passkey"),
        ))
    }
}

// ----- Pocket ID ----------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct OidcStart {
    #[serde(default)]
    next: Option<String>,
    /// From `POST /v1/account/oidc/ticket`: link to that account instead of signing in.
    #[serde(default)]
    ticket: Option<String>,
}

fn to_web(path: &str) -> Redirect {
    Redirect::to(path)
}

fn web_error(msg: &str) -> Redirect {
    let enc: String = msg
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    to_web(&format!("/account?error={enc}"))
}

/// `GET /v1/account/oidc/start`: off to Pocket ID.
pub async fn oidc_start(
    State(s): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<OidcStart>,
) -> Response {
    let lang = crate::lang::current();
    if !s.limits.flow_starts.allow(&crate::limit::client(&headers)) {
        return web_error(&tr_in!(
            lang,
            "too many attempts, try again in a few minutes"
        ))
        .into_response();
    }
    let Some(cfg) = s.config.accounts.pocketid.as_ref() else {
        return web_error(&tr_in!(lang, "Pocket ID is not set up on this server")).into_response();
    };
    let intent = match q.ticket.as_deref() {
        Some(t) => match s.oidc.take_ticket(t) {
            Some(account) => crate::oidc::Intent::Link { account },
            None => {
                return web_error(&tr_in!(lang, "this link has expired, try again"))
                    .into_response();
            }
        },
        None => crate::oidc::Intent::Login {
            next: crate::oidc::safe_next(q.next.as_deref()),
        },
    };
    match s.oidc.start(&s.http, cfg, intent).await {
        Ok((url, browser)) => (
            [(
                axum::http::header::SET_COOKIE,
                crate::oidc::cookie(&browser),
            )],
            Redirect::to(&url),
        )
            .into_response(),
        Err(e) => {
            eprintln!("[oidc] {e}");
            web_error(&tr_in!(
                lang,
                "Pocket ID can't be reached right now, try again later"
            ))
            .into_response()
        }
    }
}

#[derive(Serialize)]
pub struct Ticket {
    ticket: String,
}

/// `POST /v1/account/oidc/ticket`: a one-time ticket to link Pocket ID in a browser tab.
pub async fn oidc_ticket(State(s): State<Shared>, session: Session) -> Json<Ticket> {
    Json(Ticket {
        ticket: s.oidc.ticket(&session.account.id),
    })
}

#[derive(Deserialize)]
pub struct OidcCallback {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// `GET /v1/account/oidc/callback`: back from Pocket ID; on to the web app.
pub async fn oidc_callback(
    State(s): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<OidcCallback>,
) -> Redirect {
    let lang = crate::lang::current();
    let Some(cfg) = s.config.accounts.pocketid.as_ref() else {
        return web_error(&tr_in!(lang, "Pocket ID is not set up on this server"));
    };
    if let Some(e) = q.error {
        eprintln!(
            "[oidc] Pocket ID refused: {}",
            e.chars().take(200).collect::<String>()
        );
        return web_error(&tr_in!(lang, "Pocket ID refused the sign-in"));
    }
    let (Some(code), Some(state)) = (q.code, q.state) else {
        return web_error(&tr_in!(lang, "Pocket ID's answer was incomplete"));
    };
    let browser = headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(crate::oidc::cookie_of);
    let (intent, user) = match s.oidc.finish(&s.http, cfg, &code, &state, browser).await {
        Ok(x) => x,
        Err(crate::oidc::OidcError::Provider(e)) => {
            eprintln!("[oidc] {e}");
            return web_error(&tr_in!(
                lang,
                "Pocket ID's answer could not be used, try again later"
            ));
        }
        Err(e) => return web_error(&e.to_string()),
    };
    let found = match s.db.oidc_account(&cfg.issuer, &user.sub) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("[account] {e}");
            return web_error(&tr_in!(lang, "something went wrong"));
        }
    };
    match intent {
        crate::oidc::Intent::Link { account } => {
            if found.as_deref().is_some_and(|a| a != account) {
                return web_error(&tr_in!(
                    lang,
                    "this Pocket ID is already used by another account"
                ));
            }
            // Not linked yet: the account's own session confirms (`oidc_link`), so being sent
            // through this flow by someone else links nothing to their account.
            to_web(&format!(
                "/account?link={}",
                s.oidc.hold_link(&account, &user.sub)
            ))
        }
        crate::oidc::Intent::Login { next } => {
            let account = match found {
                Some(id) => s.db.account(&id).ok().flatten(),
                None => {
                    // First sign-in: Pocket ID users are the owner's own, no invitation needed.
                    let name = user
                        .name
                        .clone()
                        .or(user.username.clone())
                        .unwrap_or_else(|| tr_in!(lang, "AlwyWatch user"));
                    let username = user
                        .username
                        .as_deref()
                        .filter(|u| accounts::check_username(u).is_ok())
                        .filter(|u| matches!(s.db.account_by_username(u), Ok(None)));
                    match s.db.create_account(username, None, None, &name) {
                        Ok(a) => {
                            let _ = s.db.link_oidc(&cfg.issuer, &user.sub, &a.id);
                            s.db.log(&a.person, "account", "created with Pocket ID");
                            Some(a)
                        }
                        Err(e) => {
                            eprintln!("[account] {e:?}");
                            None
                        }
                    }
                }
            };
            let Some(a) = account else {
                return web_error(&tr_in!(lang, "something went wrong"));
            };
            match s.db.new_session(&a.id, &tr_in!(lang, "Web browser")) {
                Ok(token) => to_web(&format!(
                    "/account/signed-in#token={token}&next={}",
                    next.replace('&', "%26").replace('#', "%23")
                )),
                Err(e) => {
                    eprintln!("[account] {e}");
                    web_error(&tr_in!(lang, "something went wrong"))
                }
            }
        }
    }
}

#[derive(Deserialize)]
pub struct OidcLink {
    id: String,
}

/// `POST /v1/account/oidc/link`: the account confirms the Pocket ID it just came back with
/// (`/account?link=<id>`).
pub async fn oidc_link(
    State(s): State<Shared>,
    session: Session,
    Json(r): Json<OidcLink>,
) -> Result<StatusCode, Error> {
    let lang = crate::lang::current();
    let cfg = s.config.accounts.pocketid.as_ref().ok_or(Error::new(
        StatusCode::NOT_IMPLEMENTED,
        tr_in!(lang, "Pocket ID is not set up on this server"),
    ))?;
    let expired = || {
        Error::new(
            StatusCode::BAD_REQUEST,
            tr_in!(lang, "this link has expired, try again"),
        )
    };
    let (account, sub) = s.oidc.take_link(&r.id).ok_or_else(expired)?;
    if account != session.account.id {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            tr_in!(lang, "this Pocket ID link was started from another account"),
        ));
    }
    let found = s.db.oidc_account(&cfg.issuer, &sub).map_err(internal)?;
    if found.as_deref().is_some_and(|a| a != account) {
        return Err(Error::new(
            StatusCode::CONFLICT,
            tr_in!(lang, "this Pocket ID is already used by another account"),
        ));
    }
    s.db.link_oidc(&cfg.issuer, &sub, &account)
        .map_err(internal)?;
    s.db.log(&session.account.person, "account", "linked Pocket ID");
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /v1/account/oidc`: unlinks Pocket ID.
pub async fn oidc_unlink(State(s): State<Shared>, session: Session) -> Result<StatusCode, Error> {
    if !s.db.has_oidc(&session.account.id).map_err(internal)? {
        return Ok(StatusCode::NO_CONTENT);
    }
    keep_one_way_in(&s, &session.account)?;
    s.db.unlink_oidc(&session.account.id).map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}

// ----- Quick Connect ------------------------------------------------------------------------

/// The person's account, made without a way to sign in if they have none yet (a media
/// sign-in approving a new device: the device gets the same person).
fn account_for(s: &Shared, p: &Person) -> Result<AccountRow, Error> {
    if let Some(a) = &p.account {
        return Ok(a.clone());
    }
    let name =
        s.db.person_name(&p.user_key)
            .map_err(internal)?
            .unwrap_or_default();
    s.db.create_account(None, None, Some(&p.user_key), &name)
        .map_err(account_err)
}

/// Makes the session a Quick Connect approval hands to the new device.
pub fn grant_for(s: &Shared, p: &Person, device: &str) -> Result<String, Error> {
    let a = account_for(s, p)?;
    s.db.new_session(&a.id, device).map_err(internal)
}

/// `PUT /v1/transfer/{code}/approve`: signs the device showing `code` in to my account (the
/// web, or a device with no media sign-ins to send).
pub async fn quick_approve(
    State(s): State<Shared>,
    person: Person,
    Path(code): Path<String>,
) -> Result<Json<Approved>, Error> {
    if person.media.is_some() && person.account.as_ref().is_some_and(|a| a.media_locked) {
        return Err(media_locked());
    }
    if !s.limits.transfer_codes.allow(&person.user_key) {
        return Err(too_many());
    }
    let peer = s
        .transfers
        .peer(code.trim())
        .map_err(crate::api::transfer_error)?;
    let token = grant_for(&s, &person, &peer.device)?;
    s.transfers
        .send(code.trim(), None, Some(token))
        .map_err(crate::api::transfer_error)?;
    eprintln!("[transfer] {} approved a device", person.user_key);
    Ok(Json(Approved {
        device: peer.device,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_say_what_happened() {
        assert_eq!(
            account_err(AccountError::UsernameTaken).status,
            StatusCode::CONFLICT
        );
        assert_eq!(
            web_error("a b").into_response().status(),
            StatusCode::SEE_OTHER
        );
    }
}
