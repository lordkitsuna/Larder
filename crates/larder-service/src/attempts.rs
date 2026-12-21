//! Limits on wrong passwords (D-038): for logging in and for share links,
//! so neither can be guessed at speed. Counted in memory, per target (an
//! account or a link) and address, and per address over all targets;
//! a restart forgets them.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

/// How long failures are remembered.
pub const ATTEMPT_WINDOW: Duration = Duration::from_secs(15 * 60);
/// Failures allowed against one target from one address in the window.
pub const TARGET_FAILURES: u32 = 10;
/// Failures allowed from one address over all targets in the window.
pub const ADDRESS_FAILURES: u32 = 50;
/// Counters kept before old ones are swept.
const SWEEP_AT: usize = 10_000;

/// The address a request came from, put into the request by the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientAddress(pub IpAddr);

/// Too many wrong passwords: try again after this long.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("too many wrong passwords; try again in {} minutes", .0.as_secs().div_ceil(60).max(1))]
pub struct TooManyAttempts(pub Duration);

#[derive(Debug, Clone, Copy)]
struct Counter {
    failures: u32,
    /// When the oldest counted failure happened.
    since: Instant,
}

/// The failure counters; cheap to clone, shared by all requests.
#[derive(Debug, Clone, Default)]
pub struct Attempts {
    counters: Arc<Mutex<HashMap<String, Counter>>>,
}

impl Attempts {
    /// Whether another try at `target` (such as `login:alice` or
    /// `link:<token>`) from `from` is allowed now.
    ///
    /// # Errors
    /// [`TooManyAttempts`] while the limit holds.
    pub fn check(&self, target: &str, from: Option<ClientAddress>) -> Result<(), TooManyAttempts> {
        self.check_at(target, from, Instant::now())
    }

    /// Counts a wrong password.
    pub fn failed(&self, target: &str, from: Option<ClientAddress>) {
        self.failed_at(target, from, Instant::now());
    }

    /// Forgets the failures against `target` from `from`, after the right
    /// password (the address's total stays).
    pub fn succeeded(&self, target: &str, from: Option<ClientAddress>) {
        self.lock().remove(&target_key(target, from));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Counter>> {
        self.counters
            .lock()
            .expect("nothing panics while holding the attempt counters")
    }

    fn check_at(
        &self,
        target: &str,
        from: Option<ClientAddress>,
        now: Instant,
    ) -> Result<(), TooManyAttempts> {
        let counters = self.lock();
        for (key, limit) in [
            (target_key(target, from), TARGET_FAILURES),
            (address_key(from), ADDRESS_FAILURES),
        ] {
            if let Some(counter) = counters.get(&key) {
                let age = now.saturating_duration_since(counter.since);
                if age < ATTEMPT_WINDOW && counter.failures >= limit {
                    return Err(TooManyAttempts(ATTEMPT_WINDOW - age));
                }
            }
        }
        Ok(())
    }

    fn failed_at(&self, target: &str, from: Option<ClientAddress>, now: Instant) {
        let mut counters = self.lock();
        if counters.len() >= SWEEP_AT {
            counters
                .retain(|_, counter| now.saturating_duration_since(counter.since) < ATTEMPT_WINDOW);
        }
        for key in [target_key(target, from), address_key(from)] {
            let counter = counters.entry(key).or_insert(Counter {
                failures: 0,
                since: now,
            });
            if now.saturating_duration_since(counter.since) >= ATTEMPT_WINDOW {
                *counter = Counter {
                    failures: 0,
                    since: now,
                };
            }
            counter.failures = counter.failures.saturating_add(1);
        }
    }
}

fn address_text(from: Option<ClientAddress>) -> String {
    from.map_or_else(
        || "unknown".to_owned(),
        |ClientAddress(address)| address.to_string(),
    )
}

fn target_key(target: &str, from: Option<ClientAddress>) -> String {
    format!("{target}\n{}", address_text(from))
}

fn address_key(from: Option<ClientAddress>) -> String {
    format!("address\n{}", address_text(from))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(text: &str) -> Option<ClientAddress> {
        Some(ClientAddress(text.parse().expect("a test address")))
    }

    #[test]
    fn wrong_passwords_are_limited_per_target_and_address() {
        let attempts = Attempts::default();
        let start = Instant::now();
        let alice = "login:alice";
        for _ in 0..TARGET_FAILURES {
            assert_eq!(attempts.check_at(alice, from("192.0.2.1"), start), Ok(()));
            attempts.failed_at(alice, from("192.0.2.1"), start);
        }
        let refused = attempts.check_at(alice, from("192.0.2.1"), start);
        assert_eq!(refused, Err(TooManyAttempts(ATTEMPT_WINDOW)));
        assert_eq!(
            refused.expect_err("refused").to_string(),
            "too many wrong passwords; try again in 15 minutes"
        );
        // Others are not locked out of alice's account, nor this address
        // out of other accounts.
        assert_eq!(attempts.check_at(alice, from("192.0.2.2"), start), Ok(()));
        assert_eq!(
            attempts.check_at("login:bob", from("192.0.2.1"), start),
            Ok(())
        );
        // The window passes.
        let later = start + ATTEMPT_WINDOW;
        assert_eq!(attempts.check_at(alice, from("192.0.2.1"), later), Ok(()));
        attempts.failed_at(alice, from("192.0.2.1"), later);
        assert_eq!(
            attempts.check_at(alice, from("192.0.2.1"), later),
            Ok(()),
            "counting anew"
        );
    }

    #[test]
    fn one_address_is_limited_over_all_targets() {
        let attempts = Attempts::default();
        let now = Instant::now();
        for index in 0..ADDRESS_FAILURES {
            attempts.failed_at(&format!("login:user{index}"), from("2001:db8::1"), now);
        }
        assert!(
            attempts
                .check_at("login:someone", from("2001:db8::1"), now)
                .is_err()
        );
        assert_eq!(
            attempts.check_at("login:someone", from("2001:db8::2"), now),
            Ok(())
        );
    }

    #[test]
    fn success_forgets_the_target() {
        let attempts = Attempts::default();
        for _ in 0..TARGET_FAILURES {
            attempts.failed("link:x", None);
        }
        assert!(attempts.check("link:x", None).is_err());
        attempts.succeeded("link:x", None);
        assert_eq!(attempts.check("link:x", None), Ok(()));
    }
}
