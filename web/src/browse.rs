// SPDX-License-Identifier: AGPL-3.0-or-later
//! Home, libraries, title pages and search. Pages show the last copy kept in the browser at
//! once, then refresh it (never a blank page for data we already had).

use i18n::tr;
use std::collections::{HashMap, HashSet};

use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::components::A;
use leptos_router::hooks::{use_params_map, use_query_map};
use media_api::{
    AnyServer, ImageKind, Item, ItemKind, ItemQuery, LibraryKind, MediaServer, RailNote, SortBy,
};
use seerr::{SeerrMediaType, SeerrResult};

use crate::state::{self, fmt_time};
use crate::ui::{Card, ErrorText, Grid, Loading, Rail};

/// Rows of the home: title, (account, item) cards, 16:9 cards, notes of "recently added" show
/// cards (what is new, what opening them shows).
/// Title, cards (account, item), landscape, notes, where its "See all" goes.
type Rails = Vec<(String, Vec<(String, Item)>, bool, Vec<RailNote>, String)>;

/// Cards in a "recently added" row, and entries asked of a shows library (they come episode
/// by episode and are grouped per show, like the apps).
const LATEST_CARDS: u32 = 20;

/// One per title across servers (the first server's copy wins).
fn same_as(i: &Item) -> String {
    let p = &i.provider_ids;
    match (&p.tmdb, &p.imdb, &p.tvdb) {
        (Some(t), _, _) => format!("{:?}:tmdb:{t}", i.kind),
        (_, Some(t), _) => format!("{:?}:imdb:{t}", i.kind),
        (_, _, Some(t)) => format!("{:?}:tvdb:{t}", i.kind),
        _ => format!(
            "{:?}:{}:{}",
            i.kind,
            i.title.to_lowercase(),
            i.year.unwrap_or(0)
        ),
    }
}

fn dedupe(list: Vec<(String, Item)>) -> Vec<(String, Item)> {
    let mut seen = HashSet::new();
    list.into_iter()
        .filter(|(_, i)| seen.insert(same_as(i)))
        .collect()
}

/// A library chip on the home page: account, library id, title, server name.
type LibLink = (String, String, String, String);

/// One server's part of the home page.
struct ServerHome {
    resume: Vec<(String, Item)>,
    next: Vec<(String, Item)>,
    latest: Rails,
    libs: Vec<LibLink>,
    /// The server answered (else its part is left as it was).
    ok: bool,
}

async fn load_server(c: &state::Ctx, acc: String, srv: AnyServer) -> ServerHome {
    let ((resume, next), libs) = state::join2(
        state::join2(srv.resume(50), srv.next_up(20)),
        srv.libraries(),
    )
    .await;
    if let Err(e) = &resume {
        c.failed(&acc, e);
    }
    let ok = resume.is_ok() || libs.is_ok();
    let libs: Vec<_> = libs
        .unwrap_or_default()
        .into_iter()
        .filter(|l| l.kind != LibraryKind::Other)
        .collect();
    let latest = state::join_all(libs.iter().map(|l| {
        media_api::latest_for_row(&srv, &l.id, l.kind == LibraryKind::Shows, LATEST_CARDS)
    }))
    .await;
    // Next episodes dated by when their show was last really watched (as in the apps), so
    // they sort with what is in progress and old shows leave the row.
    let mut next = next.unwrap_or_default();
    let shows: Vec<String> = next.iter().filter_map(|e| e.series_id.clone()).collect();
    let watched = srv.shows_last_watched(&shows).await.unwrap_or_default();
    for e in &mut next {
        e.user.last_played_at = e.series_id.as_ref().and_then(|s| watched.get(s).copied());
    }
    let tag = |l: Vec<Item>| l.into_iter().map(|i| (acc.clone(), i)).collect::<Vec<_>>();
    let server = srv.session().server_name.clone();
    ServerHome {
        resume: tag(resume.unwrap_or_default()),
        next: tag(next),
        latest: libs
            .iter()
            .zip(latest)
            .filter_map(|(lib, l)| {
                let r = media_api::recently_added(l.ok()?, LATEST_CARDS as usize);
                Some((
                    tr!("Recently added in {library}", library = lib.title),
                    tag(r.items),
                    false,
                    r.notes,
                    format!("/library/{acc}/{}?sort=added", lib.id),
                ))
            })
            .collect(),
        libs: libs
            .into_iter()
            .map(|l| (acc.clone(), l.id, l.title, server.clone()))
            .collect(),
        ok,
    }
}

/// Every server at once. None when none of them answered (offline: keep what we had).
/// Titles taken out of Continue watching in this browser: "account|id" → when (seconds).
const HIDDEN: &str = "aw.hidden";

/// The same on every device of the viewer (synced with the apps): "hidden.<sign-in>.<id>" →
/// "change time (ms) ␟ when (s)", the apps' setting.
pub const SYNCED_HIDDEN: &str = "aw.sync.hidden";

fn synced_hidden_key(acc: &str, id: &str) -> Option<String> {
    let s = state::ctx().session(acc)?;
    Some(format!("hidden.{}.{id}", crate::tracks::account_id(&s)))
}

pub fn hide_from_continue(acc: &str, id: &str) {
    let now = js_sys::Date::now();
    let mut h = state::load::<HashMap<String, i64>>(HIDDEN).unwrap_or_default();
    h.insert(format!("{acc}|{id}"), (now / 1000.0) as i64);
    state::save(HIDDEN, &h);
    if let Some(k) = synced_hidden_key(acc, id) {
        let mut s = state::load::<HashMap<String, String>>(SYNCED_HIDDEN).unwrap_or_default();
        s.insert(k, format!("{}\u{1f}{}", now as i64, (now / 1000.0) as i64));
        state::save(SYNCED_HIDDEN, &s);
        leptos::task::spawn_local(async {
            let _ = crate::sync::sync().await;
        });
    }
}

/// When a title was taken out of Continue watching, here or on another device.
fn hidden_at(
    local: &HashMap<String, i64>,
    synced: &HashMap<String, String>,
    acc: &str,
    id: &str,
) -> Option<i64> {
    let mine = local.get(&format!("{acc}|{id}")).copied();
    let shared = synced_hidden_key(acc, id)
        .and_then(|k| synced.get(&k).cloned())
        .and_then(|v| {
            v.split_once('\u{1f}')
                .and_then(|(_, at)| at.parse::<i64>().ok())
        });
    mine.max(shared)
}

/// Whether the home's last copy shows this title in Continue watching (its next episode too).
pub fn in_continue(acc: &str, id: &str) -> bool {
    state::load::<Rails>(state::HOME).is_some_and(|r| {
        r.iter()
            .filter(|(_, _, _, _, l)| l == "/continue")
            .any(|(_, items, _, _, _)| items.iter().any(|(a, i)| a == acc && i.id == id))
    })
}

/// Takes a title out of Continue watching: on the server (Plex, or what Jellyfin has in
/// progress), else in this browser until it is played again; gone from the home's copy at once.
pub async fn remove_from_continue(acc: &str, id: &str) {
    if let Some(srv) = state::ctx().server(acc) {
        use media_api::MediaServer;
        if !srv.remove_from_continue_watching(id).await.unwrap_or(false) {
            hide_from_continue(acc, id);
        }
    } else {
        hide_from_continue(acc, id);
    }
    if let Some(mut r) = state::load::<Rails>(state::HOME) {
        for (_, items, _, _, l) in r.iter_mut() {
            if l == "/continue" {
                items.retain(|(a, i)| !(a == acc && i.id == id));
            }
        }
        state::save(state::HOME, &r);
    }
}

