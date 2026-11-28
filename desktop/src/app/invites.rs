// SPDX-License-Identifier: AGPL-3.0-or-later
//! Settings → Admin: inviting someone (by email or with a link, with a Jellyfin login if
//! wanted), the invitations made, the web app's Server settings; and, on the "Create an
//! AlwyWatch account" step, what an invitation code gives.

use super::*;
use crate::{InviteChip, InviteRow};

/// A Jellyfin server an invitation can make a login on.
struct Target {
    id: String,
    name: String,
    /// (id, name) of its libraries, the age limits its ratings use, the access given last.
    libraries: Vec<(String, String)>,
    ratings: Vec<i32>,
    last_access: Option<alwywatch_core::JellyfinAccess>,
}

/// An invitation in the list.
struct Made {
    id: i64,
    created_by: String,
    expires: i64,
    uses_left: i64,
    email: Option<String>,
    jellyfin: Option<String>,
    used_by: Vec<String>,
}

#[derive(Default)]
pub(super) struct InviteState {
    mail: bool,
    targets: Vec<Target>,
    target: usize,
    /// What the new Jellyfin login may watch: every library or `libs`, an age limit (None:
    /// none), downloads. Set from the last invitation's when the server is chosen.
    all_libs: bool,
    libs: Vec<String>,
    rating: Option<i32>,
    downloads: bool,
    made: Vec<Made>,
    busy: bool,
    /// Bumped on every keystroke in the sign-up invitation field (debounce).
    check_gen: u64,
}

impl InviteState {
    /// The access given last time on the chosen server, else Jellyfin's defaults.
    fn start_access(&mut self) {
        let Some(t) = self.targets.get(self.target) else {
            return;
        };
        let a = t.last_access.as_ref();
        let known: Vec<String> = a
            .and_then(|a| a.libraries.clone())
            .unwrap_or_default()
            .into_iter()
            .filter(|l| t.libraries.iter().any(|(id, _)| id == l))
            .collect();
        self.all_libs = known.is_empty();
        self.libs = if known.is_empty() {
            t.libraries.iter().map(|(id, _)| id.clone()).collect()
        } else {
            known
        };
        self.rating = a
            .and_then(|a| a.max_rating)
            .filter(|r| t.ratings.contains(r));
        self.downloads = a.is_none_or(|a| a.downloads);
    }
}

/// The code in what was typed or pasted: the code itself or the invitation link
/// (`https://watch.example.org/join/ABCD`).
pub(super) fn invite_code(typed: &str) -> String {
    let t = typed.trim();
    match t.rfind("/join/") {
        Some(i) => t[i + 6..]
            .split(['?', '#', '/'])
            .next()
            .unwrap_or_default()
            .to_owned(),
        None => t.to_owned(),
    }
}

/// An age limit as the menu says it.
fn rating_label(r: Option<i32>) -> String {
    match r {
        None => tr!("No age limit"),
        Some(0) => tr!("All ages only"),
        Some(n) => tr!("Up to {n} years", n = n),
    }
}

/// "Ends in 6 days · with a login on HomeJelly · by alex · used by sam".
fn detail(m: &Made, now: i64) -> String {
    let active = m.uses_left > 0 && m.expires > now;
    let mut parts = vec![];
    if active {
        parts.push(tr!("Ends in {time}", time = elapsed(m.expires - now)));
    } else if m.used_by.is_empty() {
        parts.push(tr!("Ended"));
    }
    if let Some(j) = &m.jellyfin {
        parts.push(tr!("with a login on {server}", server = j));
    }
    parts.push(tr!("by {name}", name = m.created_by));
    if !m.used_by.is_empty() {
        parts.push(tr!("used by {names}", names = m.used_by.join(", ")));
    }
    parts.join(" · ")
}

impl App {
    /// The AlwyWatch server's web app (this profile's connection, else its account's).
    fn alwywatch_base(&self) -> Option<String> {
        self.core
            .keep_connection()
            .map(|k| k.base_url)
            .or_else(|| self.core.account().map(|a| a.base_url))
            .map(|u| u.trim_end_matches('/').to_owned())
    }

    /// Settings → Admin → Server settings: set up in the web app.
    pub(super) fn open_server_settings(&self) {
        if let Some(base) = self.alwywatch_base() {
            platform::open_url(&format!("{base}/settings/admin/server"));
        }
    }

