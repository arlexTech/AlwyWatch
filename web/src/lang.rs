// SPDX-License-Identifier: AGPL-3.0-or-later
//! The site's language (docs/i18n.md): the choice in Settings, kept in this browser, or the
//! browser's own languages. Text goes through `i18n::tr!`, from the catalogs every app shares.

use leptos::prelude::*;

const KEY: &str = "aw.language";

/// The choice in Settings: "" follows the browser.
fn choice() -> String {
    crate::state::load::<String>(KEY).unwrap_or_default()
}

/// Selects the language before the app is drawn.
pub fn init() {
    let chosen = choice();
    let code = if chosen.is_empty() {
        let langs: Vec<String> = web_sys::window()
            .map(|w| {
                w.navigator()
                    .languages()
                    .iter()
                    .filter_map(|v| v.as_string())
                    .collect()
            })
            .unwrap_or_default();
        i18n::best(langs.iter().map(String::as_str)).to_owned()
    } else {
        chosen
    };
    i18n::set_language(&code);
    if let Some(html) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
    {
        let _ = html.set_attribute("lang", &code);
    }
}

fn change(ev: leptos::ev::Event) {
    let v = event_target_value(&ev);
    if v.is_empty() {
        crate::state::remove(KEY);
    } else {
        crate::state::save(KEY, &v);
    }
    // Every page again, in the new language.
    if let Some(w) = web_sys::window() {
        let _ = w.location().reload();
    }
}

/// The language list: "Same as the browser", then each language in its own name.
#[component]
fn LanguageSelect(class: &'static str) -> impl IntoView {
    let current = choice();
    view! {
        <select class=class aria-label=i18n::tr!("Language") prop:value=current.clone() on:change=change>
            // `selected` on the options: the value set above comes before them.
            <option value="" selected=current.is_empty()>{i18n::tr!("Same as the browser")}</option>
            {i18n::languages().into_iter().map(|(code, name)| {
                let on = code == current;
                view! { <option value=code selected=on>{name}</option> }
            }).collect_view()}
        </select>
    }
}

#[component]
pub fn LanguageSetting() -> impl IntoView {
    view! {
        <section class="group">
            <h2>{i18n::tr!("Language")}</h2>
            <div class="row">
                <span>{i18n::tr!("Language")}</span>
                <LanguageSelect class="chip" />
            </div>
            <p class="muted small">{i18n::tr!("Kept in this browser.")}</p>
        </section>
    }
}

/// The first-login screen's own way to change the language (Settings is not offered there).
#[component]
pub fn LanguagePick() -> impl IntoView {
    view! {
        <label class="lang-pick-row">
            <span>{i18n::tr!("Language")}</span>
            <LanguageSelect class="lang-pick" />
        </label>
    }
}