/// The player stopped `item` at `position_ms`: the home's copy of Continue watching follows at
/// once (until the home's next refresh), so the show page's Resume and the home row say where
/// it is now. Watched to the end (90 %, the servers' rule): out of the row; else first in it,
/// in place of the show's other episode.
pub fn note_stopped(acc: &str, item: &Item, position_ms: u64, duration_ms: Option<u64>) {
    if !matches!(item.kind, ItemKind::Movie | ItemKind::Episode) {
        return;
    }
    let Some(mut r) = state::load::<Rails>(state::HOME) else {
        return;
    };
    let finished = duration_ms.is_some_and(|d| d > 0 && position_ms * 10 >= d * 9);
    let now = (js_sys::Date::now() / 1000.0) as i64;
    for (_, items, _, _, l) in r.iter_mut() {
        if l != "/continue" {
            continue;
        }
        let same_show = |i: &Item| {
            item.kind == ItemKind::Episode && i.series_id.is_some() && i.series_id == item.series_id
        };
        let old = items
            .iter()
            .position(|(a, i)| a == acc && i.id == item.id)
            .map(|at| items.remove(at).1);
        items.retain(|(a, i)| !(a == acc && same_show(i)));
        if finished || position_ms == 0 {
            continue;
        }
        let mut e = old.unwrap_or_else(|| item.clone());
        e.user.position_ms = position_ms;
        e.user.played = false;
        e.user.last_played_at = Some(now);
        items.insert(0, (acc.to_owned(), e));
    }
    state::save(state::HOME, &r);
}

async fn load_home(c: &state::Ctx) -> Option<(Rails, Vec<LibLink>)> {
    let parts = state::join_all(
        c.servers()
            .into_iter()
            .map(|(acc, srv)| load_server(c, acc, srv)),
    )
    .await;
    if !parts.iter().any(|p| p.ok) {
        return None;
    }
    let mut resume = Vec::new();
    let mut next = Vec::new();
    let mut latest: Rails = Vec::new();
    let mut libs = Vec::new();
    for p in parts {
        resume.extend(p.resume);
        next.extend(p.next);
        latest.extend(p.latest);
        libs.extend(p.libs);
    }
    // Taken out here (Jellyfin's "next up" can't be): until watched again since.
    let hidden = state::load::<HashMap<String, i64>>(HIDDEN).unwrap_or_default();
    let synced = state::load::<HashMap<String, String>>(SYNCED_HIDDEN).unwrap_or_default();
    let shown = |(acc, i): &(String, Item)| {
        hidden_at(&hidden, &synced, acc, &i.id)
            .is_none_or(|at| i.user.last_played_at.unwrap_or(0) > at)
    };
    resume.retain(shown);
    next.retain(shown);
    // The apps' row (media_api::continue_watching_by): in progress and next episodes by
    // recency, Plex's On Deck rules; then one card for a title on two servers.
    let now = (js_sys::Date::now() / 1000.0) as i64;
    let watching = dedupe(media_api::continue_watching_by(
        &resume,
        &next,
        |(_, i)| i,
        now,
    ));
    // Posters, as in the apps (the show's name on an episode).
    let mut rails: Rails = vec![(
        tr!("Continue watching"),
        watching,
        false,
        vec![],
        "/continue".into(),
    )];
    rails.extend(latest);
    Some((rails, libs))
}

thread_local! {
    /// Where the home was scrolled to when it was left (Back from a title comes back there).
    static HOME_Y: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
}

/// Scrolls the window back to `y` once the page is laid out (the router may also scroll to the
/// top after us).
fn restore_window_y(y: f64) {
    if y <= 0.0 {
        return;
    }
    spawn_local(async move {
        for wait in [0, 60, 150, 300, 600] {
            state::sleep(wait).await;
            let Some(w) = web_sys::window() else { return };
            w.scroll_to_with_x_and_y(0.0, y);
            if (w.scroll_y().unwrap_or(0.0) - y).abs() < 2.0 {
                return;
            }
        }
    });
}

#[component]
pub fn Home() -> impl IntoView {
    let c = state::ctx();
    // The last copy at once, then the servers' (one request per server at the same time).
    let rails = RwSignal::new(state::load::<Rails>(state::HOME));
    // Back from a title: where the page was. Kept as it scrolls: when this page goes, the next
    // one may already have scrolled the window to its top.
    if rails.get_untracked().is_some() {
        restore_window_y(HOME_Y.with(std::cell::Cell::get));
    }
    let last_y = StoredValue::new(HOME_Y.with(std::cell::Cell::get));
    let scroll_watch = window_event_listener(leptos::ev::scroll, move |_| {
        if let Some(y) = web_sys::window().and_then(|w| w.scroll_y().ok()) {
            last_y.try_set_value(y);
        }
    });
    on_cleanup(move || {
        scroll_watch.remove();
        HOME_Y.with(|h| h.set(last_y.try_get_value().unwrap_or(0.0)));
    });
    let libs = RwSignal::new(state::load::<Vec<LibLink>>(state::LIBS).unwrap_or_default());
    let offline = RwSignal::new(false);
    // Only the latest load counts (an account added or removed meanwhile starts another).
    let seq = StoredValue::new(0u32);
    Effect::new(move |_| {
        c.accounts.track();
        let c = c.clone();
        seq.update_value(|s| *s += 1);
        let mine = seq.get_value();
        spawn_local(async move {
            let res = load_home(&c).await;
            if seq.try_get_value() != Some(mine) {
                return;
            }
            match res {
                Some((fresh, l)) => {
                    state::save(state::HOME, &fresh);
                    state::save(state::LIBS, &l);
                    offline.set(false);
                    rails.set(Some(fresh));
                    libs.set(l);
                }
                None => {
                    offline.set(true);
                    rails.update(|r| {
                        r.get_or_insert_with(Vec::new);
                    });
                }
            }
        });
    });
    view! {
        <div class="chips">
            {move || libs.get().into_iter().map(|(acc, id, title, server)| view! {
                <A href=format!("/library/{acc}/{id}") attr:class="chip" attr:title=server>{title}</A>
            }).collect_view()}
        </div>
        {move || offline.get().then(|| view! {
            <ErrorText text=tr!("Can't reach your servers right now. Showing what was here last time.") />
        })}
        {move || match rails.get() {
            None => view! { <Loading /> }.into_any(),
            Some(r) if r.iter().all(|(_, items, _, _, _)| items.is_empty()) && !offline.get() => view! {
                <p class="muted">{tr!("Nothing here yet. Your libraries are above.")}</p>
            }.into_any(),
            // Leaving soon right after "Continue watching", as in the apps.
            Some(r) => r.into_iter().enumerate().map(|(n, (t, items, wide, notes, link))| view! {
                <Rail title=t items=items wide=wide notes=notes see_all=link />
                {(n == 0).then(|| view! { <crate::keep::LeavingRail /> })}
            }).collect_view().into_any(),
        }}
    }
}

thread_local! {
    /// The library page left last: its address, titles, total and scroll position.
    #[allow(clippy::type_complexity)]
    static LIBRARY_MEMO: std::cell::RefCell<Option<(String, Vec<(String, Item)>, Option<u32>, f64)>> =
        const { std::cell::RefCell::new(None) };
}

