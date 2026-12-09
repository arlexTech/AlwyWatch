// SPDX-License-Identifier: AGPL-3.0-or-later
//! The first step (sign in to AlwyWatch or create an account), signing in with a Jellyfin or
//! Plex login (the servers this AlwyWatch server serves are listed, nothing to type), and the
//! settings page with its sections (docs/settings.md).

use i18n::tr;
use keep_service::{KeepClient, ServerEntry, ServerType};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::use_navigate;
use media_api::jellyfin::JellyfinAuth;
use media_api::plex::PlexAuth;
use media_api::{Error, Session};

use crate::state::{self, Ctx, KeepLink};
use crate::ui::ErrorText;

/// After any sign-in: keep the account, and link it to the AlwyWatch server when that server
/// serves its media server (keep, requests and watch together then work).
pub async fn finish(c: &Ctx, s: Session, served: &[ServerEntry]) {
    c.add_account(s.clone());
    if c.expired.get_untracked().as_deref() == Some(state::account_key(&s).as_str()) {
        c.expired.set(None);
    }
    if !c.keep_off()
        && c.keep.get_untracked().is_none()
        && served.iter().any(|e| e.id == s.server_id)
    {
        link(c, &s).await;
    }
    // Signed in to an AlwyWatch account too: this sign-in becomes part of it.
    if served.iter().any(|e| e.id == s.server_id)
        && let Some(t) = c.keep_token(&s)
    {
        crate::account::link_media(c, &s.server_id, &t).await;
    }
    // A profile added without a name takes the person's.
    let name = c.me.get_untracked().map(|m| m.name).unwrap_or(s.user_name);
    crate::profiles::adopt_name(&name);
    // A new account may be the same person as the linked one.
    crate::links::refresh(true).await;
}

/// My logins linked to the AlwyWatch account on served servers this browser is not signed in
/// to: (server id, my name there, server name). Empty without an account.
pub async fn linked_not_here(c: &Ctx) -> Vec<(String, String, String)> {
    let Some(k) = c.account_client() else {
        return vec![];
    };
    let (Ok(a), Ok(served)) = (
        k.account_me().await,
        KeepClient::servers(&c.http, &Ctx::origin()).await,
    ) else {
        return vec![];
    };
    let here: Vec<String> = c
        .accounts
        .get_untracked()
        .into_iter()
        .map(|s| s.server_id)
        .collect();
    let mut out: Vec<(String, String, String)> = vec![];
    for l in a.linked {
        if let Some(e) = served.iter().find(|e| e.id == l.server_id)
            && !here.contains(&l.server_id)
            && !out.iter().any(|o| o.0 == l.server_id)
        {
            out.push((l.server_id, l.name, e.name.clone()));
        }
    }
    out
}

/// Signs this browser in to `server_id` as my linked login there, through the AlwyWatch
/// account (nothing to type: Jellyfin approves this browser's Quick Connect code, Plex hands
/// over my server token).
pub async fn sign_in_linked(c: &Ctx, server_id: &str) -> Result<(), String> {
    let k = c
        .account_client()
        .ok_or_else(|| tr!("Sign in to your AlwyWatch account first."))?;
    let served = KeepClient::servers(&c.http, &Ctx::origin())
        .await
        .map_err(|e| state::plain_keep(&e))?;
    let entry = served
        .iter()
        .find(|e| e.id == server_id)
        .ok_or_else(|| tr!("This server is not served here."))?;
    let base = net::normalize_base_url(&entry.url).map_err(|e| state::plain(&e))?;
    let session = match entry.kind {
        ServerType::Jellyfin => {
            let auth = JellyfinAuth::new(c.http.clone(), c.client.clone());
            let start = auth
                .quick_connect_start(&base)
                .await
                .map_err(|e| sign_in_error(&e, &base))?;
            k.server_sign_in(server_id, Some(&start.code))
                .await
                .map_err(|e| keep_service::account::explain(&e, false))?;
            let mut tries = 0;
            loop {
                match auth.quick_connect_poll(&base, &start.secret).await {
                    Ok(s) => break s,
                    Err(Error::Pending) if tries < 5 => {
                        tries += 1;
                        state::sleep(600).await;
                    }
                    Err(e) => return Err(sign_in_error(&e, &base)),
                }
            }
        }
        ServerType::Plex => {
            let r = k
                .server_sign_in(server_id, None)
                .await
                .map_err(|e| keep_service::account::explain(&e, false))?;
            let token = r
                .token
                .ok_or_else(|| tr!("Sign in on this device instead"))?;
            let server = media_api::plex::PlexServerResource {
                name: r.server_name,
                machine_id: r.server_id,
                owned: r.is_admin,
                access_token: token,
                connections: vec![media_api::plex::PlexConnection {
                    uri: base.clone(),
                    local: false,
                    relay: false,
                }],
            };
            let user = media_api::plex::PlexUser {
                id: r.user_id,
                username: r.user_name.clone(),
                title: r.user_name,
            };
            PlexAuth::new(c.http.clone(), c.client.clone())
                .connect(&server, &user, None)
                .await
                .map_err(|e| sign_in_error(&e, &base))?
        }
    };
    finish(c, session, &served).await;
    Ok(())
}

/// Right after signing in to the AlwyWatch account: every linked login signs in too. How many
/// did.
pub async fn sign_in_all_linked(c: &Ctx) -> usize {
    let mut n = 0;
    for (id, _, _) in linked_not_here(c).await {
        if sign_in_linked(c, &id).await.is_ok() {
            n += 1;
        }
    }
    n
}

async fn link(c: &Ctx, s: &Session) -> bool {
    let Some(k) = c.keep_for(s) else {
        return false;
    };
    match k.me().await {
        Ok(me) => {
            c.set_keep(Some(KeepLink {
                account: state::account_key(s),
                user_name: me.name.clone(),
                is_admin: me.is_admin,
            }));
            got_me(c, me);
            true
        }
        Err(_) => false,
    }
}

/// My profile, fresh from the server: the welcome step while it was never done.
fn got_me(c: &Ctx, me: keep_service::Me) {
    c.welcome.set(!me.profile_set);
    c.set_me(me);
}

