//! Syncs that failed and are owed another try (fork).
//!
//! A failed sync used to be dropped from the queue: what was made while the
//! server was away stayed on this computer until the next edit or restart. It
//! is queued again now, after a pause that grows with every failure.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const PAUSES: [Duration; 5] = [
  Duration::from_secs(15),
  Duration::from_secs(60),
  Duration::from_secs(3 * 60),
  Duration::from_secs(10 * 60),
  Duration::from_secs(30 * 60),
];

struct Owed {
  failures: usize,
  /// `None` while the next try is queued or running.
  due: Option<Instant>,
}

type Key = (String, String);

static OWED: LazyLock<Mutex<HashMap<Key, Owed>>> = LazyLock::new(Default::default);

fn owed() -> MutexGuard<'static, HashMap<Key, Owed>> {
  OWED.lock().unwrap_or_else(PoisonError::into_inner)
}

fn key(kind: &str, id: &str) -> Key {
  (kind.to_string(), id.to_string())
}

/// The sync of `kind` `id` failed at `now`: it is tried again later.
pub(super) fn failed(kind: &str, id: &str, now: Instant) {
  let mut owed = owed();
  let entry = owed.entry(key(kind, id)).or_insert(Owed {
    failures: 0,
    due: None,
  });
  let pause = PAUSES[entry.failures.min(PAUSES.len() - 1)];
  entry.failures += 1;
  entry.due = Some(now + pause);
}

/// Nothing is owed for `kind` `id` any more.
pub(super) fn settled(kind: &str, id: &str) {
  owed().remove(&key(kind, id));
}

/// Whether another try of `kind` `id` is still to come.
pub(super) fn owes(kind: &str, id: &str) -> bool {
  owed().contains_key(&key(kind, id))
}

/// What is due at `now`. Each is given out once, until it fails again.
pub(super) fn take_due(now: Instant) -> Vec<(String, String)> {
  owed()
    .iter_mut()
    .filter(|(_, owed)| owed.due.is_some_and(|due| due <= now))
    .map(|(key, owed)| {
      owed.due = None;
      key.clone()
    })
    .collect()
}

/// Everything owed was for a server this app no longer syncs with.
pub(super) fn forget_all() {
  owed().clear();
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_failure_is_due_again_after_a_growing_pause() {
    let start = Instant::now();
    let id = "a_failure_is_due_again";
    let due = |now| {
      take_due(now)
        .iter()
        .any(|(kind, due)| kind == "group" && due == id)
    };

    failed("group", id, start);
    assert!(owes("group", id));
    assert!(!due(start + Duration::from_secs(14)));
    assert!(due(start + Duration::from_secs(15)));
    assert!(!due(start + Duration::from_secs(900)), "given out once");
    assert!(owes("group", id), "still owed while it is tried");

    failed("group", id, start);
    assert!(!due(start + Duration::from_secs(59)));
    assert!(due(start + Duration::from_secs(60)));

    settled("group", id);
    assert!(!owes("group", id));
  }

  #[test]
  fn the_pause_stops_growing() {
    let start = Instant::now();
    for _ in 0..40 {
      failed("vpn", "the_pause_stops_growing", start);
    }
    let latest = start + PAUSES[PAUSES.len() - 1];
    assert!(take_due(latest)
      .iter()
      .any(|(_, id)| id == "the_pause_stops_growing"));
    settled("vpn", "the_pause_stops_growing");
  }
}