#[component]
pub fn Library() -> impl IntoView {
    let params = use_params_map();
    let acc = move || params.read().get("acc").unwrap_or_default();
    let id = move || params.read().get("id").unwrap_or_default();
    let items = RwSignal::new(Vec::<(String, Item)>::new());
    let total = RwSignal::new(None::<u32>);
    let error = RwSignal::new(None::<String>);
    // The view is in the address (Back from a title comes back to it, a link keeps it); the
    // order last picked is remembered per browser for libraries opened without one.
    let query = use_query_map();
    let sort = Memo::new(move |_| {
        query
            .read()
            .get("sort")
            .or_else(|| state::load::<String>("aw.lib.sort"))
            .unwrap_or_else(|| "title".into())
    });
    let genre = Memo::new(move |_| query.read().get("genre").unwrap_or_default());
    let unwatched = Memo::new(move |_| query.read().get("unwatched").as_deref() == Some("1"));
    // Movies ▾ → Sagas (Jellyfin's TMDB collections), and a saga opened: its movies.
    let sagas_on = Memo::new(move |_| query.read().get("kind").as_deref() == Some("sagas"));
    let collection = Memo::new(move |_| query.read().get("collection").unwrap_or_default());
    let collection_name = Memo::new(move |_| query.read().get("name").unwrap_or_default());
    // The tabs of the apps: Recommended, Library, Collections, Categories. A view (a sort, a
    // saga, a genre…) is in Library or the tab it came from; otherwise the tab last used here.
    let tab_key = move || format!("aw.lib.tab.{}.{}", acc(), id());
    let tab = Memo::new(move |_| {
        let q = query.read();
        if let Some(t) = q.get("tab") {
            return t;
        }
        let filtered = ["sort", "unwatched", "kind", "collection", "genre"]
            .iter()
            .any(|k| q.get(k).is_some());
        if filtered {
            return "library".into();
        }
        state::load::<String>(&tab_key()).unwrap_or_else(|| "recommended".into())
    });
    // A genre or a collection opened: the tab it belongs to stays chosen above it.
    let filtered = Memo::new(move |_| !genre.get().is_empty() || !collection.get().is_empty());
    let navigate = leptos_router::hooks::use_navigate();
    let set_view = move |sort: String, genre: String, unwatched: bool| {
        // A genre or a collection stays open (its name and its tab too).
        let mut q = format!(
            "?tab={}&sort={}",
            tab.get_untracked(),
            net::percent_encode(&sort)
        );
        if !genre.is_empty() {
            q += &format!("&genre={}", net::percent_encode(&genre));
        }
        let col = collection.get_untracked();
        if !col.is_empty() {
            q += &format!("&collection={}", net::percent_encode(&col));
        }
        if !genre.is_empty() || !col.is_empty() {
            q += &format!(
                "&name={}",
                net::percent_encode(&collection_name.get_untracked())
            );
        }
        if unwatched {
            q += "&unwatched=1";
        }
        navigate(
            &q,
            leptos_router::NavigateOptions {
                replace: true,
                scroll: false,
                ..Default::default()
            },
        );
    };
    let (set1, set3) = (set_view.clone(), set_view);
    // Back from a title: what was loaded ("More" included) and where the page was.
    let view_key = move || {
        format!(
            "{}/{}|{}|{}|{}|{}",
            acc(),
            id(),
            sort.get(),
            genre.get(),
            unwatched.get(),
            collection.get()
        )
    };
    let key = untrack(view_key);
    let cur = StoredValue::new(key.clone());
    let restored = LIBRARY_MEMO
        .with(|m| m.borrow_mut().take())
        .filter(|(k, ..)| *k == key);
    let skip_first = StoredValue::new(restored.is_some());
    if let Some((_, list, t, y)) = restored {
        items.set(list);
        total.set(t);
        restore_window_y(y);
    }
    // Where the list was, kept as it scrolls: when this page goes, the next one may already
    // have scrolled the window to its top.
    let last_y = StoredValue::new(0.0f64);
    let scroll_watch = window_event_listener(leptos::ev::scroll, move |_| {
        if let Some(y) = web_sys::window().and_then(|w| w.scroll_y().ok()) {
            last_y.try_set_value(y);
        }
    });
    on_cleanup(move || {
        scroll_watch.remove();
        let y = last_y.try_get_value().unwrap_or(0.0);
        if let (Some(list), Some(t), Some(k)) = (
            items.try_get_untracked(),
            total.try_get_untracked(),
            cur.try_get_value(),
        ) {
            LIBRARY_MEMO.with(|m| *m.borrow_mut() = Some((k, list, t, y)));
        }
    });
    // Only the latest load counts (a quick change of sort or filter overtakes the last one).
    let seq = StoredValue::new(0u32);
    let genres = LocalResource::new(move || {
        let (acc, id) = (acc(), id());
        async move {
            let srv = state::ctx().server(&acc)?;
            srv.genres(&id).await.ok()
        }
    });
    let sagas = LocalResource::new(move || {
        let (acc, id) = (acc(), id());
        async move {
            let srv = state::ctx().server(&acc)?;
            let mut list: Vec<Item> = srv
                .collections(&id)
                .await
                .ok()?
                .into_iter()
                .filter(media_api::is_saga)
                // Named without "- Saga": under the Sagas menu it says nothing.
                .map(|mut i| {
                    i.title = media_api::saga_name(&i.title);
                    i
                })
                .collect();
            list.sort_by_key(|i| i.title.to_lowercase());
            Some(list)
        }
    });
    let saga_list = move || sagas.get().flatten().unwrap_or_default();
    // The Collections tab: the library's other collections (sagas are under Library).
    let others = LocalResource::new(move || {
        let (acc, id) = (acc(), id());
        async move {
            let srv = state::ctx().server(&acc)?;
            let mut list: Vec<Item> = srv
                .collections(&id)
                .await
                .ok()?
                .into_iter()
                .filter(|i| !media_api::is_saga(i))
                .collect();
            list.sort_by_key(|i| i.title.to_lowercase());
            Some(list)
        }
    });
    // Recommended: the home's rows for this library (its "Continue watching", its "Recently
    // added"), from the home's last copy, refreshed if there is none.
    let home = RwSignal::new(state::load::<Rails>(state::HOME));
    if home.get_untracked().is_none() {
        spawn_local(async move {
            if let Some((fresh, l)) = load_home(&state::ctx()).await {
                state::save(state::HOME, &fresh);
                state::save(state::LIBS, &l);
                home.try_set(Some(fresh));
            }
        });
    }
    // "More" waiting for its page: it says so, and can't be pressed twice.
    let more_busy = RwSignal::new(false);
    let load = move |start: u32| {
        let c = state::ctx();
        let (acc, id) = (acc(), id());
        let mut q = ItemQuery::library(id, start, 60);
        (q.sort_by, q.descending) = match sort.get_untracked().as_str() {
            "added" => (SortBy::DateAdded, true),
            "released" => (SortBy::ReleaseDate, true),
            "rating" => (SortBy::Rating, true),
            "random" => (SortBy::Random, false),
            _ => (SortBy::Title, false),
        };
        q.unplayed_only = unwatched.get_untracked();
        q.genre_id = Some(genre.get_untracked()).filter(|g| !g.is_empty());
        q.collection_id = Some(collection.get_untracked()).filter(|c| !c.is_empty());
        if q.collection_id.is_some() {
            // A saga keeps its own order.
            (q.sort_by, q.descending) = (SortBy::Title, false);
            q.genre_id = None;
        }
        seq.update_value(|s| *s += 1);
        let mine = seq.get_value();
        error.set(None);
        spawn_local(async move {
            let Some(srv) = c.server(&acc) else {
                total.try_set(Some(0));
                return error.set(Some(tr!("This account isn't signed in any more.")));
            };
            let res = srv.items(&q).await;
            if seq.try_get_value() != Some(mine) {
                return;
            }
            more_busy.set(false);
            match res {
                Ok(p) => {
                    total.set(Some(p.total));
                    if start == 0 {
                        items.set(Vec::new());
                    }
                    items.update(|v| v.extend(p.items.into_iter().map(|i| (acc.clone(), i))));
                }
                Err(e) => {
                    c.failed(&acc, &e);
                    // Not loading any more: what's shown stays, with the reason.
                    total.update(|t| {
                        t.get_or_insert(0);
                    });
                    error.set(Some(state::plain(&e)));
                }
            }
        });
    };
    // The A–Z bar: the pages up to the letter's first title, then the page goes to its card.
    let jump = move |letter: String| {
        let c = state::ctx();
        let acc = acc();
        if sagas_on.get_untracked() {
            let at = saga_list()
                .iter()
                .position(|s| letter_of(&s.title) >= letter)
                .unwrap_or(usize::MAX);
            spawn_local(scroll_to_card(at));
            return;
        }
        let Some(srv) = c.server(&acc) else { return };
        let mut q = ItemQuery::library(id(), 0, 60);
        q.unplayed_only = unwatched.get_untracked();
        q.genre_id = Some(genre.get_untracked()).filter(|g| !g.is_empty());
        let first = letter.chars().next().unwrap_or('#');
        let here = cur.get_value();
        spawn_local(async move {
            let Ok(Some(at)) = srv.letter_index(&q, first).await else {
                return;
            };
            let have = items.with_untracked(Vec::len) as u32;
            let starts: Vec<u32> = (have..=at).step_by(60).collect();
            if !starts.is_empty() {
                // Every missing page at once; added in order when all are in.
                let pages = std::rc::Rc::new(std::cell::RefCell::new(vec![None; starts.len()]));
                let left = std::rc::Rc::new(std::cell::Cell::new(starts.len()));
                for (n, start) in starts.into_iter().enumerate() {
                    let (srv, pages, left) = (srv.clone(), pages.clone(), left.clone());
                    let mut page = q.clone();
                    page.start = start;
                    spawn_local(async move {
                        pages.borrow_mut()[n] = srv.items(&page).await.ok();
                        left.set(left.get() - 1);
                    });
                }
                while left.get() > 0 {
                    state::sleep(30).await;
                }
                if cur.try_get_value().as_ref() != Some(&here) {
                    return;
                }
                // Pages "More" added meanwhile: only what is still missing.
                let mut ids: HashSet<String> =
                    items.with_untracked(|v| v.iter().map(|(_, i)| i.id.clone()).collect());
                let fresh: Vec<(String, Item)> = pages
                    .borrow_mut()
                    .drain(..)
                    .flatten()
                    .flat_map(|p| p.items)
                    .filter(|i| ids.insert(i.id.clone()))
                    .map(|i| (acc.clone(), i))
                    .collect();
                items.update(|v| v.extend(fresh));
            }
            if cur.try_get_value().as_ref() == Some(&here) {
                scroll_to_card(at as usize).await;
            }
        });
    };
    Effect::new(move |prev: Option<(String, String)>| {
        // Another library (the page stays, only its address changes): not the last library's
        // titles while it loads.
        let here = (acc(), id());
        if prev.as_ref().is_some_and(|p| *p != here) {
            items.set(Vec::new());
        }
        cur.set_value(view_key());
        if skip_first.get_value() {
            skip_first.set_value(false);
            return here;
        }
        total.set(None);
        load(0);
        here
    });
    // Its name (from the libraries the home found): on phones nothing else says which it is.
    let title = move || {
        let (acc, id) = (acc(), id());
        state::load::<Vec<(String, String, String, String)>>(state::LIBS)
            .unwrap_or_default()
            .into_iter()
            .find(|l| l.0 == acc && l.1 == id)
            .map(|l| l.2)
    };
    let lib = move || format!("/library/{}/{}", acc(), id());
    // A genre, a saga or a collection: which tab it belongs to, and where ✕ goes.
    let own = move || {
        if !genre.get().is_empty() {
            "categories".to_string()
        } else if !collection.get().is_empty() {
            if tab.get() == "collections" {
                "collections".into()
            } else {
                "library".into()
            }
        } else {
            tab.get()
        }
    };
    let in_grid = move || own() == "library" || filtered.get();
    view! {
        {move || title().map(|t| view! { <h1>{t}</h1> })}
        <nav class="tabs">
            {move || [("recommended", tr!("Recommended")), ("library", tr!("Library")),
                      ("collections", tr!("Collections")), ("categories", tr!("Categories"))]
                .into_iter().map(|(t, name)| {
                    let on = own() == t;
                    view! {
                        <A href=format!("{}?tab={t}", lib()) attr:class=if on { "tab on" } else { "tab" }
                            on:click=move |_| state::save(&tab_key(), &t.to_string())>{name}</A>
                    }
                }).collect_view()}
            {move || filtered.get().then(|| {
                let back = match own().as_str() {
                    "categories" => format!("{}?tab=categories", lib()),
                    "collections" => format!("{}?tab=collections", lib()),
                    _ => format!("{}?tab=library&kind=sagas", lib()),
                };
                view! {
                    <span class="muted">"›"</span>
                    <A href=back attr:class="chip selected">{format!("{}  ✕", collection_name.get())}</A>
                }
            })}
        </nav>
        {move || (own() == "recommended" && !filtered.get()).then(|| {
            let (acc, id) = (acc(), id());
            let rows = home.get().unwrap_or_default();
            let latest = rows.iter().find(|r| r.4.starts_with(&format!("/library/{acc}/{id}?"))).cloned();
            // The library's kind, from its newest titles: movies, or shows and their episodes.
            let movies = latest.as_ref().is_some_and(|r| r.1.iter().any(|(_, i)| i.kind == ItemKind::Movie));
            let shows = latest.as_ref().is_some_and(|r| r.1.iter().any(|(_, i)| matches!(i.kind, ItemKind::Series | ItemKind::Episode)));
            let watching: Vec<(String, Item)> = rows.first().map(|r| r.1.iter().filter(|(a, i)| {
                *a == acc && match (movies, shows) {
                    (true, false) => i.kind == ItemKind::Movie,
                    (false, true) => matches!(i.kind, ItemKind::Series | ItemKind::Episode),
                    _ => true,
                }
            }).cloned().collect()).unwrap_or_default();
            view! {
                {home.get().is_none().then(|| view! { <Loading /> })}
                <Rail title=tr!("Continue watching") items=watching see_all="/continue".to_string() />
                {latest.map(|(_, items, wide, notes, link)| view! {
                    <Rail title=tr!("Recently added") items=items wide=wide notes=notes see_all=link />
                })}
            }
        })}
        {move || (own() == "collections" && !filtered.get()).then(|| {
            let lib = lib();
            match others.get().flatten() {
                None => view! { <Loading /> }.into_any(),
                Some(list) if list.is_empty() => view! { <p class="muted">{tr!("No collections in this library.")}</p> }.into_any(),
                Some(list) => view! {
                    <div class="grid">
                        {list.into_iter().map(|s| {
                            let href = format!("{lib}?tab=collections&collection={}&name={}", net::percent_encode(&s.id), net::percent_encode(&s.title));
                            view! { <Card acc=acc() item=s href=Some(href) /> }
                        }).collect_view()}
                    </div>
                }.into_any(),
            }
        })}
        {move || (own() == "categories" && !filtered.get()).then(|| {
            let lib = lib();
            match genres.get().flatten() {
                None => view! { <Loading /> }.into_any(),
                Some(list) => view! {
                    <div class="genres">
                        {list.into_iter().map(|g| view! {
                            <A href=format!("{lib}?genre={}&name={}", net::percent_encode(&g.id), net::percent_encode(&g.name)) attr:class="genre">{g.name}</A>
                        }).collect_view()}
                    </div>
                }.into_any(),
            }
        })}
        // Library (or a genre, a saga, a collection): the menus, the grid and the A–Z bar.
        <div style:display=move || if in_grid() { "" } else { "none" }>
        <div class="chips">
            // Plex's row: what is listed, which ones, the order; then how many.
            {move || {
                let lib = lib();
                let has_sagas = !filtered.get() && !saga_list().is_empty();
                let navigate = leptos_router::hooks::use_navigate();
                view! {
                    {has_sagas.then(|| view! {
                        <select class="chip" aria-label=tr!("Movies or sagas") prop:value=move || if sagas_on.get() { "sagas" } else { "movies" } on:change=move |ev| {
                            let to = if event_target_value(&ev) == "sagas" { format!("{lib}?tab=library&kind=sagas") } else { format!("{lib}?tab=library") };
                            navigate(&to, leptos_router::NavigateOptions { replace: true, scroll: true, ..Default::default() });
                        }>
                            <option value="movies" selected=move || !sagas_on.get()>{tr!("Movies")}</option>
                            <option value="sagas" selected=move || sagas_on.get()>{tr!("Sagas")}</option>
                        </select>
                    })}
                }
            }}
            {move || (!sagas_on.get()).then(|| {
                let (set1, set3) = (set1.clone(), set3.clone());
                view! {
                    <select class="chip" aria-label=tr!("Show") prop:value=move || if unwatched.get() { "unwatched" } else { "all" } on:change=move |ev| {
                        set3(sort.get_untracked(), genre.get_untracked(), event_target_value(&ev) == "unwatched")
                    }>
                        <option value="all" selected=move || !unwatched.get()>{tr!("All")}</option>
                        <option value="unwatched" selected=move || unwatched.get()>{tr!("Unwatched")}</option>
                    </select>
                    {collection.get().is_empty().then(|| view! {
                        <select class="chip" aria-label=tr!("Sort by") prop:value=move || sort.get() on:change=move |ev| {
                            let v = event_target_value(&ev);
                            state::save("aw.lib.sort", &v);
                            set1(v, genre.get_untracked(), unwatched.get_untracked());
                        }>
                            // `selected` on the options: a select's value set before its options
                            // don't exist yet is lost (the first one shows).
                            {[("title", tr!("By title")), ("added", tr!("Recently added")), ("released", tr!("Release date"))].map(|(v, name)| view! {
                                <option value=v selected=move || sort.get() == v>{name}</option>
                            }).collect_view()}
                        </select>
                    })}
                }
            })}
            <span class="count muted">{move || {
                let n = if sagas_on.get() { saga_list().len() as u32 } else { total.get().unwrap_or(0) };
                match n {
                    0 => String::new(),
                    n if sagas_on.get() => i18n::trn!("{count} saga", "{count} sagas", n, count = n),
                    n => i18n::trn!("{count} title", "{count} titles", n, count = n),
                }
            }}</span>
        </div>
        // The A–Z bar: title order only.
        {move || {
            let on = in_grid() && (sagas_on.get() || (collection.get().is_empty() && sort.get() == "title" && total.get().is_some_and(|t| t > 40)));
            on.then(|| view! {
                <nav class="az" aria-label=tr!("Jump to a letter")>
                    {std::iter::once('#').chain('A'..='Z').map(|l| view! {
                        <button on:click=move |_| jump(l.to_string())>{l.to_string()}</button>
                    }).collect_view()}
                </nav>
            })
        }}
        {move || sagas_on.get().then(|| {
            let lib = format!("/library/{}/{}", acc(), id());
            view! {
                <div class="grid">
                    {saga_list().into_iter().map(|s| {
                        let href = format!("{lib}?collection={}&name={}", net::percent_encode(&s.id), net::percent_encode(&s.title));
                        view! { <Card acc=acc() item=s href=Some(href) /> }
                    }).collect_view()}
                </div>
            }
        })}
        {move || (!sagas_on.get() && total.get().is_none()).then(|| view! { <Loading /> })}
        {move || (!sagas_on.get() && total.get() == Some(0) && error.with(Option::is_none)).then(|| view! { <p class="muted">{tr!("Nothing matches.")}</p> })}
        {move || (!sagas_on.get()).then(|| view! { <Grid items=items.get() /> })}
        {move || {
            let n = items.with(|v| v.len() as u32);
            total.get().filter(|&t| t > n && !sagas_on.get()).map(|_| view! {
                <button class="more" disabled=move || more_busy.get() on:click=move |_| { more_busy.set(true); load(n) }>
                    {move || if more_busy.get() { tr!("Loading…") } else { tr!("More") }}
                </button>
            })
        }}
        {move || error.get().map(|e| view! { <ErrorText text=e /> })}
        </div>
    }
}