/// At start: refreshes the AlwyWatch server link (name, admin right; a refused account is
/// flagged), or makes it when an earlier sign-in couldn't (server unreachable then).
pub async fn check_keep(c: Ctx) {
    if let Some(k) = c.keep.get_untracked() {
        let Some(client) = c.session(&k.account).and_then(|s| c.keep_for(&s)) else {
            return c.set_keep(None);
        };
        match client.me().await {
            Ok(me) => {
                let fresh = KeepLink {
                    account: k.account.clone(),
                    user_name: me.name.clone(),
                    is_admin: me.is_admin,
                };
                if fresh != k {
                    c.set_keep(Some(fresh));
                }
                got_me(&c, me);
            }
            Err(e) => c.failed(&k.account, &e),
        }
        return;
    }
    if c.accounts.get_untracked().is_empty() || c.keep_off() {
        return;
    }
    let Ok(served) = KeepClient::servers(&c.http, &Ctx::origin()).await else {
        return;
    };
    for s in c.accounts.get_untracked() {
        if served.iter().any(|e| e.id == s.server_id) && link(&c, &s).await {
            return;
        }
    }
}

/// Where a signed-out visitor was heading (a device's code page), kept for a few minutes so
/// the sign-in brings them back there instead of to the home.
const RETURN_TO: &str = "aw.signin.return";

pub fn return_after_sign_in(path: &str) {
    state::save(RETURN_TO, &(path.to_owned(), js_sys::Date::now()));
}

/// The page's address now (path and query).
fn here() -> String {
    web_sys::window()
        .map(|w| {
            let l = w.location();
            l.pathname().unwrap_or_default() + &l.search().unwrap_or_default()
        })
        .unwrap_or_default()
}

/// After a sign-in that took a while: goes on only if the person is still on the page where
/// it started (`from`, from [`here`]); having moved on meanwhile, they aren't pulled back.
/// (The form itself may be gone even so: the first login redraws the page.)
fn go_on_from(from: &str, navigate: impl Fn(&str, leptos_router::NavigateOptions)) {
    if here() == from {
        navigate(&after_sign_in(), Default::default());
    }
}

fn after_sign_in() -> String {
    let kept = state::load::<(String, f64)>(RETURN_TO);
    state::remove(RETURN_TO);
    match kept {
        Some((path, at)) if path.starts_with("/q/") && js_sys::Date::now() - at < 900_000.0 => path,
        _ => "/".to_owned(),
    }
}

/// "Add a profile": continue locally (Jellyfin or Plex logins only, in this browser) or sign
/// in to AlwyWatch (the first-login screen), as the apps' first screen. New AlwyWatch accounts
/// come from an invitation's link only, so none is offered here.
#[component]
pub fn StartCards(on_sign_in: Callback<()>, on_media: Callback<()>) -> impl IntoView {
    view! {
        <div class="choices">
            <button class="choice" on:click=move |_| on_media.run(())>
                <strong>{tr!("Continue locally")}</strong>
                <span class="muted">{tr!("Sign in to your Jellyfin or Plex server and start watching. Your logins and settings stay in this browser.")}</span>
            </button>
            <button class="choice" on:click=move |_| on_sign_in.run(())>
                <strong>{tr!("Sign in to AlwyWatch")}</strong>
                <span class="muted">{tr!("Your profile and settings follow you on every device, and you get Leaving soon, requests and watch together.")}</span>
            </button>
        </div>
    }
}

/// The username typed on the first-login screen, for the Jellyfin form "I only have a Jellyfin
/// or Plex login" leads to (this tab only, taken once; never the password).
const TYPED_USER: &str = "signin.user";

/// Where a fresh profile is in signing in.
#[derive(Clone, Copy, PartialEq)]
enum Stage {
    /// The first screen: Jellyfin or Plex, or the AlwyWatch account, each with what it means.
    Start,
    /// The first-login screen: username and password, the other ways below.
    Welcome,
    /// A Jellyfin or Plex login on this site's servers (linked to AlwyWatch as before).
    Servers,
    /// "Continue locally" (Add a profile): never linked to the AlwyWatch server.
    MediaOnly,
}

/// `/signin`, and every page while this profile has no login. A profile with nothing yet gets
/// the first-login screen (`?step=signin` too); `?step=servers` goes straight to the Jellyfin
/// and Plex servers, `?step=media` to them without AlwyWatch. With a login or an account
/// already, it adds a server.
#[component]
pub fn SignIn() -> impl IntoView {
    let c = state::ctx();
    let fresh = c.accounts.get_untracked().is_empty() && c.account.get_untracked().is_none();
    let step = leptos_router::hooks::use_query_map().with_untracked(|q| q.get("step"));
    let asked = step.as_deref() == Some("signin");
    let stage = RwSignal::new(match step.as_deref() {
        Some("media") => Stage::MediaOnly,
        Some("servers") => Stage::Servers,
        _ if fresh && !asked => Stage::Start,
        _ => Stage::Welcome,
    });
    // Back from the next screens: the first screen, unless they were sent straight there.
    let first = if asked { Stage::Welcome } else { Stage::Start };
    if fresh && stage.get_untracked() == Stage::MediaOnly {
        // Never linked to the AlwyWatch server by itself ("Connect to AlwyWatch" does it).
        c.set_keep_off(true);
    }
    let to_servers = Callback::new(move |user: String| {
        let user = Some(user).filter(|u| !u.is_empty());
        state::tab_save(TYPED_USER, user.as_ref());
        stage.set(Stage::Servers);
    });
    let start_media = Callback::new(move |_: ()| stage.set(Stage::Servers));
    let start_sign_in = Callback::new(move |_: ()| stage.set(Stage::Welcome));
    let back_to_start = (!asked).then(|| Callback::new(move |_: ()| stage.set(Stage::Start)));
    move || match stage.get() {
        Stage::Start if fresh => {
            view! { <FirstScreen on_media=start_media on_sign_in=start_sign_in /> }.into_any()
        }
        Stage::Welcome if fresh => {
            view! { <FirstLogin on_media=to_servers on_back=back_to_start /> }.into_any()
        }
        Stage::Servers | Stage::MediaOnly if fresh => {
            let media = stage.get() == Stage::MediaOnly;
            let c = c.clone();
            let solo = crate::profiles::list().len() < 2;
            view! {
                <div class="welcome-screen" class:solo=solo>
                    <div class="welcome-card wide">
                        <button class="small subtle card-back" on:click=move |_| {
                            if media {
                                c.set_keep_off(false);
                            }
                            stage.set(first)
                        }>"‹ "{tr!("Back")}</button>
                        <h1>{tr!("Sign in with Jellyfin or Plex")}</h1>
                        <SignInWays to_alwywatch=false />
                    </div>
                </div>
            }
            .into_any()
        }
        _ => view! {
            <h1>{if asked { tr!("Sign in to AlwyWatch") } else { tr!("Add a server") }}</h1>
            <SignInWays to_alwywatch=asked />
        }
        .into_any(),
    }
}

