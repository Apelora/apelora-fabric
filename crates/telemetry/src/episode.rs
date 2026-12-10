// SPDX-License-Identifier: AGPL-3.0-only
//! Logging a lasting or repeatable condition once per episode, not once per event.
//!
//! A condition that lasts (Incus unreachable at every metrics refresh) or that anyone can repeat
//! (a refused sign-in, a dropped TLS handshake) is logged at warn when it starts, at debug while
//! it goes on, and at info when it ends, if the end can be seen. [`Episode`] is one such
//! condition; [`Episodes`] is one per key, such as a client address, where the end cannot be
//! seen: an episode ends after a quiet period with no event.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// One condition that is either holding or not.
#[derive(Debug, Default)]
pub struct Episode(AtomicBool);

impl Episode {
    pub const fn new() -> Self {
        Self(AtomicBool::new(false))
    }

    /// The condition holds now. True only the first time since it last ended: log at warn then,
    /// at debug otherwise.
    pub fn begins(&self) -> bool {
        !self.0.swap(true, Ordering::Relaxed)
    }

    /// The condition has cleared. True when it was holding until now: log that it ended.
    pub fn ends(&self) -> bool {
        self.0.swap(false, Ordering::Relaxed)
    }
}

/// Episodes per key, bounded in memory. A key's episode ends after `quiet` without an event.
#[derive(Debug)]
pub struct Episodes<K> {
    quiet: Duration,
    max: usize,
    last: Mutex<HashMap<K, Instant>>,
}

impl<K: Hash + Eq> Episodes<K> {
    /// At most `max` keys are remembered at once.
    pub fn new(quiet: Duration, max: usize) -> Self {
        Self {
            quiet,
            max,
            last: Mutex::new(HashMap::new()),
        }
    }

    /// An event for `key` at `now`. True when it starts an episode (no event for `key` within
    /// `quiet`): log at warn then, at debug otherwise. Every event extends the episode, so a
    /// steady flood is reported once. When `max` keys are already in an episode, a new key is
    /// not reported (false): memory stays bounded and a flood from many addresses cannot become
    /// one warn line per address.
    pub fn begins(&self, key: K, now: Instant) -> bool {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = last.get_mut(&key) {
            let fresh = now.saturating_duration_since(*t) >= self.quiet;
            *t = now;
            return fresh;
        }
        if last.len() >= self.max {
            let quiet = self.quiet;
            last.retain(|_, t| now.saturating_duration_since(*t) < quiet);
            if last.len() >= self.max {
                return false;
            }
        }
        last.insert(key, now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_episode_is_reported_when_it_begins_and_when_it_ends() {
        let e = Episode::new();
        assert!(e.begins());
        assert!(!e.begins(), "a repeat is not a new episode");
        assert!(e.ends());
        assert!(!e.ends(), "ending twice reports once");
        assert!(e.begins(), "after the end, the next one is new");
    }

    #[test]
    fn keyed_episodes_end_after_a_quiet_period_and_stay_bounded() {
        let quiet = Duration::from_secs(60);
        let e = Episodes::new(quiet, 2);
        let t0 = Instant::now();
        assert!(e.begins("a", t0));
        assert!(!e.begins("a", t0 + Duration::from_secs(30)));
        // Every event extends the episode: still quiet less than 60 s since the last one.
        assert!(!e.begins("a", t0 + Duration::from_secs(80)));
        assert!(
            e.begins("a", t0 + Duration::from_secs(200)),
            "a new episode"
        );
        assert!(e.begins("b", t0 + Duration::from_secs(200)));
        assert!(
            !e.begins("c", t0 + Duration::from_secs(201)),
            "full: a new key is not reported"
        );
        assert!(
            e.begins("c", t0 + Duration::from_secs(400)),
            "quiet keys are forgotten to make room"
        );
    }
}
