// SPDX-License-Identifier: AGPL-3.0-or-later
//! Attempt limits: so a wrong token, a room code or a transfer start can't be tried endlessly.
//! Counted per key (client address, user) in a fixed window, in memory.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::HeaderMap;

pub struct Limiter {
    max: u32,
    window: Duration,
    hits: Mutex<HashMap<String, (u32, Instant)>>,
}

/// Keys tracked at most (oldest windows are dropped first when full).
const MAX_KEYS: usize = 10_000;

impl Limiter {
    pub fn new(max: u32, window: Duration) -> Self {
        Self {
            max,
            window,
            hits: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, (u32, Instant)>> {
        self.hits.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether `key` already used up its attempts in the current window.
    pub fn blocked(&self, key: &str) -> bool {
        self.lock()
            .get(key)
            .is_some_and(|(n, at)| at.elapsed() < self.window && *n >= self.max)
    }

    /// Counts one attempt for `key`.
    pub fn hit(&self, key: &str) {
        let mut m = self.lock();
        if m.len() >= MAX_KEYS && !m.contains_key(key) {
            let window = self.window;
            m.retain(|_, (_, at)| at.elapsed() < window);
            // Still full of live windows (many addresses at once): drop the oldest, so the
            // map stays bounded instead of growing with every new address.
            if m.len() >= MAX_KEYS
                && let Some(oldest) = m
                    .iter()
                    .min_by_key(|(_, (_, at))| *at)
                    .map(|(k, _)| k.clone())
            {
                m.remove(&oldest);
            }
        }
        let e = m.entry(key.to_owned()).or_insert((0, Instant::now()));
        if e.1.elapsed() >= self.window {
            *e = (0, Instant::now());
        }
        e.0 = e.0.saturating_add(1);
    }

    /// Counts one attempt and says whether it is still allowed.
    pub fn allow(&self, key: &str) -> bool {
        if self.blocked(key) {
            return false;
        }
        self.hit(key);
        true
    }
}

/// The client's address as Caddy reports it. Caddy replaces any `X-Forwarded-For` a client sends
/// (no trusted proxies before it), so its last entry is the real peer; the server publishes no
/// port, Caddy is the only way in.
pub fn client(headers: &HeaderMap) -> String {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next())
        .map(|v| network(v.trim()))
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "direct".into())
}

/// What one subscriber holds: an IPv4 address, or the /64 of an IPv6 one (a single line gets
/// billions of addresses there, each of which would otherwise count on its own).
fn network(addr: &str) -> String {
    match addr.parse::<std::net::Ipv6Addr>() {
        Ok(v6) if v6.to_ipv4_mapped().is_none() => {
            let s = v6.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
        _ => addr.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_after_the_limit_until_the_window_ends() {
        let l = Limiter::new(2, Duration::from_millis(50));
        assert!(l.allow("a"));
        assert!(l.allow("a"));
        assert!(!l.allow("a"));
        assert!(l.allow("b"), "per key");
        std::thread::sleep(Duration::from_millis(60));
        assert!(l.allow("a"), "new window");
    }

    #[test]
    fn stays_bounded_with_many_live_keys() {
        let l = Limiter::new(1, Duration::from_secs(600));
        for i in 0..MAX_KEYS + 50 {
            l.hit(&i.to_string());
        }
        assert_eq!(l.lock().len(), MAX_KEYS);
        assert!(
            l.blocked(&(MAX_KEYS + 49).to_string()),
            "the newest are kept"
        );
    }

    #[test]
    fn client_is_the_last_forwarded_address() {
        let mut h = HeaderMap::new();
        assert_eq!(client(&h), "direct");
        h.insert("x-forwarded-for", "1.2.3.4, 5.6.7.8".parse().unwrap());
        assert_eq!(client(&h), "5.6.7.8");
        h.insert(
            "x-forwarded-for",
            "2001:db8:1:2:aaaa:bbbb:cccc:dddd".parse().unwrap(),
        );
        assert_eq!(client(&h), "2001:db8:1:2::/64", "one IPv6 line, one key");
    }
}
