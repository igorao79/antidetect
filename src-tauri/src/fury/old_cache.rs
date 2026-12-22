//! The caches Fury left outside its profiles (fork).
//!
//! On macOS Chromium keeps the cache of a profile under Application Support in
//! `~/Library/Caches`, at the same relative path. Owl launched Fury that way
//! at first, so visited pages stayed there after a profile was cleared or
//! deleted. The cache is in the profile now (`--disk-cache-dir`), and this
//! removes what the earlier launches wrote.

use std::path::{Path, PathBuf};

/// Remove those caches, except of browsers that still run on one. Wayfern
/// profiles keep theirs: they are launched the way they were.
pub fn sweep() {
  if !cfg!(target_os = "macos") {
    return;
  }
  let profiles = match crate::profile::ProfileManager::instance().list_profiles() {
    Ok(profiles) => profiles,
    Err(e) => {
      log::warn!("Old Fury caches not swept err=\"{e}\"");
      return;
    }
  };
  let in_use: Vec<String> = profiles
    .iter()
    .filter(|p| {
      p.browser == "wayfern"
        || p
          .process_id
          .is_some_and(crate::proxy_storage::is_process_running)
    })
    .map(|p| p.id.to_string())
    .collect();
  let mut removed = 0;
  for dir in leftovers(&crate::app_dirs::cache_dir().join("profiles"), &in_use) {
    match std::fs::remove_dir_all(&dir) {
      Ok(()) => removed += 1,
      Err(e) => log::warn!("Old Fury cache not removed err=\"{e}\""),
    }
  }
  if removed > 0 {
    log::info!("Swept old Fury caches removed={removed}");
  }
}

/// The per-profile folders of `root` that no profile in `in_use` owns.
fn leftovers(root: &Path, in_use: &[String]) -> Vec<PathBuf> {
  let Ok(entries) = std::fs::read_dir(root) else {
    return Vec::new();
  };
  entries
    .filter_map(Result::ok)
    .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
    .filter(|entry| {
      entry.file_name().to_str().is_some_and(|name| {
        uuid::Uuid::parse_str(name).is_ok() && !in_use.iter().any(|id| id == name)
      })
    })
    .map(|entry| entry.path())
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn only_folders_named_like_a_profile_that_is_not_in_use_go() {
    let root = tempfile::tempdir().unwrap();
    let (deleted, running) = (
      uuid::Uuid::new_v4().to_string(),
      uuid::Uuid::new_v4().to_string(),
    );
    for name in [deleted.as_str(), running.as_str(), "something-else"] {
      std::fs::create_dir(root.path().join(name)).unwrap();
    }
    assert_eq!(
      leftovers(root.path(), &[running]),
      [root.path().join(deleted)]
    );
    assert!(leftovers(&root.path().join("missing"), &[]).is_empty());
  }
}