    /// Settings → Admin → Invitations: what an invitation can do here, and the list.
    pub(super) fn invites_load(self: &Rc<Self>) {
        let (core, this) = (self.core.clone(), Rc::downgrade(self));
        slint::spawn_local(async move {
            let r = core.account_invitations().await;
            let Some(t) = this.upgrade() else { return };
            match r {
                Ok(v) => {
                    {
                        let mut st = t.state.borrow_mut();
                        let s = &mut st.invites;
                        // The chosen server stays chosen while it is still there.
                        let chosen = s.targets.get(s.target).map(|x| x.id.clone());
                        s.mail = v.mail;
                        s.targets = v
                            .jellyfin
                            .into_iter()
                            .map(|j| Target {
                                id: j.server_id,
                                name: j.name,
                                libraries: j
                                    .libraries
                                    .into_iter()
                                    .map(|l| (l.id, l.name))
                                    .collect(),
                                ratings: j.ratings,
                                last_access: j.last_access,
                            })
                            .collect();
                        let kept = chosen
                            .as_ref()
                            .and_then(|c| s.targets.iter().position(|x| &x.id == c));
                        s.target = kept.unwrap_or(0);
                        // A server chosen anew: its last access (what was set stays).
                        if kept.is_none() {
                            s.start_access();
                        }
                        s.made = v
                            .invites
                            .into_iter()
                            .map(|i| Made {
                                id: i.id,
                                created_by: i.created_by,
                                expires: i.expires,
                                uses_left: i.uses_left,
                                email: i.email,
                                jellyfin: i.jellyfin,
                                used_by: i.used_by,
                            })
                            .collect();
                    }
                    t.ui().set_invites_message(SharedString::new());
                    t.render_invites();
                }
                Err(e) => t.ui().set_invites_message(sstr(e.to_string())),
            }
            t.ui().set_invites_loaded(true);
        })
        .ok();
    }

    pub(super) fn render_invites(&self) {
        let ui = self.ui();
        let st = self.state.borrow();
        let s = &st.invites;
        ui.set_invite_mail(s.mail);
        let target = s.targets.get(s.target);
        ui.set_invite_server(sstr(target.map(|t| t.name.as_str()).unwrap_or_default()));
        ui.set_invite_server_many(s.targets.len() > 1);
        let t = target;
        ui.set_invite_all_libs(s.all_libs);
        ui.set_invite_libs(ModelRc::new(VecModel::from(
            t.map(|t| t.libraries.as_slice())
                .unwrap_or_default()
                .iter()
                .map(|(id, name)| crate::PlayerTrack {
                    id: sstr(id),
                    label: sstr(name),
                    selected: s.libs.contains(id),
                })
                .collect::<Vec<_>>(),
        )));
        ui.set_invite_no_lib(!s.all_libs && s.libs.is_empty());
        ui.set_invite_rating(sstr(rating_label(s.rating)));
        ui.set_invite_has_ratings(t.is_some_and(|t| !t.ratings.is_empty()));
        ui.set_invite_downloads(s.downloads);
        let now = now_secs();
        // As the web app: accepted once used, pending while it still works, else ended.
        let state = |m: &Made| {
            if !m.used_by.is_empty() {
                "accepted"
            } else if m.uses_left > 0 && m.expires > now {
                "pending"
            } else {
                "ended"
            }
        };
        let rows: Vec<InviteRow> = s
            .made
            .iter()
            .map(|m| InviteRow {
                id: sstr(m.id.to_string()),
                title: sstr(m.email.clone().unwrap_or_else(|| tr!("Link"))),
                detail: sstr(detail(m, now)),
                active: m.uses_left > 0 && m.expires > now,
                state: sstr(state(m)),
            })
            .collect();
        let chips: Vec<InviteChip> = [
            ("all", tr!("All")),
            ("pending", tr!("Pending")),
            ("accepted", tr!("Accepted")),
            ("ended", tr!("Ended")),
        ]
        .into_iter()
        .map(|(id, label)| {
            let n = rows.iter().filter(|r| id == "all" || r.state == id).count();
            InviteChip {
                id: sstr(id),
                label: sstr(format!("{label} · {n}")),
                count: n as i32,
            }
        })
        .collect();
        ui.set_invite_chips(ModelRc::new(VecModel::from(chips)));
        let filter = ui.get_invite_filter();
        let shown: Vec<InviteRow> = rows
            .iter()
            .filter(|r| filter == "all" || r.state == filter)
            .cloned()
            .collect();
        ui.set_invites_shown(ModelRc::new(VecModel::from(shown)));
        ui.set_invites(ModelRc::new(VecModel::from(rows)));
    }