#[component]
pub fn Detail() -> impl IntoView {
    let params = use_params_map();
    // Marking episodes watched or unwatched reloads the seasons and episodes shown.
    provide_context(crate::extra::Refresh(RwSignal::new(0)));
    let acc = Memo::new(move |_| params.read().get("acc").unwrap_or_default());
    let id = Memo::new(move |_| params.read().get("id").unwrap_or_default());
    let item = LocalResource::new(move || {
        let (acc, id) = (acc.get(), id.get());
        async move {
            let c = state::ctx();
            let srv = c
                .server(&acc)
                .ok_or_else(|| tr!("This account isn't signed in any more."))?;
            match srv.item(&id).await {
                Ok(i) => Ok((srv, i)),
                Err(e) => {
                    c.failed(&acc, &e);
                    Err(state::plain(&e))
                }
            }
        }
    });
    // A season is shown on its show's page, that season picked (the show, its other seasons
    // and their episodes in one place, as in the apps).
    let navigate = leptos_router::hooks::use_navigate();
    Effect::new(move |_| {
        if let Some(Ok((_, i))) = item.get()
            && i.kind == ItemKind::Season
            && let Some(show) = &i.series_id
        {
            navigate(
                &format!("/item/{}/{show}?season={}", acc.get_untracked(), i.id),
                leptos_router::NavigateOptions {
                    replace: true,
                    ..Default::default()
                },
            );
        }
    });
    view! {
        {move || match item.get() {
            None => view! { <Loading /> }.into_any(),
            Some(Err(e)) => view! { <ErrorText text=e.to_string() /> }.into_any(),
            Some(Ok((_, i))) if i.kind == ItemKind::Season && i.series_id.is_some() => view! { <Loading /> }.into_any(),
            Some(Ok((srv, i))) => {
                let acc = acc.get();
                let backdrop = state::image(&srv, &i, &[ImageKind::Backdrop, ImageKind::Thumb], 960);
                let poster = state::image(&srv, &i, &[ImageKind::Primary, ImageKind::SeriesPrimary], 240);
                let meta = [
                    i.year.map(|y| y.to_string()),
                    i.runtime_ms.map(|r| tr!("{minutes} min", minutes = r / 60_000)),
                    i.official_rating.clone(),
                    (!i.genres.is_empty()).then(|| i.genres.join(", ")),
                ].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                // The server's star, until Seerr's scores (with their sources) replace it.
                let sourced = RwSignal::new(false);
                let star = i.community_rating.map(|r| format!("★ {}", state::decimal(f64::from(r), 1)));
                let has_meta = !meta.is_empty();
                let star = move || (!sourced.get()).then(|| star.clone().map(|s| if has_meta { format!(" · {s}") } else { s }));
                let tmdb_id = i.provider_ids.tmdb.as_deref().and_then(|t| t.parse::<i64>().ok());
                let playable = matches!(i.kind, ItemKind::Movie | ItemKind::Episode);
                let pos = i.user.position_ms;
                let base = format!("/play/{acc}/{}", i.id);
                // Where an episode or a season belongs: the show, then the season, as links.
                let show_href = i.series_id.as_ref().map(|sid| format!("/item/{acc}/{sid}"));
                let heading = match i.kind {
                    ItemKind::Episode | ItemKind::Season => {
                        let show = i.series_title.clone().unwrap_or_default();
                        let season = (i.kind == ItemKind::Episode).then(|| {
                            let label = tr!("Season {number}", number = i.season_number.unwrap_or(0));
                            match (&show_href, &i.season_id) {
                                (Some(h), Some(sid)) => view! { " › "<A href=format!("{h}?season={sid}")>{label}</A> }.into_any(),
                                _ => view! { " › "{label} }.into_any(),
                            }
                        });
                        let episode = i.episode_number.filter(|_| i.kind == ItemKind::Episode)
                            .map(|n| format!(" › {}", tr!("Episode {number}", number = n)));
                        Some(view! {
                            <nav class="crumbs" aria-label=tr!("Show")>
                                {match show_href.clone() {
                                    Some(h) => view! { <A href=h>{show}</A> }.into_any(),
                                    None => view! { <span>{show}</span> }.into_any(),
                                }}
                                {season}{episode}
                            </nav>
                        })
                    }
                    _ => None,
                };
                view! {
                    <div class="hero" style=backdrop.map(|b| format!("background-image:{}", state::css_url(&b))).unwrap_or_default()>
                        <div class="hero-inner">
                            {poster.map(|p| view! { <img class="hero-poster" src=p alt="" /> })}
                            <div>
                                {heading}
                                <h1>{i.title.clone()}</h1>
                                <p class="muted">{meta}{star}</p>
                                <crate::request::LibraryScores kind=i.kind tmdb=tmdb_id found=sourced />
                                {playable.then(|| view! {
                                    <div class="actions">
                                        {if pos > 0 {
                                            view! {
                                                <A href=format!("{base}?t={pos}") attr:class="button primary">{tr!("Resume from {time}", time = fmt_time(pos))}</A>
                                                <A href=format!("{base}?t=0") attr:class="button">{tr!("From start")}</A>
                                            }.into_any()
                                        } else {
                                            view! { <A href=format!("{base}?t=0") attr:class="button primary">{tr!("Play")}</A> }.into_any()
                                        }}
                                        {state::ctx().keep.get_untracked().is_some().then(|| view! {
                                            <crate::together::TogetherButton srv=srv.clone() item=i.clone() />
                                        })}
                                    </div>
                                })}
                                {(i.kind == ItemKind::Series).then(|| view! { <ShowPlay acc=acc.clone() series=i.id.clone() /> })}
                                {(i.kind != ItemKind::Season).then(|| view! {
                                    <crate::extra::ItemActions acc=acc.clone() item=i.clone() />
                                })}
                                {(i.kind == ItemKind::Season).then(|| view! {
                                    <crate::extra::MarkAll acc=acc.clone() id=i.id.clone() noun="season"
                                        what=tr!("{season} of {show}", season = i.title, show = i.series_title.clone().unwrap_or_default()) watched=i.user.played />
                                })}
                                <p class="overview">{i.overview.clone().unwrap_or_default()}</p>
                                {matches!(i.kind, ItemKind::Movie | ItemKind::Series).then(|| view! {
                                    <TrailerLink acc=acc.clone() id=i.id.clone() />
                                })}
                                {(i.kind == ItemKind::Movie).then(|| view! {
                                    <SagaLink tmdb=i.provider_ids.tmdb.as_deref().and_then(|t| t.parse().ok()) />
                                })}
                                <crate::keep::KeepPanel item=i.clone() />
                            </div>
                        </div>
                    </div>
                    {(i.kind == ItemKind::Series).then(|| view! { <Seasons acc=acc.clone() series=i.id.clone() show=i.title.clone()
                        tmdb=i.provider_ids.tmdb.as_deref().and_then(|t| t.parse().ok()) /> })}
                    {(i.kind == ItemKind::Season).then(|| view! {
                        <Episodes acc=acc.clone() series=i.series_id.clone().unwrap_or_default() season=i.id.clone() />
                    })}
                    // The rest of the season under an episode, this one marked.
                    {(i.kind == ItemKind::Episode).then(|| i.series_id.clone().zip(i.season_id.clone())).flatten().map(|(series, season)| view! {
                        <h2>{tr!("Season {number}", number = i.season_number.unwrap_or(0))}</h2>
                        <Episodes acc=acc.clone() series=series season=season current=i.id.clone() />
                    })}
                    {matches!(i.kind, ItemKind::Movie | ItemKind::Series).then(|| view! {
                        <crate::extra::Cast acc=acc.clone() id=i.id.clone() />
                    })}
                }.into_any()
            }
        }}
    }
}