/// The first-login screen: one card on a dim poster-wall backdrop, the sign-in form right in
/// it. Settings are not offered there (nothing in them is for a signed-out visitor), only the
/// language, at the bottom.
#[component]
fn FirstLogin(on_media: Callback<String>, on_back: Option<Callback<()>>) -> impl IntoView {
    // Alone in this browser: the screen is the whole page. With other profiles, the top bar
    // stays, for its profile menu.
    let solo = crate::profiles::list().len() < 2;
    view! {
        <div class="welcome-screen" class:solo=solo>
            <div class="welcome-card" class:with-back=on_back.is_some()>
                {on_back.map(|b| view! {
                    <button class="small subtle card-back" on:click=move |_| b.run(())>"‹ "{tr!("Back")}</button>
                })}
                <img class="welcome-logo" src="/icon.svg" alt="" width="56" height="56" />
                <h1>{tr!("Welcome to AlwyWatch")}</h1>
                <p class="muted">{tr!("Use the username and password you chose from your invitation.")}</p>
                <crate::account::AccountSignIn next="/" first=true on_media=on_media />
            </div>
            <crate::lang::LanguagePick />
        </div>
    }
}

/// The first screen of a browser with nothing signed in: the same two choices as the apps'
/// first screen (here the AlwyWatch server is this site, so its card signs in to it).
#[component]
fn FirstScreen(on_media: Callback<()>, on_sign_in: Callback<()>) -> impl IntoView {
    let solo = crate::profiles::list().len() < 2;
    view! {
        <div class="welcome-screen" class:solo=solo>
            <div class="welcome-card wide">
                <img class="welcome-logo" src="/icon.svg" alt="" width="56" height="56" />
                <h1>{tr!("Welcome to AlwyWatch")}</h1>
                <p class="muted">{tr!("Your Jellyfin and Plex, fast and beautiful.")}</p>
                <div class="choices big">
                    <button class="choice" on:click=move |_| on_media.run(())>
                        <strong>{tr!("Continue with Jellyfin or Plex")}</strong>
                        <span class="muted">{tr!("Sign in with your Jellyfin or Plex login and start watching. Nothing else to set up.")}</span>
                    </button>
                    <button class="choice" on:click=move |_| on_sign_in.run(())>
                        <strong>{tr!("Sign in to AlwyWatch")}</strong>
                        <span class="muted">{tr!("With the username and password from your invitation. Your profile and settings follow you on every device.")}</span>
                    </button>
                </div>
            </div>
            <crate::lang::LanguagePick />
        </div>
    }
}

/// The servers to sign in to with a Jellyfin or Plex login; `to_alwywatch`: the AlwyWatch
/// account's own ways (password, passkey, Pocket ID) too.
#[component]
fn SignInWays(to_alwywatch: bool) -> impl IntoView {
    let c = state::ctx();
    let http = c.http.clone();
    let served = LocalResource::new(move || {
        let http = http.clone();
        async move { KeepClient::servers(&http, &Ctx::origin()).await.ok() }
    });
    let picked = RwSignal::new(None::<ServerEntry>);
    // The username typed on the first-login screen: its Jellyfin form opens with it (the only
    // Jellyfin server here, picked for them).
    let typed = StoredValue::new(state::tab_load::<String>(TYPED_USER));
    state::tab_save::<String>(TYPED_USER, None);
    Effect::new(move |_| {
        if let Some(Some(list)) = served.get()
            && typed.get_value().is_some()
            && picked.get_untracked().is_none()
        {
            let mut jf = list.iter().filter(|e| e.kind == ServerType::Jellyfin);
            if let (Some(e), None) = (jf.next(), jf.next()) {
                picked.set(Some(e.clone()));
            }
        }
    });
    let account = c.account;
    view! {
        <p class="muted">{if to_alwywatch {
            tr!("With your Jellyfin or Plex login, or below with your AlwyWatch account.")
        } else {
            tr!("Sign in with your Jellyfin or Plex login.")
        }}</p>
        {move || match served.get() {
            None => view! { <crate::ui::Loading /> }.into_any(),
            Some(None) => view! {
                <ErrorText text=tr!("Can't load the list of servers. Check your connection and reload the page.") />
            }.into_any(),
            Some(Some(list)) => {
                let all = list.clone();
                view! {
                    <div class="choices">
                        {list.into_iter().map(|e| {
                            let e2 = e.clone();
                            let kind = match e.kind { ServerType::Jellyfin => "Jellyfin", ServerType::Plex => "Plex" };
                            view! {
                                <button class="choice" on:click=move |_| picked.set(Some(e2.clone()))>
                                    <strong>{e.name.clone()}</strong>
                                    <span class="muted">{kind}</span>
                                </button>
                            }
                        }).collect_view()}
                        // From the account's synced list (added on another device).
                        {crate::sync::other_servers().into_iter()
                            .filter(|o| !all.iter().any(|e| e.url.trim_end_matches('/') == o.url.trim_end_matches('/')))
                            .map(|o| {
                                let entry = ServerEntry { id: String::new(), kind: ServerType::Jellyfin, name: o.name.clone(), url: o.url.clone() };
                                view! {
                                    <button class="choice" on:click=move |_| picked.set(Some(entry.clone()))>
                                        <strong>{o.name.clone()}</strong>
                                        <span class="muted">{tr!("Jellyfin · from your other devices")}</span>
                                    </button>
                                }
                            }).collect_view()}
                        <button class="choice" on:click=move |_| picked.set(Some(ServerEntry {
                            id: String::new(), kind: ServerType::Jellyfin, name: tr!("Another Jellyfin server"), url: String::new(),
                        }))>
                            <strong>{tr!("Another Jellyfin server")}</strong>
                            <span class="muted">{tr!("By its address")}</span>
                        </button>
                        <button class="choice" on:click=move |_| picked.set(Some(ServerEntry {
                            id: String::new(), kind: ServerType::Plex, name: tr!("Another Plex server"), url: String::new(),
                        }))>
                            <strong>{tr!("Another Plex server")}</strong>
                            <span class="muted">{tr!("Through plex.tv")}</span>
                        </button>
                    </div>
                    {move || picked.get().map(|e| match e.kind {
                        ServerType::Jellyfin => view! { <JellyfinForm entry=e served=all.clone() user=typed.get_value().unwrap_or_default() /> }.into_any(),
                        ServerType::Plex => view! { <PlexForm entry=e served=all.clone() /> }.into_any(),
                    })}
                }.into_any()
            }
        }}
        {move || match account.get() {
            Some(a) => view! {
                <p class="muted small">{
                    let (before, after) = crate::ui::around(&tr!("AlwyWatch account: {name}."), "{name}");
                    view! { {before}<strong>{a.name}</strong>{after} }
                }" "
                    <leptos_router::components::A href="/settings/account">{tr!("Manage")}</leptos_router::components::A></p>
            }.into_any(),
            None => to_alwywatch.then(|| view! {
                <crate::account::AccountSignIn next="/" />
            }).into_any(),
        }}
    }
}

