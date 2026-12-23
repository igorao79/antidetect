//! Keeping the copy a sync is about to replace (fork).
//!
//! A profile used on two devices between syncs has two histories, and a
//! browser profile cannot be merged: one of them wins. The other holds logins
//! too, so it is put away before it is overwritten: on the server as a restore
//! point, or, where the server has none, in this computer's local backups. A
//! copy that cannot be kept is not overwritten.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use super::engine::SyncEngine;
use super::manifest::{ManifestFileEntry, SyncManifest};
use super::types::{SyncError, SyncResult};
use crate::log_streak::KeyedStreak;
use crate::profile::password::{give_up_copy, seal_error, SealError};
use crate::profile::{BrowserProfile, ProfileManager};

/// A sync asks again and again until the person unlocks the profile.
static PUT_AWAY: KeyedStreak = KeyedStreak::new(
  module_path!(),
  "Putting the decrypted copy away before a sync",
);

/// Where the replaced copy is now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KeptAt {
  Server,
  ThisComputer,
}

impl KeptAt {
  pub(super) fn as_str(self) -> &'static str {
    match self {
      KeptAt::Server => "server",
      KeptAt::ThisComputer => "computer",
    }
  }
}

fn kept_path(profile_dir: &Path) -> std::path::PathBuf {
  profile_dir.join(".donut-sync").join("kept")
}

fn owed_path(profile_dir: &Path) -> std::path::PathBuf {
  profile_dir.join(".donut-sync").join("owed")
}

/// Whether the copy with these files was already put away by an earlier try:
/// a sync that fails after that runs again, and would keep it once more every
/// time.
pub(super) fn is_kept(profile_dir: &Path, copy: &SyncManifest) -> bool {
  fs::read_to_string(kept_path(profile_dir))
    .is_ok_and(|noted| noted == super::manifest::files_digest(copy))
}

pub(super) fn note_kept(profile_dir: &Path, copy: &SyncManifest) {
  let path = kept_path(profile_dir);
  let noted = path
    .parent()
    .map_or(Ok(()), fs::create_dir_all)
    .and_then(|()| fs::write(&path, super::manifest::files_digest(copy)));
  if let Err(e) = noted {
    log::warn!("Kept copy not noted err=\"{e}\"");
  }
}

/// Notes that the files here may be the last whole copy of what the server is
/// about to replace. Until that is settled no sync takes another copy over
/// them without putting them away, also after Owl was quit in between.
pub(super) fn owe_copy(profile_dir: &Path) -> io::Result<()> {
  let path = owed_path(profile_dir);
  path.parent().map_or(Ok(()), fs::create_dir_all)?;
  fs::write(path, "")
}

pub(super) fn is_owed(profile_dir: &Path) -> bool {
  owed_path(profile_dir).exists()
}

pub(super) fn forget_owed(profile_dir: &Path) {
  remove_note(&owed_path(profile_dir));
}

/// The sync the copies were kept for is done.
pub(super) fn settled(profile_dir: &Path) {
  remove_note(&kept_path(profile_dir));
  forget_owed(profile_dir);
}

fn remove_note(path: &Path) {
  if let Err(e) = fs::remove_file(path) {
    if e.kind() != io::ErrorKind::NotFound {
      log::warn!("Kept copy note not removed err=\"{e}\"");
    }
  }
}

fn not_kept(profile: &BrowserProfile, cause: impl std::fmt::Display) -> SyncError {
  log::error!(
    "Replaced copy not kept, nothing overwritten profile={} err=\"{cause}\"",
    profile.id
  );
  SyncError::ConflictError(format!(
    "the other copy of the profile could not be kept: {cause}"
  ))
}

/// Puts this device's copy in the local backups before the server's replaces
/// it.
pub(super) async fn keep_local_copy(profile: &BrowserProfile) -> SyncResult<KeptAt> {
  let profiles_dir = ProfileManager::instance().get_profiles_dir();
  crate::local_backups::keep_copy(profiles_dir, profile.clone())
    .await
    .map(|()| KeptAt::ThisComputer)
    .map_err(|e| not_kept(profile, e))
}

/// Lets the server's copy replace this device's, which is put away first.
pub(super) async fn give_way(
  profile: &BrowserProfile,
  profile_dir: &Path,
  local: &SyncManifest,
) -> SyncResult<()> {
  if is_kept(profile_dir, local) {
    return Ok(());
  }
  let kept = keep_local_copy(profile).await?;
  note_kept(profile_dir, local);
  super::conflicts::note_profile_conflict(profile, "remote", kept);
  Ok(())
}

/// The decrypted copy a password-protected profile can leave on this device is
/// of the version that goes, and the next launch would seal its changes into
/// the one that comes. They go whole into the local backups instead. While the
/// profile is locked they cannot be sealed, and the sync waits.
pub(super) async fn give_up_open_copy(profile: &BrowserProfile) -> SyncResult<()> {
  let id = profile.id;
  let key = format!("profile={id}");
  let given_up = tokio::task::spawn_blocking(move || give_up_copy(&id))
    .await
    .map_err(|e| not_kept(profile, e))?;
  let kept = given_up.map_err(|e| match e {
    SealError::NoKey => {
      PUT_AWAY.failed(&key, SyncError::WaitsForPassword);
      SyncError::WaitsForPassword
    }
    e => not_kept(profile, seal_error(e)),
  })?;
  PUT_AWAY.succeeded(&key);
  if kept {
    super::conflicts::note_profile_conflict(profile, "remote", KeptAt::ThisComputer);
  }
  Ok(())
}