/// The title's trailer: the server's own in the player, else a web one (YouTube) in a new tab.
#[component]
fn TrailerLink(acc: String, id: String) -> impl IntoView {
    let found = RwSignal::new(None::<media_api::Trailer>);
    let a = acc.clone();
    spawn_local(async move {
        let Some(srv) = state::ctx().server(&a) else {
            return;
        };
        if let Ok(t) = srv.trailers(&id).await {
            found.try_set(t.into_iter().next());
        }
    });
    move || {
        found.get().and_then(|t| match (t.item_id, t.url) {
            (Some(tid), _) => Some(view! {
                <div class="actions"><A href=format!("/play/{acc}/{tid}?t=0") attr:class="button">{tr!("Trailer")}</A></div>
            }.into_any()),
            (None, Some(u)) => Some(view! {
                <div class="actions"><a class="button" href=u target="_blank" rel="noopener">{tr!("Trailer")}</a></div>
            }.into_any()),
            _ => None,
        })
    }
}

/// A show's Play: the episode in progress, else the first one not watched, else the first.
/// The home's Continue watching at once, then the server's: what it has in progress for the
/// show, else that episode as it is now (still not watched), else the walk through the seasons.
#[component]
fn ShowPlay(acc: String, series: String) -> impl IntoView {
    let cached = state::load::<Rails>(state::HOME)
        .and_then(|r| {
            r.into_iter()
                .find(|(_, _, _, _, l)| l == "/continue")?
                .1
                .into_iter()
                .find(|(x, i)| *x == acc && i.series_id.as_deref() == Some(series.as_str()))
        })
        .map(|(_, e)| e);
    let a = acc.clone();
    let c2 = cached.clone();
    let fresh = LocalResource::new(move || {
        let (acc, series, cached) = (a.clone(), series.clone(), c2.clone());
        async move {
            let srv = state::ctx().server(&acc)?;
            // Most recent first: the one last watched of this show.
            if let Ok(list) = srv.resume(50).await
                && let Some(e) = list
                    .into_iter()
                    .find(|i| i.series_id.as_deref() == Some(series.as_str()))
            {
                return Some(e);
            }
            if let Some(c) = cached
                && let Ok(e) = srv.item(&c.id).await
                && !e.user.played
            {
                return Some(e);
            }
            let seasons = srv.seasons(&series).await.ok()?;
            // Specials (season 0) last.
            let mut order: Vec<_> = seasons.iter().collect();
            order.sort_by_key(|s| (s.season_number == Some(0), s.season_number));
            let mut first = None;
            for s in order
                .into_iter()
                .filter(|s| !s.user.played)
                .chain(seasons.first())
            {
                let eps = srv.episodes(&series, &s.id).await.ok()?;
                if first.is_none() {
                    first = eps.first().cloned();
                }
                if let Some(e) = eps.into_iter().find(|e| !e.user.played) {
                    return Some(e);
                }
            }
            first
        }
    });
    move || {
        // The server's, unless it is older news of the same episode (the player's stop,
        // noted here at once, may not have reached the server yet).
        let e = match (fresh.get().flatten(), cached.clone()) {
            (Some(f), Some(c))
                if f.id == c.id
                    && c.user.last_played_at.unwrap_or(0) > f.user.last_played_at.unwrap_or(0) =>
            {
                c
            }
            (f, c) => f.or(c)?,
        };
        let (s, n) = (e.season_number.unwrap_or(0), e.episode_number.unwrap_or(0));
        let pos = e.user.position_ms;
        // As a movie's: where it stopped, from the start, together (the apps' words).
        let episode = tr!("S{season} · E{episode}", season = s, episode = n);
        let label = if pos > 0 {
            tr!(
                "Resume {episode} from {time}",
                episode = episode,
                time = fmt_time(pos)
            )
        } else {
            tr!("Play {episode}", episode = episode)
        };
        let srv = state::ctx()
            .server(&acc)
            .filter(|_| state::ctx().keep.get_untracked().is_some());
        Some(view! {
            <div class="actions">
                <A href=format!("/play/{acc}/{}?t={pos}", e.id) attr:class="button primary">{label}</A>
                {(pos > 0).then(|| view! {
                    <A href=format!("/play/{acc}/{}?t=0", e.id) attr:class="button">{tr!("From start")}</A>
                })}
                {srv.map(|srv| view! { <crate::together::TogetherButton srv=srv item=e.clone() /> })}
            </div>
        })
    }
}