#[component]
fn JellyfinForm(
    entry: ServerEntry,
    served: Vec<ServerEntry>,
    #[prop(optional)] user: String,
) -> impl IntoView {
    let c = state::ctx();
    let navigate = use_navigate();
    let url = RwSignal::new(entry.url.clone());
    // Typed already (first-login screen): the cursor waits in the password field.
    let password_field = NodeRef::<leptos::html::Input>::new();
    if !user.is_empty() {
        Effect::new(move |_| {
            if let Some(i) = password_field.get() {
                let _ = i.focus();
            }
        });
    }
    let user = RwSignal::new(user);
    let pass = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let code = RwSignal::new(None::<String>);
    let ask_url = entry.url.is_empty();
    let auth = JellyfinAuth::new(c.http.clone(), c.client.clone());
    let (c1, a1, s1, n1) = (c.clone(), auth.clone(), served.clone(), navigate.clone());
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let (c, auth, served, navigate) = (c1.clone(), a1.clone(), s1.clone(), n1.clone());
        busy.set(true);
        error.set(None);
        let from = here();
        spawn_local(async move {
            let base = match net::normalize_base_url(&url.get_untracked()) {
                Ok(b) => b,
                Err(e) => {
                    busy.set(false);
                    return error.set(Some(state::plain(&e)));
                }
            };
            match auth
                .sign_in(&base, &user.get_untracked(), &pass.get_untracked())
                .await
            {
                Ok(s) => {
                    finish(&c, s, &served).await;
                    go_on_from(&from, navigate);
                }
                Err(e) => {
                    error.try_set(Some(sign_in_error(&e, &base)));
                }
            }
            busy.try_set(false);
        });
    };
    let quick = move |_| {
        let (c, auth, served, navigate) =
            (c.clone(), auth.clone(), served.clone(), navigate.clone());
        error.set(None);
        let from = here();
        spawn_local(async move {
            let base = match net::normalize_base_url(&url.get_untracked()) {
                Ok(b) => b,
                Err(e) => {
                    busy.set(false);
                    return error.set(Some(state::plain(&e)));
                }
            };
            let start = match auth.quick_connect_start(&base).await {
                Ok(s) => s,
                // Jellyfin answers 401 when Quick Connect is turned off.
                Err(Error::Unauthorized) => {
                    return error.set(Some(tr!(
                        "Quick Connect is turned off on this server. Use your password."
                    )));
                }
                Err(e) => return error.set(Some(sign_in_error(&e, &base))),
            };
            code.set(Some(start.code.clone()));
            // Up to 5 minutes, every 2 s, while this form is shown (and this code is the one
            // shown: a new code or leaving the page stops it).
            let current =
                || code.try_get_untracked().flatten().as_deref() == Some(start.code.as_str());
            for _ in 0..150 {
                state::sleep(2000).await;
                if !current() {
                    return;
                }
                match auth.quick_connect_poll(&base, &start.secret).await {
                    Ok(s) => {
                        if !current() {
                            return;
                        }
                        finish(&c, s, &served).await;
                        return go_on_from(&from, navigate);
                    }
                    Err(Error::Pending) => {}
                    Err(e) => {
                        code.try_set(None);
                        return error.set(Some(sign_in_error(&e, &base)));
                    }
                }
            }
            code.try_set(None);
            error.set(Some(tr!(
                "The Quick Connect code expired. Ask for a new one."
            )));
        });
    };
    view! {
        <form class="form" on:submit=submit>
            <h2>{entry.name.clone()}</h2>
            {ask_url.then(|| view! {
                <label>{tr!("Server address (ask the person who gave you your login)")}<input type="text" inputmode="url" autocapitalize="off" spellcheck="false" placeholder="jellyfin.example.org"
                    prop:value=move || url.get() on:input=move |ev| url.set(event_target_value(&ev)) /></label>
            })}
            <label>{tr!("Username")}<input autocomplete="username" prop:value=move || user.get()
                on:input=move |ev| user.set(event_target_value(&ev)) /></label>
            <label>{tr!("Password")}<input node_ref=password_field type="password" autocomplete="current-password" prop:value=move || pass.get()
                on:input=move |ev| pass.set(event_target_value(&ev)) /></label>
            <div class="actions">
                <button class="primary" type="submit" disabled=move || busy.get()>{tr!("Sign in")}</button>
                <button type="button" disabled=move || busy.get() on:click=quick>{tr!("Use a code from another Jellyfin app (Quick Connect)")}</button>
            </div>
            {move || code.get().map(|k| view! {
                <p class="code-hint">{
                    let (before, after) = crate::ui::around(&tr!("In a Jellyfin app where you're signed in, open Quick Connect and enter {code}"), "{code}");
                    view! { {before}<strong class="code">{k}</strong>{after} }
                }</p>

            })}
            {move || error.get().map(|e| view! { <ErrorText text=e /> })}
        </form>
    }
}