    /// The invitation's choices for the choice menu: (id, label, chosen).
    pub(super) fn invite_choices(&self, key: &str) -> Vec<(String, String, bool)> {
        let st = self.state.borrow();
        let s = &st.invites;
        match key {
            "invite.server" => s
                .targets
                .iter()
                .enumerate()
                .map(|(i, t)| (i.to_string(), t.name.clone(), i == s.target))
                .collect(),
            "invite.rating" => {
                let ratings = s
                    .targets
                    .get(s.target)
                    .map(|t| t.ratings.clone())
                    .unwrap_or_default();
                std::iter::once(None)
                    .chain(ratings.into_iter().map(Some))
                    .map(|r| {
                        let id = r.map(|r| r.to_string()).unwrap_or_default();
                        (id, rating_label(r), r == s.rating)
                    })
                    .collect()
            }
            "invite.days" => {
                let now = i64::from(self.ui().get_invite_days());
                [1i64, 7, 30]
                    .into_iter()
                    .map(|d| (d.to_string(), trn!("{n} day", "{n} days", d), d == now))
                    .collect()
            }
            _ => vec![],
        }
    }

    /// A line of the invitation's choice menu picked.
    pub(super) fn invite_pick(&self, key: &str, id: &str) {
        match key {
            "invite.server" => {
                let mut st = self.state.borrow_mut();
                let s = &mut st.invites;
                if let Some(i) = id.parse().ok().filter(|i| *i < s.targets.len())
                    && s.target != i
                {
                    s.target = i;
                    s.start_access();
                }
            }
            "invite.rating" => self.state.borrow_mut().invites.rating = id.parse().ok(),
            "invite.days" => self.ui().set_invite_days(id.parse().unwrap_or(7)),
            _ => return,
        }
        self.render_invites();
    }

    /// "Every library", a library's box, "Downloads".
    pub(super) fn invite_access_toggle(&self, what: &str) {
        {
            let mut st = self.state.borrow_mut();
            let s = &mut st.invites;
            match what {
                "all" => s.all_libs = !s.all_libs,
                "downloads" => s.downloads = !s.downloads,
                id => {
                    if s.libs.iter().any(|l| l == id) {
                        s.libs.retain(|l| l != id);
                    } else {
                        s.libs.push(id.to_owned());
                    }
                }
            }
        }
        self.render_invites();
    }

    /// "Send invitation" (with an email) or "Create link".
    pub(super) fn admin_invite(self: &Rc<Self>) {
        let ui = self.ui();
        let (jellyfin, access, mail) = {
            let st = self.state.borrow();
            let s = &st.invites;
            if s.busy {
                return;
            }
            let target = s.targets.get(s.target).filter(|_| ui.get_invite_jellyfin());
            (
                target.map(|t| t.id.clone()),
                target.map(|_| alwywatch_core::JellyfinAccess {
                    libraries: (!s.all_libs).then(|| s.libs.clone()),
                    max_rating: s.rating,
                    downloads: s.downloads,
                }),
                s.mail,
            )
        };
        let email = Some(ui.get_invite_email().trim().to_owned()).filter(|e| mail && !e.is_empty());
        let note = email.is_some().then(|| ui.get_invite_note().to_string());
        let days = i64::from(ui.get_invite_days().max(1));
        self.state.borrow_mut().invites.busy = true;
        ui.set_invite_busy(true);
        ui.set_invite_made_message(SharedString::new());
        ui.set_invite_sent_to(SharedString::new());
        ui.set_invite_made_code(SharedString::new());
        ui.set_invite_made_link(SharedString::new());
        ui.set_invite_copied(false);
        let (core, this) = (self.core.clone(), Rc::downgrade(self));
        slint::spawn_local(async move {
            let r = core
                .account_invite_give(email, jellyfin, access, note, days)
                .await;
            let Some(t) = this.upgrade() else { return };
            t.state.borrow_mut().invites.busy = false;
            let ui = t.ui();
            ui.set_invite_busy(false);
            match r {
                Ok(i) => {
                    if let Some(to) = i.sent_to {
                        ui.set_invite_sent_to(sstr(to));
                    } else {
                        ui.set_invite_made_code(sstr(&i.code));
                        ui.set_invite_made_link(sstr(i.url.unwrap_or_default()));
                        ui.set_invite_made_hint(sstr(trn!(
                            "Valid {n} day, for {count}. In AlwyWatch: Add a profile → Create an AlwyWatch account.",
                            "Valid {n} days, for {count}. In AlwyWatch: Add a profile → Create an AlwyWatch account.",
                            i.expires_in_days,
                            count = trn!("{n} person", "{n} people", i.uses),
                        )));
                    }
                    ui.set_invite_email(SharedString::new());
                    ui.set_invite_note(SharedString::new());
                    t.invites_load();
                }
                Err(e) => ui.set_invite_made_message(sstr(e.to_string())),
            }
        })
        .ok();
    }

