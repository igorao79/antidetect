//! The lock against bulk actions for callers outside the interface (fork):
//! the local APIs, the MCP tools and "Replace in profiles". The profile table
//! does the same with `src/lib/bulk-lock.ts`.

use super::types::BrowserProfile;

/// What the results of a batch say about a profile it left alone.
pub const SKIPPED: &str = "profile is locked against bulk actions";

/// The profiles a batch names, split by the lock.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct BulkSplit {
  /// The ids the batch may touch, in the order given.
  pub allowed: Vec<String>,
  /// The ids it leaves alone.
  pub skipped: Vec<String>,
}

/// A call that names one profile is about that profile, so the lock does not
/// hold it back. An id nobody knows stays allowed: the batch reports it.
pub fn split(profiles: &[BrowserProfile], ids: &[String]) -> BulkSplit {
  if ids.len() < 2 {
    return BulkSplit {
      allowed: ids.to_vec(),
      skipped: Vec::new(),
    };
  }
  let locked: std::collections::HashSet<String> = profiles
    .iter()
    .filter(|profile| profile.bulk_locked)
    .map(|profile| profile.id.to_string())
    .collect();
  let (skipped, allowed) = ids.iter().cloned().partition(|id| locked.contains(id));
  BulkSplit { allowed, skipped }
}

/// [`split`] over the stored profiles.
pub fn split_stored(ids: &[String]) -> Result<BulkSplit, Box<dyn std::error::Error>> {
  let profiles = super::ProfileManager::instance().list_profiles()?;
  Ok(split(&profiles, ids))
}

#[cfg(test)]
mod tests {
  use super::*;

  fn profile(bulk_locked: bool) -> (BrowserProfile, String) {
    let profile = BrowserProfile {
      id: uuid::Uuid::new_v4(),
      bulk_locked,
      ..Default::default()
    };
    let id = profile.id.to_string();
    (profile, id)
  }

  #[test]
  fn a_batch_leaves_locked_profiles_alone_and_names_them() {
    let ((free, a), (locked, b)) = (profile(false), profile(true));
    let unknown = "unknown".to_string();
    let ids = [a.clone(), b.clone(), unknown.clone()];
    assert_eq!(
      split(&[free, locked], &ids),
      BulkSplit {
        allowed: vec![a, unknown],
        skipped: vec![b],
      }
    );
  }

  #[test]
  fn a_call_that_names_one_profile_reaches_it() {
    let (locked, id) = profile(true);
    assert_eq!(split(&[locked], std::slice::from_ref(&id)).allowed, [id]);
  }
}