#[component]
fn PlexForm(entry: ServerEntry, served: Vec<ServerEntry>) -> impl IntoView {
    let c = state::ctx();
    let navigate = use_navigate();
    let error = RwSignal::new(None::<String>);
    let waiting = RwSignal::new(false);
    // "Another Plex server" (no server named): the account's servers, when it has several.
    let choices = RwSignal::new(None::<(String, Vec<media_api::plex::PlexServerResource>)>);
    let any = entry.id.is_empty();
    let title = entry.name.clone();
    let done = {
        let (c, served, navigate) = (c.clone(), served.clone(), navigate.clone());
        move |s: Session, plex_tv: String, from: String| {
            let (c, served, navigate) = (c.clone(), served.clone(), navigate.clone());
            spawn_local(async move {
                // The watchlist (My list) lives on plex.tv, under the account's own token.
                c.set_plex_tv_token(&state::account_key(&s), &plex_tv);
                finish(&c, s, &served).await;
                go_on_from(&from, navigate);
            });
        }
    };
    let start = {
        let (c, done, entry) = (c.clone(), done.clone(), entry.clone());
        move |_| {
            let (c, done, entry) = (c.clone(), done.clone(), entry.clone());
            error.set(None);
            choices.set(None);
            waiting.set(true);
            let win = open_plex_tab();
            let from = here();
            spawn_local(async move {
                let token =
                    match plex_tv_token(&c, win.as_ref(), || waiting.try_get_untracked().is_some())
                        .await
                    {
                        // This page is gone: nothing to show it on.
                        Ok(None) => return,
                        Ok(Some(t)) => t,
                        Err(e) => {
                            error.try_set(Some(e));
                            waiting.try_set(false);
                            return;
                        }
                    };
                if any {
                    let auth = PlexAuth::new(c.http.clone(), c.client.clone());
                    match auth.servers(&token).await {
                        Ok(list) if list.len() > 1 => {
                            choices.try_set(Some((token, list)));
                            waiting.try_set(false);
                            return;
                        }
                        Ok(_) => {}
                        Err(e) => {
                            error.try_set(Some(sign_in_error(&e, "")));
                            waiting.try_set(false);
                            return;
                        }
                    }
                }
                match plex_session(&c, &token, &entry.id, &entry.url).await {
                    Ok(s) => done(s, token, from),
                    Err(e) => {
                        error.try_set(Some(e));
                    }
                }
                waiting.try_set(false);
            });
        }
    };
    let pick = move |token: String, id: String| {
        let (c, done) = (c.clone(), done.clone());
        error.set(None);
        waiting.set(true);
        let from = here();
        spawn_local(async move {
            match plex_session(&c, &token, &id, "").await {
                Ok(s) => done(s, token, from),
                Err(e) => {
                    error.try_set(Some(e));
                }
            }
            waiting.try_set(false);
        });
    };
    view! {
        <div class="form">
            <h2>{title}</h2>
            {move || match choices.get() {
                None => view! {
                    <p class="muted">{tr!("Plex opens in a new tab: sign in there, then come back.")}</p>
                    <div class="actions">
                        <button class="primary" on:click=start.clone() disabled=move || waiting.get()>
                            {move || if waiting.get() { tr!("Waiting for Plex…") } else { tr!("Sign in with Plex") }}
                        </button>
                    </div>
                }.into_any(),
                Some((token, list)) => {
                    let pick = pick.clone();
                    view! {
                        <p class="muted">{tr!("Choose a server")}</p>
                        <div class="choices">
                            {list.into_iter().map(|srv| {
                                let (pick, token, id) = (pick.clone(), token.clone(), srv.machine_id.clone());
                                view! {
                                    <button class="choice" disabled=move || waiting.get() on:click=move |_| pick(token.clone(), id.clone())>
                                        <strong>{srv.name.clone()}</strong>
                                        <span class="muted">{if srv.owned { tr!("Your server") } else { tr!("Shared with you") }}</span>
                                    </button>
                                }
                            }).collect_view()}
                        </div>
                    }.into_any()
                }
            }}
            {move || error.get().map(|e| view! { <ErrorText text=e /> })}
        </div>
    }
}

/// The Plex login on the server `id` (else the account's first one) for a plex.tv token,
/// reached at `url` when given.
pub async fn plex_session(c: &Ctx, token: &str, id: &str, url: &str) -> Result<Session, String> {
    let auth = PlexAuth::new(c.http.clone(), c.client.clone());
    let plain = |e: Error| sign_in_error(&e, "");
    let user = auth.user(token).await.map_err(plain)?;
    let servers = auth.servers(token).await.map_err(plain)?;
    let server = servers
        .iter()
        .find(|s| s.machine_id == id)
        .or_else(|| servers.first())
        .ok_or_else(|| tr!("Your Plex account has no server."))?;
    let preferred = (!url.is_empty()).then_some(url);
    auth.connect(server, &user, preferred).await.map_err(plain)
}

/// A tab for plex.tv's sign-in, opened right away (inside the click) so pop-up blockers allow
/// it; [`plex_tv_token`] fills it once the PIN exists.
pub fn open_plex_tab() -> Option<web_sys::Window> {
    web_sys::window().and_then(|w| {
        w.open_with_url_and_target("about:blank", "_blank")
            .ok()
            .flatten()
    })
}

