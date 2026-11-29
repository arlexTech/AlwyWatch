// SPDX-License-Identifier: AGPL-3.0-or-later
//! The language of the person behind a request, for the messages the server sends back
//! (`tr_in!`): the first language of their `Accept-Language` that has a catalog, English
//! otherwise. The apps send their own language there (KeepClient), browsers theirs.
//!
//! [`scope`] (a layer on the whole router) keeps it for the request, so code deep down
//! (extractors, error helpers, the keep rules) reads it with [`current`] without passing it
//! along. Log lines stay English.

use axum::extract::Request;
use axum::http::HeaderMap;
use axum::middleware::Next;
use axum::response::Response;

tokio::task_local! {
    static LANG: &'static str;
}

/// The catalog code for an `Accept-Language` value (`fr-BE,fr;q=0.9,en;q=0.8` → "fr"): its
/// languages by preference (q, then order), the first one with a catalog; "en" when none.
pub fn from_accept_language(value: &str) -> &'static str {
    let mut tags: Vec<(u16, usize, &str)> = value
        .split(',')
        .enumerate()
        .filter_map(|(i, part)| {
            let mut it = part.split(';');
            let tag = it.next()?.trim();
            if tag.is_empty() || tag == "*" {
                return None;
            }
            // q in thousandths; a broken q counts as 1 (the tag was still sent).
            let q = it
                .find_map(|p| p.trim().strip_prefix("q="))
                .map_or(1000, |q| {
                    q.trim()
                        .parse::<f32>()
                        .map_or(1000, |q| (q.clamp(0.0, 1.0) * 1000.0) as u16)
                });
            (q > 0).then_some((q, i, tag))
        })
        .collect();
    tags.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    i18n::best(tags.into_iter().map(|(_, _, t)| t))
}

/// The request's language from its headers.
pub fn of(headers: &HeaderMap) -> &'static str {
    headers
        .get(axum::http::header::ACCEPT_LANGUAGE)
        .and_then(|v| v.to_str().ok())
        .map_or("en", from_accept_language)
}

/// The language of the request being answered ("en" outside one, e.g. in a background task).
pub fn current() -> &'static str {
    LANG.try_with(|l| *l).unwrap_or("en")
}

/// Layer: runs the request (extractors included) with its language set for [`current`].
pub async fn scope(req: Request, next: Next) -> Response {
    let lang = of(req.headers());
    LANG.scope(lang, next.run(req)).await
}

/// A user-facing reason for a failed call to another service (Jellyfin, Plex, Maintainerr…),
/// without its technical detail (that goes to the log).
pub fn reason(lang: &str, e: &net::Error) -> String {
    use i18n::tr_in;
    match e {
        net::Error::Unauthorized | net::Error::Forbidden => {
            tr_in!(lang, "it refused the key or sign-in")
        }
        net::Error::NotFound => tr_in!(lang, "nothing answers at this address"),
        net::Error::Status { status } => {
            tr_in!(
                lang,
                "it answered with an error (HTTP {status})",
                status = status
            )
        }
        net::Error::Network { .. } => tr_in!(lang, "it can't be reached"),
        net::Error::Decode { .. } => tr_in!(
            lang,
            "its answer can't be read: check the address points to this service"
        ),
        net::Error::Invalid { message } => message.clone(),
        net::Error::Pending => tr_in!(lang, "it is still waiting for an answer"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_language_picks_the_preferred_language_with_a_catalog() {
        assert_eq!(from_accept_language("fr-BE,fr;q=0.9,en;q=0.8"), "fr");
        assert_eq!(from_accept_language("fr"), "fr");
        assert_eq!(from_accept_language("FR_fr"), "fr");
        assert_eq!(from_accept_language("en-US,fr;q=0.5"), "en");
        // q decides before order; q=0 means "not this one".
        assert_eq!(from_accept_language("en;q=0.4, fr;q=0.9"), "fr");
        assert_eq!(from_accept_language("fr;q=0, en"), "en");
        // No catalog for xx: the next one.
        assert_eq!(from_accept_language("xx, fr;q=0.3"), "fr");
        assert_eq!(from_accept_language(""), "en");
        assert_eq!(from_accept_language("*"), "en");
        assert_eq!(of(&HeaderMap::new()), "en");
    }

    #[tokio::test]
    async fn current_follows_the_request_scope() {
        assert_eq!(current(), "en");
        assert_eq!(LANG.scope("fr", async { current() }).await, "fr");
    }
}