    /// "End": the invitation stops working.
    pub(super) fn invite_end(self: &Rc<Self>, id: String) {
        let Ok(id) = id.parse::<i64>() else { return };
        let (core, this) = (self.core.clone(), Rc::downgrade(self));
        slint::spawn_local(async move {
            let r = core.account_revoke_invite(id).await;
            let Some(t) = this.upgrade() else { return };
            match r {
                Ok(()) => t.invites_load(),
                Err(e) => t.ui().set_invites_message(sstr(e.to_string())),
            }
        })
        .ok();
    }

    /// "Create an AlwyWatch account": clears what an earlier invitation said.
    pub(super) fn create_invite_reset(&self) {
        self.state.borrow_mut().invites.check_gen += 1;
        let ui = self.ui();
        ui.set_create_invite_from(SharedString::new());
        ui.set_create_invite_note(SharedString::new());
        ui.set_create_invite_bad(false);
    }

    /// The invitation field changed: once typing pauses, who invited and what it gives.
    pub(super) fn create_invite_edited(self: &Rc<Self>, url: String, typed: String) {
        self.create_invite_reset();
        let code = invite_code(&typed);
        if code.len() < 4 {
            return;
        }
        let generation = self.state.borrow().invites.check_gen;
        let this = Rc::downgrade(self);
        slint::Timer::single_shot(Duration::from_millis(500), move || {
            let Some(t) = this.upgrade() else { return };
            if t.state.borrow().invites.check_gen != generation {
                return;
            }
            let (core, this) = (t.core.clone(), Rc::downgrade(&t));
            slint::spawn_local(async move {
                let r = match normalize_server_url(url) {
                    Ok(url) => core.account_invite_info(url, code).await,
                    Err(e) => Err(e),
                };
                let Some(t) = this.upgrade() else { return };
                if t.state.borrow().invites.check_gen != generation {
                    return;
                }
                let ui = t.ui();
                match r {
                    Ok(i) => {
                        ui.set_create_invite_from(sstr(tr!(
                            "{inviter} invited you",
                            inviter = i.inviter
                        )));
                        ui.set_create_invite_note(sstr(
                            i.jellyfin
                                .map(|server| {
                                    tr!(
                                        "This username and password will also be your {server} (Jellyfin) login.",
                                        server = server
                                    )
                                })
                                .unwrap_or_default(),
                        ));
                        // The invitation's address, for "forgot password" (the username is
                        // theirs to choose).
                        if let Some(email) = i.email
                            && ui.get_create_email().trim().is_empty()
                        {
                            ui.set_create_email(sstr(email));
                        }
                    }
                    Err(e) => {
                        ui.set_create_invite_note(sstr(e.to_string()));
                        ui.set_create_invite_bad(true);
                    }
                }
            })
            .ok();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_code_from_link_or_code() {
        assert_eq!(invite_code(" ABCD1234 "), "ABCD1234");
        assert_eq!(
            invite_code("https://watch.example.org/join/ABCD1234"),
            "ABCD1234"
        );
        assert_eq!(
            invite_code("https://watch.example.org/join/ABCD1234/?x=1"),
            "ABCD1234"
        );
    }
}