/// Signs in to plex.tv in `win` (from [`open_plex_tab`]) with a PIN: the account's token, or
/// None when `alive` says the page asking is gone. The tab is closed at the end.
pub async fn plex_tv_token(
    c: &Ctx,
    win: Option<&web_sys::Window>,
    alive: impl Fn() -> bool,
) -> Result<Option<String>, String> {
    let auth = PlexAuth::new(c.http.clone(), c.client.clone());
    let plain = |e: Error| sign_in_error(&e, "");
    let result = async {
        let Some(w) = win else {
            return Err(tr!("Allow pop-ups for this site, then try again."));
        };
        let pin = auth.create_pin(true).await.map_err(plain)?;
        let _ = w.location().set_href(&pin.auth_url);
        // Once the Plex tab is closed, one last look (it may close right after saying yes),
        // then stop. Leaving the page stops too.
        let mut closed = false;
        for _ in 0..150 {
            state::sleep(2000).await;
            if !alive() {
                return Ok(None);
            }
            match auth.check_pin(pin.id).await {
                Ok(t) => return Ok(Some(t)),
                Err(Error::Pending) if closed => {
                    return Err(tr!("The Plex tab was closed before signing in."));
                }
                Err(Error::Pending) => closed = w.closed().unwrap_or(false),
                Err(e) => return Err(plain(e)),
            }
        }
        Err(tr!("The Plex sign-in timed out."))
    }
    .await;
    if let Some(w) = win {
        let _ = w.close();
    }
    result
}

/// `base`: the server's address, when known (to explain a blocked http one).
fn sign_in_error(e: &Error, base: &str) -> String {
    match e {
        Error::Unauthorized => tr!("Wrong username or password."),
        Error::Network { .. } if base.starts_with("http://") && page_is_https() => {
            tr!(
                "This site is secure (https), so the browser won't talk to a server on plain http. Use its https address."
            )
        }
        Error::Network { .. } => {
            tr!("Can't reach the server. Check the address and your connection.")
        }

        other => state::plain(other),
    }
}

fn page_is_https() -> bool {
    Ctx::origin().starts_with("https://")
}

/// The sections of Settings: the same, in the same order, on every platform
/// (docs/settings.md). The web has no "Menu & pages" nor "Downloads"; "Admin" is for admins.
const SECTIONS: [&str; 7] = [
    "account", "servers", "requests", "playback", "audio", "device", "admin",
];

/// A section's title, in the selected language.
fn section_title(id: &str) -> String {
    match id {
        "account" => tr!("Account"),
        "servers" => tr!("Servers"),
        "requests" => tr!("Requests"),
        "playback" => tr!("Playback"),
        "audio" => tr!("Audio & subtitles"),
        "admin" => tr!("Admin"),
        _ => tr!("This device"),
    }
}

/// A section's icon in the list (the apps' icons).
fn section_icon(id: &str) -> &'static str {
    use crate::icons;
    match id {
        "account" => icons::PERSON,
        "servers" => icons::LIBRARY,
        "requests" => icons::ADD,
        "playback" => icons::PLAY,
        "audio" => icons::SUBTITLES,
        "admin" => icons::SETTINGS,
        _ => icons::PHONE,
    }
}

