// SPDX-License-Identifier: AGPL-3.0-or-later
//! Size-capped on-disk image cache. Files are written atomically (temp file + rename) so a
//! crash never leaves a half image that a UI would try to decode.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{Result, Store, image_file};

pub struct ImageCache {
    store: Arc<Store>,
    dir: PathBuf,
    cap_bytes: u64,
    total: AtomicU64,
}

impl ImageCache {
    pub fn new(store: Arc<Store>, dir: &Path, cap_bytes: u64) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let total = store.image_total()?;
        Ok(Self {
            store,
            dir: dir.to_owned(),
            cap_bytes,
            total: AtomicU64::new(total),
        })
    }

    /// Path of a cached image, or `None`. Refreshes its LRU position.
    pub fn get(&self, key: &str) -> Result<Option<PathBuf>> {
        let path = image_file(&self.dir, key);
        if !self.store.image_touch(key)? {
            return Ok(None);
        }
        if path.exists() {
            Ok(Some(path))
        } else {
            // Index says yes, disk says no (user cleared app cache): forget it.
            if let Some(size) = self.store.image_remove(key)? {
                self.sub_total(size);
            }
            Ok(None)
        }
    }

    /// Stores bytes and returns the file path, evicting old entries above the cap.
    pub fn put(&self, key: &str, bytes: &[u8]) -> Result<PathBuf> {
        let path = image_file(&self.dir, key);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // One temporary file per write: two rails fetching the same poster at once would
        // otherwise share it, and the second rename finds it gone (a broken image).
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let tmp = path.with_extension(format!("{}.tmp", NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &path)?;
        // A replaced image no longer counts: the total would otherwise creep up with every
        // refreshed poster and evict far more than the cap requires.
        // The new size in and the replaced one out in one step: taken out first, two writers of
        // the same image could hit the floor at zero and lose a subtraction (counted twice).
        let old = self
            .store
            .image_insert(key, bytes.len() as u64)?
            .unwrap_or(0);
        let total = self.adjust_total(bytes.len() as u64, old);
        if total > self.cap_bytes {
            // Evict down to 90% of the cap so we do not evict on every insert.
            let target = self.cap_bytes / 10 * 9;
            for (victim, size) in self.store.image_evict(total - target)? {
                if victim != key {
                    let _ = std::fs::remove_file(image_file(&self.dir, &victim));
                    self.sub_total(size);
                } else {
                    // Never evict what we just wrote; re-register it.
                    self.store.image_insert(key, size)?;
                }
            }
        }
        Ok(path)
    }

    /// Adds `add` and takes `sub` off the total at once (never below zero); the new total.
    fn adjust_total(&self, add: u64, sub: u64) -> u64 {
        let mut t = self.total.load(Ordering::Relaxed);
        loop {
            let next = (t + add).saturating_sub(sub);
            match self
                .total
                .compare_exchange_weak(t, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return next,
                Err(now) => t = now,
            }
        }
    }

    fn sub_total(&self, n: u64) {
        // Never below zero (an index edited outside this process); a plain CAS loop, as
        // `fetch_update` is deprecated on newer toolchains and `try_update` is past our MSRV.
        let mut t = self.total.load(Ordering::Relaxed);
        while let Err(now) = self.total.compare_exchange_weak(
            t,
            t.saturating_sub(n),
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            t = now;
        }
    }

    pub fn total_bytes(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }

    pub fn clear(&self) -> Result<()> {
        let all = self.store.image_evict(u64::MAX)?;
        for (k, _) in all {
            let _ = std::fs::remove_file(image_file(&self.dir, &k));
        }
        self.total.store(0, Ordering::Relaxed);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_least_recently_used_above_cap() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let cache = ImageCache::new(store.clone(), dir.path(), 1000).unwrap();
        let a = cache.put("a", &[0u8; 400]).unwrap();
        cache.put("b", &[0u8; 400]).unwrap();
        // Make "a" older than "b" regardless of clock resolution.
        store
            .conn()
            .execute("UPDATE images SET last_access = 1 WHERE key = 'a'", [])
            .unwrap();
        cache.put("c", &[0u8; 400]).unwrap(); // 1200 > 1000 -> evict down to 900
        assert!(!a.exists(), "oldest entry evicted from disk");
        assert!(cache.get("a").unwrap().is_none());
        assert!(cache.get("b").unwrap().is_some());
        assert!(cache.get("c").unwrap().is_some());
        assert_eq!(cache.total_bytes(), 800);
    }

    #[test]
    fn the_same_image_written_at_once_from_many_threads_never_fails() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let cache = Arc::new(ImageCache::new(store, dir.path(), 1 << 20).unwrap());
        let writers: Vec<_> = (0..8)
            .map(|_| {
                let cache = cache.clone();
                std::thread::spawn(move || {
                    for _ in 0..50 {
                        cache.put("poster", &[7u8; 4096]).unwrap();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        let p = cache.get("poster").unwrap().unwrap();
        assert_eq!(std::fs::read(p).unwrap(), vec![7u8; 4096]);
        assert_eq!(cache.total_bytes(), 4096);
    }

    #[test]
    fn replacing_an_image_counts_it_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let cache = ImageCache::new(store.clone(), dir.path(), 1000).unwrap();
        cache.put("keep", &[0u8; 300]).unwrap();
        for _ in 0..10 {
            cache.put("poster", &[0u8; 400]).unwrap();
        }
        assert_eq!(cache.total_bytes(), 700);
        assert!(cache.get("keep").unwrap().is_some(), "nothing was evicted");
        assert_eq!(store.image_total().unwrap(), 700);
    }

    #[test]
    fn missing_file_is_a_miss_and_index_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let cache = ImageCache::new(store.clone(), dir.path(), 10_000).unwrap();
        let p = cache.put("x", b"img").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"img");
        let again = ImageCache::new(store.clone(), dir.path(), 10_000).unwrap();
        assert_eq!(again.total_bytes(), 3);
        std::fs::remove_file(&p).unwrap();
        assert!(again.get("x").unwrap().is_none());
        assert_eq!(again.total_bytes(), 0, "a forgotten image no longer counts");
        cache.clear().unwrap();
        assert_eq!(cache.total_bytes(), 0);
    }
}