/// A movie's saga (TMDB collection, through Seerr): a link to its page under the overview.
/// Nothing without Seerr or on an error.
#[component]
fn SagaLink(tmdb: Option<i64>) -> impl IntoView {
    let saga = LocalResource::new(move || async move {
        let s = state::ctx().seerr()?;
        s.title(SeerrMediaType::Movie, tmdb?).await.ok()?.collection
    });
    move || {
        saga.get().flatten().map(|c| {
            view! {
                <div class="actions title-links">
                    <A href=crate::request::saga_href(c.id) attr:class="button">{crate::request::saga_label(&c.name)}</A>
                </div>
            }
        })
    }
}

#[component]
fn Seasons(acc: String, series: String, show: String, tmdb: Option<i64>) -> impl IntoView {
    let (a, s) = (acc.clone(), series.clone());
    let refresh = use_context::<crate::extra::Refresh>();
    let seasons = LocalResource::new(move || {
        if let Some(r) = refresh {
            r.0.track();
        }
        let (acc, series) = (a.clone(), s.clone());
        async move {
            let srv = state::ctx().server(&acc)?;
            srv.seasons(&series).await.ok()
        }
    });
    let picked = RwSignal::new(None::<String>);
    // Opened from a "recently added" card: on the season concerned (`?season=`).
    let asked = use_query_map().with_untracked(|q| q.get("season"));
    // The season numbers shown, for "More seasons" (Seerr may follow another media server).
    let have = Signal::derive(move || {
        seasons
            .get()
            .flatten()
            .map(|l| l.iter().filter_map(|s| s.season_number).collect())
            .unwrap_or_default()
    });
    let more_show = show.clone();
    view! {
        {move || matches!(seasons.get(), Some(None)).then(|| view! {
            <ErrorText text=tr!("Couldn't load the seasons.") />
        })}
        <div class="season-row">
        {move || seasons.get().flatten().map(|list| {
            // The first season not fully watched, else the first.
            if picked.get_untracked().is_none() {
                let first = list.iter().find(|s| Some(&s.id) == asked.as_ref())
                    .or_else(|| list.iter().find(|s| !s.user.played)).or(list.first()).map(|s| s.id.clone());
                picked.set(first);
            }
            view! {
                <div class="chips">
                    {list.into_iter().map(|s| {
                        let id = s.id.clone();
                        let id2 = s.id.clone();
                        view! { <button class="chip" class:selected=move || picked.get().as_deref() == Some(id.as_str())
                            on:click=move |_| picked.set(Some(id2.clone()))>{s.title.clone()}</button> }
                    }).collect_view()}
                </div>
            }
        })}
        {tmdb.map(|t| view! { <crate::request::MoreSeasons tmdb=t show=more_show.clone() have=have /> })}
        </div>
        {
            let acc = acc.clone();
            move || {
                let id = picked.get()?;
                let s = seasons.get().flatten()?.into_iter().find(|s| s.id == id)?;
                Some(view! {
                    <crate::extra::MarkAll acc=acc.clone() id=s.id.clone() noun="season"
                        what=tr!("{season} of {show}", season = s.title, show = show) watched=s.user.played />
                })
            }
        }
        {move || picked.get().map(|season| view! { <Episodes acc=acc.clone() series=series.clone() season=season /> })}
    }
}