/// What is set in a section now, under its name in the list (as the apps).
fn section_summary(id: &str, c: &Ctx) -> String {
    let p = crate::prefs::load();
    let on = |b: bool| if b { tr!("on") } else { tr!("off") };
    match id {
        "account" => match c.keep.get() {
            Some(k) => {
                let name = c.me.get().map(|m| m.name).unwrap_or(k.user_name);
                let host = window().location().host().unwrap_or_default();
                [name, host]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ")
            }
            None => tr!("No AlwyWatch account · connect to AlwyWatch"),
        },
        "servers" => {
            let list: Vec<String> = c
                .accounts
                .get()
                .iter()
                .map(|a| format!("{} ({:?})", a.server_name, a.kind))
                .collect();
            if list.is_empty() {
                tr!("No server yet")
            } else {
                list.join(" · ")
            }
        }
        "requests" => {
            if c.keep.get().is_some() && c.me.get().is_some_and(|m| m.services.requests) {
                tr!("Through your AlwyWatch server")
            } else {
                tr!("Off")
            }
        }
        "playback" => tr!(
            "Skip intros {intros} · next episode {next} · −{back} s / +{forward} s",
            intros = on(p.auto_skip_intro),
            next = on(p.auto_next),
            back = p.seek_back_s,
            forward = p.seek_forward_s
        ),
        "audio" => {
            let audio = if p.audio_lang.is_empty() {
                tr!("Original audio")
            } else {
                crate::prefs::language_name(&p.audio_lang)
            };
            let subs = match p.sub_mode.as_str() {
                "forced" => tr!("subtitles forced only"),
                "always" => tr!("subtitles always"),
                "off" => tr!("subtitles off"),
                _ => tr!("subtitles automatic"),
            };
            let size = match p.sub_size.as_str() {
                "small" => tr!("small"),
                "large" => tr!("large"),
                "huge" => tr!("huge"),
                _ => tr!("normal"),
            };
            [audio, subs, size].join(" · ")
        }
        "admin" => tr!("People, countdown, invitations, server status"),
        _ => {
            let n = crate::profiles::list().len().max(1) as u64;
            let lang = i18n::languages()
                .into_iter()
                .find(|(code, _)| *code == i18n::language())
                .map(|(_, name)| name.to_owned());
            [
                Some(i18n::trn!("{n} profile", "{n} profiles", n)),
                lang,
                Some(format!("AlwyWatch {}", env!("CARGO_PKG_VERSION"))),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ")
        }
    }
}

/// Section ids of earlier versions (bookmarks, links in the apps) → today's.
fn current_section(id: &str) -> &str {
    match id {
        "alwywatch" | "services" => "account",
        "profiles" | "about" => "device",
        other => other,
    }
}

/// `/settings`, `/settings/:section` and `/settings/account/password`: the sections on the
/// left, one shown at a time.
#[component]
pub fn Settings() -> impl IntoView {
    let c = state::ctx();
    let (keep, me) = (c.keep, c.me);
    let admin = Memo::new(move |_| {
        keep.with(|k| k.as_ref().is_some_and(|k| k.is_admin))
            || me.with(|m| m.as_ref().is_some_and(|m| m.is_admin))
    });
    let params = leptos_router::hooks::use_params_map();
    let navigate = use_navigate();
    // An old section's address shows its new one.
    Effect::new(move |_| {
        let Some(id) = params.read().get("section") else {
            return;
        };
        let now = current_section(&id);
        if now != id {
            navigate(
                &format!("/settings/{now}"),
                leptos_router::NavigateOptions {
                    replace: true,
                    ..Default::default()
                },
            );
        }
    });
    let section = Memo::new(move |_| {
        params
            .read()
            .get("section")
            .map(|s| current_section(&s).to_owned())
            .filter(|s| SECTIONS.contains(&s.as_str()) && (s != "admin" || admin.get()))
            .unwrap_or_else(|| "account".into())
    });
    let sub = Memo::new(move |_| params.read().get("sub"));
    // Phones show the list of sections first, then one section on its own page (as the apps);
    // wide screens keep the list on the left and a section beside it.
    let at_list = Memo::new(move |_| params.read().get("section").is_none());
    let list_c = c.clone();
    view! {
        <div class="settings-title" class:at-list=move || at_list.get()>
            <a href="/settings" class="iconbtn settings-up" aria-label=tr!("Back") title=tr!("Back")>
                <crate::icons::Icon path=crate::icons::ARROW_BACK />
            </a>
            <h1 class="wide-only">{tr!("Settings")}</h1>
            <h1 class="narrow-only">{move || if at_list.get() { tr!("Settings") } else { section_title(&section.get()) }}</h1>
        </div>
        <section class="group settings-list" class:at-list=move || at_list.get()>
            {SECTIONS.iter().map(|id| {
                let id = *id;
                let c = list_c.clone();
                view! {
                    <Show when=move || id != "admin" || admin.get()>
                        {let c = c.clone(); view! {
                        <a href=format!("/settings/{id}") class="row link-row">
                            <span class="row-icon"><crate::icons::Icon path=section_icon(id) /></span>
                            <div class="row-text"><strong>{section_title(id)}</strong>
                                <div class="muted small">{let c = c.clone(); move || section_summary(id, &c)}</div></div>
                            <span class="chev"><crate::icons::Icon path=crate::icons::CHEVRON_RIGHT /></span>
                        </a>
                        }}
                    </Show>
                }
            }).collect_view()}
        </section>
        <div class="settings" class:at-list=move || at_list.get()>
            <nav class="settings-nav" aria-label=tr!("Settings sections")>
                {SECTIONS.iter().map(|id| {
                    let id = *id;
                    view! {
                        <Show when=move || id != "admin" || admin.get()>
                            <a href=format!("/settings/{id}") aria-current=move || (section.get() == id).then_some("page")>{section_title(id)}</a>
                        </Show>
                    }
                }).collect_view()}
            </nav>
            <div class="settings-body">
                {move || match (section.get().as_str(), sub.get().as_deref()) {
                    ("account", Some("password")) => view! { <crate::account::PasswordAndPasskeys /> }.into_any(),
                    ("account", _) => view! { <crate::account::AccountSection /> }.into_any(),
                    ("servers", _) => view! { <ServersSection /> }.into_any(),
                    ("requests", _) => view! { <crate::request::RequestsSettings /> }.into_any(),
                    ("playback", _) => view! { <crate::prefs::PlaybackSettings /> }.into_any(),
                    ("audio", _) => view! { <crate::prefs::AudioSettings /> }.into_any(),
                    ("admin", Some("server")) => view! { <crate::admin::ServerSettingsPage /> }.into_any(),
                    ("admin", _) => view! {
                        <section class="group">
                            <leptos_router::components::A href="/dashboard" attr:class="row link-row">
                                <div><strong>{tr!("Dashboard")}</strong>
                                    <div class="muted small">{tr!("What plays now, direct play or converted, bandwidth, CPU, RAM and who watched what")}</div></div>
                                <span>"›"</span>
                            </leptos_router::components::A>
                            <leptos_router::components::A href="/settings/admin/server" attr:class="row link-row">
                                <div><strong>{tr!("Server settings")}</strong>
                                    <div class="muted small">{tr!("Media servers, Maintainerr, Seerr, Tautulli, email, sign-up")}</div></div>
                                <span>"›"</span>
                            </leptos_router::components::A>
                        </section>
                        <crate::keep::Admin />
                        <crate::admin::Invitations />
                        <crate::keep::ServerStatusView />
                    }.into_any(),
                    _ => view! {
                        <crate::profiles::ProfilesSettings />
                        <crate::account::SignInAnotherDevice />
                        <crate::lang::LanguageSetting />
                        <section class="group">
                            <h2>{tr!("Storage")}</h2>
                            <p class="muted small">{tr!("Sign-ins are kept in this browser only. Playback settings and your list of servers follow your AlwyWatch account. Sign out on shared computers.")}</p>
                        </section>
                        <section class="group">
                            <h2>{tr!("About")}</h2>
                            <p>{format!("AlwyWatch {}", env!("CARGO_PKG_VERSION"))}</p>
                            <p class="muted small">{tr!("Free software under the GNU AGPL v3 or later.")}</p>
                        </section>
                    }.into_any(),
                }}
            </div>
        </div>
    }
}

#[component]
fn ServersSection() -> impl IntoView {
    let c = state::ctx();
    view! {
        <section class="group">
            <h2>{tr!("Your Jellyfin and Plex servers")}</h2>
            {move || {
                let c = c.clone();
                c.accounts.get().into_iter().map(|s| {
                    let key = state::account_key(&s);
                    let c = c.clone();
                    let kind = format!("{:?}", s.kind);
                    let server = s.server_name.clone();
                    let (before, after) = crate::ui::around(&tr!("{name} on {server}", server = s.server_name.clone()), "{name}");
                    view! {
                        <div class="row">
                            <div>{before}<strong>{s.user_name.clone()}</strong>{after}
                                <span class="muted">" · "{kind}</span></div>
                            <button on:click=move |_| {
                                // The login AlwyWatch is used with: Leaving soon, requests and
                                // rooms go with it, said before.
                                let linked = c.keep.get_untracked().is_some_and(|k| k.account == key);
                                let question = if linked {
                                    tr!("Sign out of {server}? AlwyWatch is used with this login: Leaving soon, requests and watch together go until you connect another one.", server = server.clone())
                                } else {
                                    tr!("Sign out of {server} in this browser?", server = server.clone())
                                };
                                if crate::account::confirm(&question) {
                                    c.remove_account(&key);
                                }
                            }>{tr!("Sign out")}</button>
                        </div>
                    }
                }).collect_view()
            }}
            <LinkedRows />
            <leptos_router::components::A href="/signin" attr:class="button">{tr!("Add a server")}</leptos_router::components::A>
        </section>
        <MenuLibraries />
        <SyncSection />
    }
}

/// Settings → Servers: the menu's libraries, shown or hidden and in which order (the same
/// keys as the apps, synced).
#[component]
fn MenuLibraries() -> impl IntoView {
    let Some(crate::prefs::MenuPrefs(menu)) = use_context::<crate::prefs::MenuPrefs>() else {
        return ().into_any();
    };
    let libs =
        state::load::<Vec<(String, String, String, String)>>(state::LIBS).unwrap_or_default();
    if libs.is_empty() {
        return ().into_any();
    }
    let save = move |f: &dyn Fn(&mut crate::prefs::PlayerPrefs, Vec<String>)| {
        // Today's order of every library (the new ones too), then the change.
        let ids: Vec<String> =
            menu.with_untracked(|p| crate::prefs::arrange(libs_ids(), |s| s.as_str(), p, true));
        let mut p = crate::prefs::load();
        f(&mut p, ids);
        crate::prefs::save(&p);
        menu.set(p);
    };
    view! {
        <section class="group">
            <h2>{tr!("Libraries in the menu")}</h2>
            {move || {
                let rows = menu.with(|p| crate::prefs::arrange(libs.clone(), |l| l.1.as_str(), p, true));
                rows.into_iter().enumerate().map(|(i, (_, id, title, server))| {
                    let hidden = menu.with(|p| p.menu_hidden.contains(&id));
                    let (id1, id2) = (id.clone(), id.clone());
                    view! {
                        <div class="row">
                            <div class:muted=hidden><strong>{title}</strong><span class="muted small">" · "{server}</span></div>
                            <span class="actions tight">
                                {(i > 0).then(|| view! {
                                    <button type="button" class="small" on:click=move |_| save(&|p, mut ids| {
                                        if let Some(at) = ids.iter().position(|x| *x == id1) && at > 0 {
                                            ids.swap(at, at - 1);
                                        }
                                        p.menu_libs = ids;
                                    })>{tr!("Move up")}</button>
                                })}
                                <button type="button" class="small" on:click=move |_| save(&|p, _| {
                                    if let Some(at) = p.menu_hidden.iter().position(|h| *h == id2) {
                                        p.menu_hidden.remove(at);
                                    } else {
                                        p.menu_hidden.push(id2.clone());
                                    }
                                })>{if hidden { tr!("Show in menu") } else { tr!("Hide") }}</button>
                            </span>
                        </div>
                    }
                }).collect_view()
            }}
            <p class="muted small">{tr!("The same order and choices on your other devices.")}</p>
        </section>
    }
    .into_any()
}

/// The ids of the libraries the home found last.
fn libs_ids() -> Vec<String> {
    state::load::<Vec<(String, String, String, String)>>(state::LIBS)
        .unwrap_or_default()
        .into_iter()
        .map(|l| l.1)
        .collect()
}

/// Settings → Servers: my logins linked to the AlwyWatch account, not signed in in this
/// browser, each signed in with one click.
#[component]
fn LinkedRows() -> impl IntoView {
    let c = state::ctx();
    let rows = RwSignal::new(Vec::<(String, String, String)>::new());
    let status = RwSignal::new(None::<(String, String)>);
    let load = {
        let c = c.clone();
        move || {
            let c = c.clone();
            spawn_local(async move {
                let list = linked_not_here(&c).await;
                rows.try_set(list);
            });
        }
    };
    load();
    move || {
        let c = c.clone();
        let load = load.clone();
        rows.get()
            .into_iter()
            .map(|(id, name, server)| {
                let (before, after) =
                    crate::ui::around(&tr!("{name} on {server}", server = server), "{name}");
                let (c, load, id2) = (c.clone(), load.clone(), id.clone());
                let id3 = id.clone();
                view! {
                    <div class="row">
                        <div>{before}<strong>{name}</strong>{after}
                            <div class="muted">{move || match status.get() {
                                Some((s, text)) if s == id3 => text,
                                _ => tr!("Linked to your account, not signed in on this device"),
                            }}</div></div>
                        <button class="primary" on:click=move |_| {
                            let (c, load, id) = (c.clone(), load.clone(), id2.clone());
                            status.set(Some((id.clone(), tr!("Signing in…"))));
                            spawn_local(async move {
                                match sign_in_linked(&c, &id).await {
                                    Ok(()) => {
                                        status.try_set(None);
                                        load();
                                    }
                                    Err(e) => {
                                        status.try_set(Some((id, e)));
                                    }
                                }
                            });
                        }>{tr!("Sign in")}</button>
                    </div>
                }
            })
            .collect_view()
    }
}

/// Settings → Servers: what follows you across devices, and a button to bring it now.
#[component]
fn SyncSection() -> impl IntoView {
    let busy = RwSignal::new(false);
    let result = RwSignal::new(None::<Result<String, String>>);
    let run = move |_| {
        busy.set(true);
        result.set(None);
        leptos::task::spawn_local(async move {
            let r = crate::sync::sync()
                .await
                .map(|o| match (o.pulled, o.pushed) {
                    (0, 0) => tr!("Already up to date."),
                    (p, s) => tr!(
                        "Synced: {pulled} taken from your other devices, {sent} sent to them.",
                        pulled = p,
                        sent = s
                    ),
                });
            busy.try_set(false);
            result.try_set(Some(r));
        });
    };
    view! {
        <section class="group">
            <h2>{tr!("Sync with your other devices")}</h2>
            <p class="muted small">{tr!("Your playback preferences and the list of your servers follow your AlwyWatch account, as in the apps. Sign-ins don't: sign in on each device. This happens when the page opens and when you change a preference; to do it now:")}</p>
            <div class="actions">
                <button on:click=run disabled=move || busy.get()>
                    {move || if busy.get() { tr!("Syncing…") } else { tr!("Sync now") }}
                </button>
                {move || result.get().map(|r| match r {
                    Ok(m) => view! { <span class="muted small" role="status">{m}</span> }.into_any(),
                    Err(e) => view! { <ErrorText text=e /> }.into_any(),
                })}
            </div>
        </section>
    }
}