impl SyncEngine {
  /// Puts the server's copy away before this device's replaces it.
  #[allow(clippy::too_many_arguments)]
  pub(super) async fn keep_remote_copy(
    &self,
    profile: &BrowserProfile,
    profile_dir: &Path,
    local: &SyncManifest,
    remote: &SyncManifest,
    encryption_key: Option<&[u8; 32]>,
    key_prefix: &str,
    cancel_flag: &Arc<AtomicBool>,
  ) -> SyncResult<KeptAt> {
    if !self.read_only {
      match self.create_restore_point(profile, "auto", None).await {
        Ok(_) => return Ok(KeptAt::Server),
        Err(SyncError::Cancelled) => return Err(SyncError::Cancelled),
        // Servers from before restore points answer 404.
        Err(e) => log::warn!(
          "No restore point of the server's copy, kept here instead profile={} err=\"{e}\"",
          profile.id
        ),
      }
    }

    let gathered =
      tempfile::tempdir_in(crate::local_backups::ready_root().map_err(|e| not_kept(profile, e))?)
        .map_err(|e| not_kept(profile, e))?;
    let target = gathered.path().join(profile.id.to_string());
    fs::create_dir_all(&target).map_err(|e| not_kept(profile, e))?;

    let (same, other) = shared_and_changed(local, remote);
    let (from, to) = (profile_dir.to_path_buf(), target.clone());
    tokio::task::spawn_blocking(move || copy_files(&from, &to, &same))
      .await
      .map_err(|e| not_kept(profile, e))?
      .map_err(|e| not_kept(profile, e))?;
    let pulled = self
      .download_profile_files(
        &profile.id.to_string(),
        &profile.name,
        &target,
        &other,
        encryption_key,
        key_prefix,
        cancel_flag,
      )
      .await
      .map_err(|e| match e {
        SyncError::Cancelled => SyncError::Cancelled,
        e => not_kept(profile, e),
      })?;
    super::incoming::apply(&target, &pulled.staged, &[]).map_err(|e| not_kept(profile, e))?;

    crate::local_backups::keep_copy(gathered.path().to_path_buf(), profile.clone())
      .await
      .map(|()| KeptAt::ThisComputer)
      .map_err(|e| not_kept(profile, e))
  }
}

/// The remote copy's files this device holds with the same content, and the
/// ones only the server has.
fn shared_and_changed(
  local: &SyncManifest,
  remote: &SyncManifest,
) -> (Vec<String>, Vec<ManifestFileEntry>) {
  let here: std::collections::HashSet<(&str, &str)> = local
    .files
    .iter()
    .map(|f| (f.path.as_str(), f.hash.as_str()))
    .collect();
  let (same, other): (Vec<_>, Vec<_>) = remote
    .files
    .iter()
    .cloned()
    .partition(|f| here.contains(&(f.path.as_str(), f.hash.as_str())));
  (same.into_iter().map(|f| f.path).collect(), other)
}

fn copy_files(from: &Path, to: &Path, paths: &[String]) -> io::Result<()> {
  for path in paths {
    let target = to.join(path);
    if let Some(parent) = target.parent() {
      fs::create_dir_all(parent)?;
    }
    fs::copy(from.join(path), target)?;
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  fn manifest(files: &[(&str, &str)]) -> SyncManifest {
    let mut manifest = SyncManifest::new("p".to_string(), Vec::new());
    manifest.files = files
      .iter()
      .map(|(path, hash)| ManifestFileEntry {
        path: path.to_string(),
        size: 1,
        mtime: 0,
        hash: hash.to_string(),
      })
      .collect();
    manifest
  }

  #[test]
  fn a_copy_is_put_away_once_however_often_the_sync_is_tried() {
    let dir = tempfile::TempDir::new().unwrap();
    let theirs = manifest(&[("profile/a", "1")]);
    assert!(!is_kept(dir.path(), &theirs));
    note_kept(dir.path(), &theirs);
    assert!(is_kept(dir.path(), &theirs));
    // The other device went on: that copy is not kept yet.
    assert!(!is_kept(dir.path(), &manifest(&[("profile/a", "2")])));
    settled(dir.path());
    assert!(!is_kept(dir.path(), &theirs));
  }

  #[test]
  fn only_what_differs_is_fetched_for_the_kept_copy() {
    let local = manifest(&[
      ("profile/a", "1"),
      ("profile/b", "2"),
      ("profile/mine", "3"),
    ]);
    let remote = manifest(&[
      ("profile/a", "1"),
      ("profile/b", "9"),
      ("profile/theirs", "4"),
    ]);
    let (same, other) = shared_and_changed(&local, &remote);
    assert_eq!(same, ["profile/a"]);
    let other: Vec<&str> = other.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(other, ["profile/b", "profile/theirs"]);
  }
}