#[component]
fn Episodes(
    acc: String,
    series: String,
    season: String,
    /// The episode whose page this is (marked, and scrolled to).
    #[prop(optional)]
    current: String,
) -> impl IntoView {
    let a = acc.clone();
    let refresh = use_context::<crate::extra::Refresh>();
    let eps = LocalResource::new(move || {
        if let Some(r) = refresh {
            r.0.track();
        }
        let (acc, series, season) = (a.clone(), series.clone(), season.clone());
        async move {
            let srv = state::ctx().server(&acc)?;
            srv.episodes(&series, &season).await.ok()
        }
    });
    view! {
        {move || match eps.get() {
            None => view! { <Loading /> }.into_any(),
            Some(None) => view! { <ErrorText text=tr!("Couldn't load the episodes.") /> }.into_any(),
            Some(Some(list)) => view! {
                <div class="episodes">
                    {list.into_iter().map(|e| {
                        let here = e.id == current;
                        view! { <div class="episode" class:current=here><Card acc=acc.clone() item=e wide=true /></div> }
                    }).collect_view()}
                </div>
            }.into_any(),
        }}
    }
}

#[component]
pub fn Search() -> impl IntoView {
    let query = use_query_map();
    // The address holds the text (the top bar's field writes it too).
    let text = Memo::new(move |_| query.read().get("q").unwrap_or_default());
    let found = RwSignal::new(None::<Vec<(String, Item)>>);
    let others = RwSignal::new(Vec::<SeerrResult>::new());
    let searching = RwSignal::new(false);
    let unreachable = RwSignal::new(0usize);
    // Seerr still looking: no "No results" yet (requestable titles may come).
    let asking_seerr = RwSignal::new(false);
    let seq = StoredValue::new(0u32);
    let navigate = leptos_router::hooks::use_navigate();
    let input = NodeRef::<leptos::html::Input>::new();
    // `autofocus` only works when the page loads, not on a link inside the app. (Hidden on
    // wide screens, where the top bar's field is the one in use.)
    Effect::new(move |_| {
        if let Some(i) = input.get()
            && i.offset_parent().is_some()
        {
            let _ = i.focus();
        }
    });
    Effect::new(move |_| {
        let q = text.get();
        seq.update_value(|s| *s += 1);
        let mine = seq.get_value();
        if q.trim().len() < 2 {
            found.set(None);
            others.set(Vec::new());
            searching.set(false);
            unreachable.set(0);
            asking_seerr.set(false);
            return;
        }
        spawn_local(async move {
            state::sleep(300).await;
            // Typed on (or left the page) meanwhile.
            if seq.try_get_value() != Some(mine) {
                return;
            }
            let c = state::ctx();
            searching.set(true);
            // The last search's requestable titles aren't this one's.
            others.set(Vec::new());
            let found_on = state::join_all(c.servers().into_iter().map(|(acc, srv)| {
                let q = q.clone();
                async move {
                    srv.search(&q, 40)
                        .await
                        .map(|l| l.into_iter().map(|i| (acc.clone(), i)).collect::<Vec<_>>())
                }
            }))
            .await;
            let failed = found_on.iter().filter(|r| r.is_err()).count();
            let all = dedupe(
                found_on
                    .into_iter()
                    .filter_map(Result::ok)
                    .flatten()
                    .collect(),
            );
            let have: Vec<seerr::OnServer> = all
                .iter()
                .filter(|(_, i)| matches!(i.kind, ItemKind::Movie | ItemKind::Series))
                .map(|(_, i)| seerr::OnServer {
                    tmdb_id: i.provider_ids.tmdb.clone(),
                    title: i.title.clone(),
                    show: i.kind == ItemKind::Series,
                })
                .collect();
            if seq.try_get_value() != Some(mine) {
                return;
            }
            found.set(Some(all));
            searching.set(false);
            // "Nothing found" would be wrong when a server didn't answer.
            unreachable.set(failed);
            if let Some(s) = c.seerr() {
                asking_seerr.set(true);
                let list = s.search(&q, 1).await.unwrap_or_default();
                if seq.try_get_value() == Some(mine) {
                    asking_seerr.set(false);
                    // The same rule in every app.
                    others.set(seerr::not_on_servers(list, &have, 30));
                }
            }
        });
    });
    let write = move |q: String| {
        navigate(
            &format!("/search?q={}", net::percent_encode(&q)),
            leptos_router::NavigateOptions {
                replace: true,
                scroll: false,
                ..Default::default()
            },
        )
    };
    view! {
        <input class="search page-search" type="search" placeholder=tr!("Movies, shows, episodes…") aria-label=tr!("Search") node_ref=input
            prop:value=move || text.get() on:input=move |ev| write(event_target_value(&ev)) />
        {move || (text.with(|t| t.trim().len() < 2)).then(|| view! {
            <p class="muted">{tr!("Search your servers, and what you could request.")}</p>
        })}
        {move || searching.get().then(|| view! { <p class="muted">{tr!("Searching…")}</p> })}
        {move || (unreachable.get() > 0 && !searching.get()).then(|| view! {
            <ErrorText text=tr!("Some of your servers didn't answer: their titles are missing here.") />
        })}
        {move || found.get().filter(|_| !searching.get()).map(|f| if f.is_empty() && others.with(|o| o.is_empty()) {
            if asking_seerr.get() {
                return view! { <p class="muted">{tr!("Searching…")}</p> }.into_any();
            }
            view! { <p class="muted">{tr!("No results for “{query}”.", query = text.get_untracked().trim())}</p> }.into_any()
        } else {
            view! { {(!f.is_empty()).then(|| view! { <h2>{tr!("On your servers")}</h2> })}<Grid items=f /> }.into_any()
        })}
        {move || (!others.with(|o| o.is_empty())).then(|| view! {
            <h2>{tr!("Not on your servers")}</h2>
            <div class="grid">
                {others.get().into_iter().map(|r| view! { <Requestable r=r /> }).collect_view()}
            </div>
        })}
    }
}

