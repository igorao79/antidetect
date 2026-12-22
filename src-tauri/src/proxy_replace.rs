//! Moving every profile that uses one stored proxy onto another in one step
//! (fork). Each profile goes through `ProfileManager::update_profile_proxy`, so
//! the usual sync queueing, team report, `updated_at` bump and change events
//! happen exactly as for a single edit.

use crate::profile::types::BrowserProfile;

/// What a replace did, for the message the person sees.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ProxyReplaceResult {
  pub moved: usize,
  /// Profiles locked against bulk actions, which keep the old proxy.
  pub skipped: usize,
}

/// The profiles whose `proxy_id` is `from`: the ids to move, and how many are
/// locked against bulk actions.
fn profiles_using(profiles: &[BrowserProfile], from: &str) -> (Vec<String>, usize) {
  let (locked, free): (Vec<_>, Vec<_>) = profiles
    .iter()
    .filter(|profile| profile.proxy_id.as_deref() == Some(from))
    .partition(|profile| profile.bulk_locked);
  let ids = free.iter().map(|profile| profile.id.to_string()).collect();
  (ids, locked.len())
}

/// Check the pair before anything moves: a target that is not stored, or the
/// same proxy twice, changes nothing and is refused.
fn validate_pair(from: &str, to: &str, target_exists: bool) -> Result<(), String> {
  if from == to {
    return Err(crate::backend_error("PROXY_REPLACE_SAME"));
  }
  if !target_exists {
    return Err(crate::backend_error("PROXY_NOT_FOUND"));
  }
  Ok(())
}

pub async fn replace_proxy_in_profiles(
  app_handle: tauri::AppHandle,
  from: String,
  to: String,
) -> Result<ProxyReplaceResult, String> {
  let target_exists = crate::proxy_manager::PROXY_MANAGER
    .get_proxy_settings_by_id(&to)
    .is_some();
  validate_pair(&from, &to, target_exists)?;

  let manager = crate::profile::ProfileManager::instance();
  let profiles = manager
    .list_profiles()
    .map_err(|e| crate::coded_failure("PROXY_REPLACE_FAILED", e))?;
  let (ids, skipped) = profiles_using(&profiles, &from);

  let mut moved = 0usize;
  for id in &ids {
    manager
      .update_profile_proxy(app_handle.clone(), id, Some(to.clone()))
      .await
      .map_err(|e| crate::coded_failure("PROXY_REPLACE_FAILED", e))?;
    moved += 1;
  }
  log::info!(
    "Proxy replaced in profiles from={from} to={to} profiles={moved} total={} locked={skipped}",
    ids.len()
  );
  Ok(ProxyReplaceResult { moved, skipped })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn same_proxy_is_refused() {
    let err = validate_pair("a", "a", true).unwrap_err();
    assert!(err.contains("PROXY_REPLACE_SAME"));
  }

  #[test]
  fn missing_target_is_refused() {
    let err = validate_pair("a", "b", false).unwrap_err();
    assert!(err.contains("PROXY_NOT_FOUND"));
  }

  #[test]
  fn valid_pair_passes() {
    assert!(validate_pair("a", "b", true).is_ok());
  }

  #[test]
  fn only_profiles_on_the_source_proxy_are_picked() {
    let on_a = BrowserProfile {
      proxy_id: Some("a".into()),
      ..Default::default()
    };
    let on_b = BrowserProfile {
      proxy_id: Some("b".into()),
      ..Default::default()
    };
    let none = BrowserProfile::default();
    let (ids, skipped) = profiles_using(&[on_a.clone(), on_b, none], "a");
    assert_eq!(ids, vec![on_a.id.to_string()]);
    assert_eq!(skipped, 0);
  }

  #[test]
  fn a_locked_profile_keeps_its_proxy_and_is_counted() {
    let on_a = |bulk_locked| BrowserProfile {
      id: uuid::Uuid::new_v4(),
      proxy_id: Some("a".into()),
      bulk_locked,
      ..Default::default()
    };
    let (free, locked) = (on_a(false), on_a(true));
    let (ids, skipped) = profiles_using(&[free.clone(), locked], "a");
    assert_eq!(ids, vec![free.id.to_string()]);
    assert_eq!(skipped, 1);
  }
}