/// A title Seerr knows but the servers don't: opens its page (to request it there).
#[component]
pub fn Requestable(r: SeerrResult) -> impl IntoView {
    let label = crate::request::availability_label(r.availability, r.download_progress);
    let show = r.media_type == SeerrMediaType::Tv;
    view! {
            <A href=crate::request::title_href(r.media_type, r.tmdb_id) attr:class="card">
                <div class="art">
                    {r.poster_url.clone().map(|p| view! { <img src=p loading="lazy" alt="" /> })}
                    {label.map(|l| view! { <span class="state on-art">{l}</span> })}
                </div>
                <div class="title">{r.title.clone()}</div>
                <div class="sub">{[r.year.clone(), show.then(|| tr!("show"))].into_iter().flatten().collect::<Vec<_>>().join(" · ")}
    </div>
            </A>
        }
}

/// Everything in Continue watching (its row's "See all"): the home's last copy at once, then
/// the servers' (which also refreshes the home's copy).
#[component]
pub fn ContinueWatching() -> impl IntoView {
    fn watching(r: &Rails) -> Vec<(String, Item)> {
        r.iter()
            .find(|(_, _, _, _, l)| l == "/continue")
            .map(|(_, items, _, _, _)| items.clone())
            .unwrap_or_default()
    }
    let items = RwSignal::new(state::load::<Rails>(state::HOME).map(|r| watching(&r)));
    spawn_local(async move {
        let c = state::ctx();
        if let Some((fresh, libs)) = load_home(&c).await {
            state::save(state::HOME, &fresh);
            state::save(state::LIBS, &libs);
            items.try_set(Some(watching(&fresh)));
        } else {
            items.try_update(|i| {
                i.get_or_insert_with(Vec::new);
            });
        }
    });
    view! {
        <h1>{tr!("Continue watching")}</h1>
        {move || match items.get() {
            None => view! { <Loading /> }.into_any(),
            Some(l) if l.is_empty() => view! { <p class="muted">{tr!("Nothing in progress.")}</p> }.into_any(),
            Some(l) => view! { <Grid items=l /> }.into_any(),
        }}
    }
}

/// The A–Z bar's letter of a title: "#" for digits and signs, "É" as "E".
fn letter_of(title: &str) -> String {
    let c = title
        .chars()
        .find(|c| c.is_alphanumeric())
        .and_then(|c| c.to_uppercase().next())
        .unwrap_or('#');
    let c = match c {
        'À'..='Å' => 'A',
        'Ç' => 'C',
        'È'..='Ë' => 'E',
        'Ì'..='Ï' => 'I',
        'Ñ' => 'N',
        'Ò'..='Ö' => 'O',
        'Ù'..='Ü' => 'U',
        'Ý' => 'Y',
        c => c,
    };
    if c.is_ascii_uppercase() {
        c.to_string()
    } else {
        "#".into()
    }
}

/// Scrolls the page to the grid's `index`-th card (the last one when past the end), once the
/// pages just loaded are on the page (they render a moment after).
async fn scroll_to_card(index: usize) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let mut cards = None;
    for wait in [0, 30, 60, 120, 250, 500] {
        state::sleep(wait).await;
        let Ok(c) = doc.query_selector_all(".grid .card") else {
            return;
        };
        let ready = c.length() as usize > index;
        cards = Some(c);
        if ready {
            break;
        }
    }
    let Some(cards) = cards.filter(|c| c.length() > 0) else {
        return;
    };
    let at = (index as u32).min(cards.length() - 1);
    if let Some(el) = cards
        .item(at)
        .and_then(|n| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(n).ok())
    {
        let o = web_sys::ScrollIntoViewOptions::new();
        o.set_block(web_sys::ScrollLogicalPosition::Center);
        el.scroll_into_view_with_scroll_into_view_options(&o);
    }
}
