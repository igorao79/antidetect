//! Restore points: copies of a synced profile's files that the sync server
//! keeps beside the live ones. One is made a day after a sync that changed
//! something, and on demand; restoring one puts its files back and makes every
//! device take them.
//!
//! The copies are made inside the store (no byte travels through this
//! computer). The server keeps the newest three of each kind for everyone who
//! makes them, and for a week whatever a restore replaced or brought back.
//!
//! A restore runs under the profile's lock and lease, like a launch, and no
//! launch of the profile starts here meanwhile (`Restoring`). The manifest it
//! leaves on the server names the restore (`restored_at`), and a device that
//! has not taken it yet puts its own copy away and does
//! (`engine.rs::direction_since_sync`). A sync that began before it starts over
//! (`begun.rs`).

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::engine::{ProfileSyncOutcome, SyncEngine};
use super::manifest::{DiffBias, SyncManifest};
use super::types::{SyncError, SyncResult};
use crate::profile::{seal_salt, BrowserProfile, ProfileManager};

/// How long after one automatic restore point the next may be made.
const AUTO_EVERY_SECS: u64 = 24 * 60 * 60;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RestorePoint {
  pub id: String,
  pub created_at: String,
  /// `auto` (daily), `manual`, or `before`: what a restore replaced.
  pub kind: String,
  pub files: u64,
  pub bytes: u64,
  /// Files of two syncs were in it when it was made.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub incomplete: Option<bool>,
  /// Whether its files are sealed with a password; `None` when nobody can tell.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub needs_password: Option<bool>,
  /// Set when that is not the password the profile has now.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub other_password: Option<bool>,
}

/// The server's answer to a restore.
#[derive(Debug, Deserialize)]
pub struct PutBack {
  /// Whether it published the version's manifest as well.
  #[serde(default)]
  published: bool,
  /// What it kept of the files it replaced.
  before: Option<RestorePoint>,
}

/// The profiles that go back to an earlier version here right now, each with
/// that version.
static RESTORING: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

fn restoring() -> std::sync::MutexGuard<'static, BTreeMap<String, String>> {
  RESTORING
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The version a profile is being brought back to on this computer.
pub(crate) fn being_restored(profile_id: &str) -> Option<String> {
  restoring().get(profile_id).cloned()
}

/// Refuses what must not run beside a restore of the profile: a launch, or
/// another edit of its files.
pub(crate) fn refuse_restoring(profile_id: &str) -> Result<(), String> {
  match being_restored(profile_id) {
    Some(_) => Err(code("PROFILE_BEING_RESTORED")),
    None => Ok(()),
  }
}

/// Held while a profile's files are replaced: it keeps launches out, and with
/// them the browser.
struct Restoring {
  profile_id: String,
  _launch: tokio::sync::OwnedMutexGuard<()>,
}

impl Restoring {
  /// Refused while a launch or a stop is under way, or the browser runs.
  async fn begin(profile_id: &str, point: &str) -> Result<Self, String> {
    let launch = crate::browser_runner::try_lock_profile_launch(profile_id)
      .await
      .ok_or_else(|| code("PROFILE_RUNNING"))?;
    refuse_running(profile_id)?;
    restoring().insert(profile_id.to_string(), point.to_string());
    Ok(Self {
      profile_id: profile_id.to_string(),
      _launch: launch,
    })
  }
}

impl Drop for Restoring {
  fn drop(&mut self) {
    restoring().remove(&self.profile_id);
  }
}

/// When each profile last got an automatic restore point, kept on this
/// computer only.
static LAST_AUTO: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);

fn state_path() -> std::path::PathBuf {
  crate::app_dirs::data_dir().join("restore_points.json")
}

fn last_auto(profile_id: &str) -> u64 {
  let Ok(mut guard) = LAST_AUTO.lock() else {
    return 0;
  };
  let map = guard.get_or_insert_with(|| {
    std::fs::read_to_string(state_path())
      .ok()
      .and_then(|text| serde_json::from_str(&text).ok())
      .unwrap_or_default()
  });
  map.get(profile_id).copied().unwrap_or(0)
}

fn note_auto(profile_id: &str, at: u64) {
  let Ok(mut guard) = LAST_AUTO.lock() else {
    return;
  };
  let map = guard.get_or_insert_with(HashMap::new);
  map.insert(profile_id.to_string(), at);
  if let Ok(text) = serde_json::to_string(map) {
    let _ = std::fs::write(state_path(), text);
  }
}

/// Whether an automatic restore point is due for a profile last given one at
/// `last`, at `now`.
pub fn auto_due(last: u64, now: u64) -> bool {
  now.saturating_sub(last) >= AUTO_EVERY_SECS
}

/// When the newest automatic restore point among these was made; 0 when none.
/// An incomplete one is no version to go back to, so the day still needs one.
fn newest_auto(points: &[RestorePoint]) -> u64 {
  points
    .iter()
    .filter(|point| point.kind == "auto" && point.incomplete != Some(true))
    .filter_map(|point| chrono::DateTime::parse_from_rfc3339(&point.created_at).ok())
    .filter_map(|made| u64::try_from(made.timestamp()).ok())
    .max()
    .unwrap_or(0)
}

fn code(code: &str) -> String {
  crate::backend_error(code)
}

/// A sync failure as the code the app shows: the server's own code when it
/// sent one, `RESTORE_POINTS_UNSUPPORTED` for a server too old to know the
/// routes.
fn failure(profile_id: &str, error: SyncError) -> String {
  let text = error.to_string();
  if let Some(start) = text.find("{\"") {
    if let Ok(body) = serde_json::from_str::<serde_json::Value>(&text[start..]) {
      if let Some(found) = body
        .get("code")
        .or_else(|| body.pointer("/message/code"))
        .and_then(serde_json::Value::as_str)
      {
        return match found {
          "PROFILE_LEASE_HELD" => super::lease::held_error(profile_id, &body),
          "PROFILE_LOCKED_BY_MEMBER" => crate::team_lock::lock_conflict_error(
            profile_id,
            body["lockedBy"].as_str(),
            body["lockedByEmail"].as_str(),
          ),
          _ => code(found),
        };
      }
    }
  }
  if text.contains("(404") {
    return code("RESTORE_POINTS_UNSUPPORTED");
  }
  crate::backend_error_with_detail("RESTORE_POINT_FAILED", text)
}

fn refuse_running(profile_id: &str) -> Result<(), String> {
  if crate::browser_runner::browser_is_running_for(profile_id) {
    return Err(code("PROFILE_RUNNING"));
  }
  Ok(())
}

/// Whether the files of a point can be opened in the profile as it is now:
/// encrypted for sync like the profile, and under a password whose salt came
/// with them or is known here. Otherwise a restore would hand every device
/// files that nobody opens.
fn opens_here(manifest: &SyncManifest, encrypted: bool, knows_salt: bool) -> bool {
  let brings_salt = manifest
    .files
    .iter()
    .any(|file| file.path == seal_salt::FILE_NAME);
  let sealed = super::manifest::is_password_sealed(manifest);
  manifest.encrypted == encrypted && (!sealed || brings_salt || knows_salt)
}

/// How the server's part of a restore can fail.
#[derive(Debug)]
enum NotReplaced {
  /// It replaced nothing. The error to show.
  Refused(String),
  /// It may have begun, or even finished, before the answer was lost or it ran
  /// out of room.
  Unfinished(SyncError),
}

/// The next sync settles it: it takes the restored version, or puts this
/// computer's copy back where the server has none. What the profile had is
/// safe by now (`replace_and_keep`).
async fn unfinished(profile_id: &str, cause: impl std::fmt::Display) -> String {
  log::warn!("Restore not finished, a sync settles it profile={profile_id} err=\"{cause}\"");
  if let Some(scheduler) = super::get_global_scheduler() {
    scheduler.queue_profile_sync(profile_id.to_string()).await;
  }
  code("RESTORE_POINT_UNFINISHED")
}

impl SyncEngine {
  async fn profile_root(profile: &BrowserProfile) -> String {
    format!(
      "{}profiles/{}/",
      Self::get_team_key_prefix(profile).await,
      profile.id
    )
  }

  pub async fn list_restore_points(
    &self,
    profile: &BrowserProfile,
  ) -> SyncResult<Vec<RestorePoint>> {
    let root = Self::profile_root(profile).await;
    let points = self.client.snapshots_list(&root).await?;
    let key = Self::profile_encryption_key(profile).unwrap_or(None);
    let told = points
      .into_iter()
      .map(|point| self.tell_password(&root, key.as_ref(), point));
    Ok(futures_util::future::join_all(told).await)
  }

  /// A server that cannot read a version, or does not know the question,
  /// leaves it to the app whether the version needs a password.
  async fn tell_password(
    &self,
    root: &str,
    key: Option<&[u8; 32]>,
    point: RestorePoint,
  ) -> RestorePoint {
    if point.needs_password.is_some() {
      return point;
    }
    let read = self
      .download_manifest(&version_manifest(root, &point.id), key)
      .await;
    match read {
      Ok(Some(manifest)) => RestorePoint {
        needs_password: Some(super::manifest::is_password_sealed(&manifest)),
        ..point
      },
      Ok(None) => point,
      Err(e) => {
        log::debug!("Restore point not read point={} err=\"{e}\"", point.id);
        point
      }
    }
  }

  /// `keep` is a point the new one must not push out. While the profile goes
  /// back to one, that one stays whatever is made.
  pub async fn create_restore_point(
    &self,
    profile: &BrowserProfile,
    kind: &str,
    keep: Option<&str>,
  ) -> SyncResult<RestorePoint> {
    let root = Self::profile_root(profile).await;
    let restored = being_restored(&profile.id.to_string());
    let point = self
      .client
      .snapshots_create(&root, kind, keep.or(restored.as_deref()))
      .await?;
    log::info!(
      "Restore point created profile={} kind={kind} files={} bytes={}",
      profile.id,
      point.files,
      point.bytes
    );
    Ok(point)
  }

  pub async fn delete_restore_point(&self, profile: &BrowserProfile, id: &str) -> SyncResult<()> {
    let root = Self::profile_root(profile).await;
    self.client.snapshots_delete(&root, id).await
  }

  /// Puts restore point `id` back in place of the profile's files, on the
  /// server and here. Runs under `team_lock::while_restoring` and `Restoring`:
  /// nobody else has the profile open, it does not start here, and this
  /// computer has its newest copy.
  async fn bring_back(
    &self,
    app_handle: &tauri::AppHandle,
    profile: &BrowserProfile,
    id: &str,
  ) -> Result<(), String> {
    let profile_id = profile.id.to_string();
    let uuid = profile.id;
    tokio::task::spawn_blocking(move || crate::profile::password::close_for_replacing(&uuid))
      .await
      .map_err(|e| crate::backend_error_with_detail("RESTORE_POINT_FAILED", e))??;
    // What only this computer has goes up first, so the version kept below
    // holds it.
    self
      .level_with_server(app_handle, profile)
      .await
      .map_err(|e| failure(&profile_id, e))?;
    // That sync can have brought another password along.
    let profile = &stored(&profile_id)?;
    let manifest = self.manifest_to_restore(profile, id).await?;
    let files = manifest.files.len();
    {
      let _no_sync = super::profile_sync_lock(&profile_id).lock_owned().await;
      self
        .keep_before_restore(profile, id)
        .await
        .map_err(|e| failure(&profile_id, e))?;
      self.replace_and_keep(profile, id, manifest).await?;
    }
    if let Err(e) = self.level_with_server(app_handle, profile).await {
      return Err(unfinished(&profile_id, e).await);
    }
    log::info!("Restore point restored profile={profile_id} point={id} files={files}");
    Ok(())
  }

  /// Has the server replace its files, and makes sure of what they were before
  /// any sync takes the version over the same files here: the server has them
  /// whole, or this computer puts them away. Where that fails they stay as
  /// they are, and each sync tries again before it takes anything.
  async fn replace_and_keep(
    &self,
    profile: &BrowserProfile,
    id: &str,
    manifest: SyncManifest,
  ) -> Result<(), String> {
    use super::conflict_copy::{forget_owed, keep_local_copy, owe_copy};
    let profile_id = profile.id.to_string();
    let profile_dir = crate::app_dirs::profiles_dir().join(&profile_id);
    owe_copy(&profile_dir)
      .map_err(|e| crate::backend_error_with_detail("RESTORE_POINT_FAILED", e))?;
    let cause = match self.replace_live_files(profile, id, manifest).await {
      Err(NotReplaced::Refused(refusal)) => {
        forget_owed(&profile_dir);
        return Err(refusal);
      }
      Ok(Some(before)) if before.incomplete != Some(true) => {
        forget_owed(&profile_dir);
        return Ok(());
      }
      Ok(_) => None,
      Err(NotReplaced::Unfinished(cause)) => Some(cause),
    };
    log::warn!(
      "Restore without a whole copy on the server, keeping this computer's profile={profile_id} answered={}",
      cause.is_none()
    );
    keep_local_copy(profile)
      .await
      .map_err(|e| crate::backend_error_with_detail("RESTORE_POINT_COPY_NOT_KEPT", e))?;
    forget_owed(&profile_dir);
    match cause {
      Some(cause) => Err(unfinished(&profile_id, cause).await),
      None => Ok(()),
    }
  }

  /// The server keeps what a restore replaces in the same step. One from
  /// before that has to be asked first.
  async fn keep_before_restore(&self, profile: &BrowserProfile, id: &str) -> SyncResult<()> {
    let live = format!("{}manifest.json", Self::profile_root(profile).await);
    let keeps_it_itself = self
      .client
      .presign_download(&live)
      .await?
      .last_restore
      .is_some();
    if !keeps_it_itself {
      self
        .create_restore_point(profile, "before", Some(id))
        .await?;
    }
    Ok(())
  }

  /// A sync that has to end with both sides holding the same copy.
  async fn level_with_server(
    &self,
    app_handle: &tauri::AppHandle,
    profile: &BrowserProfile,
  ) -> SyncResult<()> {
    match self
      .sync_profile_with_bias(app_handle, profile, DiffBias::Auto)
      .await?
    {
      ProfileSyncOutcome::Completed => Ok(()),
      ProfileSyncOutcome::Skipped(reason) => Err(SyncError::ConflictError(reason.to_string())),
    }
  }

  /// The manifest of a point this profile can go back to. Read before anything
  /// is replaced.
  async fn manifest_to_restore(
    &self,
    profile: &BrowserProfile,
    id: &str,
  ) -> Result<SyncManifest, String> {
    let profile_id = profile.id.to_string();
    let key = Self::profile_encryption_key(profile).map_err(|e| failure(&profile_id, e))?;
    let root = Self::profile_root(profile).await;
    let manifest = match self
      .download_manifest(&version_manifest(&root, id), key.as_ref())
      .await
    {
      Ok(Some(manifest)) => manifest,
      Ok(None) => return Err(code("SNAPSHOT_NOT_FOUND")),
      Err(e @ (SyncError::InvalidData(_) | SyncError::SerializationError(_))) => {
        log::warn!("Restore point not readable profile={profile_id} point={id} err=\"{e}\"");
        return Err(code("RESTORE_POINT_OTHER_KEY"));
      }
      Err(e) => return Err(failure(&profile_id, e)),
    };
    let profile_dir = crate::app_dirs::profiles_dir().join(&profile_id);
    let salts = seal_salt::candidates(&profile_dir, profile.encryption_salt.as_deref());
    if !opens_here(&manifest, key.is_some(), !salts.is_empty()) {
      return Err(code("RESTORE_POINT_OTHER_KEY"));
    }
    if profile.password_protected && !super::manifest::is_password_sealed(&manifest) {
      // The server refuses it too, where it can read the version.
      crate::workspace::may_unshare(profile).map_err(|_| code("SNAPSHOT_TAKES_PASSWORD_OFF"))?;
    }
    Ok(manifest)
  }

  /// The server swaps the files and publishes the point's manifest as the
  /// newest copy. A manifest it cannot read, or an earlier server, leaves the
  /// second part to this app. Returns what the server kept of the files that
  /// were there.
  async fn replace_live_files(
    &self,
    profile: &BrowserProfile,
    id: &str,
    mut manifest: SyncManifest,
  ) -> Result<Option<RestorePoint>, NotReplaced> {
    let profile_id = profile.id.to_string();
    let root = Self::profile_root(profile).await;
    let lease = super::lease::token(&profile_id);
    let done = match self
      .client
      .snapshots_restore_files(&root, id, lease.as_deref())
      .await
    {
      Ok(done) => done,
      Err(e @ SyncError::AuthError(_)) => {
        return Err(NotReplaced::Refused(failure(&profile_id, e)));
      }
      Err(e) => return Err(NotReplaced::Unfinished(e)),
    };
    if done.published {
      return Ok(done.before);
    }
    let now = chrono::Utc::now();
    manifest.updated_at = now.to_rfc3339();
    manifest.restored_at = u64::try_from(now.timestamp_millis()).ok();
    let uploaded = async {
      let key = Self::profile_encryption_key(profile)?;
      let key_prefix = Self::get_team_key_prefix(profile).await;
      self
        .upload_manifest(&profile_id, &manifest, key.as_ref(), &key_prefix, None)
        .await
    };
    uploaded
      .await
      .map(|()| done.before)
      .map_err(NotReplaced::Unfinished)
  }

  /// After a sync that changed something, the day's automatic restore point,
  /// in the background.
  pub(super) fn maybe_auto_restore_point(&self, profile: &BrowserProfile) {
    if self.read_only || !profile.is_sync_enabled() {
      return;
    }
    let profile_id = profile.id.to_string();
    let now = crate::proxy_manager::now_secs();
    if !auto_due(last_auto(&profile_id), now) {
      return;
    }
    note_auto(&profile_id, now);
    let engine = self.clone();
    let profile = profile.clone();
    tauri::async_runtime::spawn(async move {
      // One a day for the profile, not for each computer: the server keeps
      // only the newest few, and a team would push its older days out.
      let root = Self::profile_root(&profile).await;
      let made = engine.client.snapshots_list(&root).await;
      let made = made.as_deref().map_or(0, newest_auto);
      if !auto_due(made, now) {
        note_auto(&profile.id.to_string(), made);
        return;
      }
      if let Err(e) = engine.create_restore_point(&profile, "auto", None).await {
        log::warn!(
          "Automatic restore point failed profile={} err=\"{e}\"",
          profile.id
        );
      }
    });
  }
}

fn version_manifest(profile_root: &str, id: &str) -> String {
  format!("snapshots/{profile_root}{id}/manifest.json")
}

fn stored(profile_id: &str) -> Result<BrowserProfile, String> {
  ProfileManager::instance()
    .list_profiles()
    .map_err(|e| crate::wrap_backend_error(e, "Failed to list profiles"))?
    .into_iter()
    .find(|p| p.id.to_string() == profile_id)
    .ok_or_else(|| code("PROFILE_NOT_FOUND"))
}

/// The profile, and an engine for it, when restore points can serve it.
async fn engine_for(
  app_handle: &tauri::AppHandle,
  profile_id: &str,
) -> Result<(SyncEngine, BrowserProfile), String> {
  let profile = stored(profile_id)?;
  if !profile.is_sync_enabled() {
    return Err(code("RESTORE_POINTS_NEED_SYNC"));
  }
  let engine = SyncEngine::create_from_settings(app_handle)
    .await
    .map_err(|_| code("RESTORE_POINTS_NEED_SYNC"))?;
  Ok((engine, profile))
}

#[tauri::command]
pub async fn list_restore_points(
  app_handle: tauri::AppHandle,
  profile_id: String,
) -> Result<Vec<RestorePoint>, String> {
  let (engine, profile) = engine_for(&app_handle, &profile_id).await?;
  engine
    .list_restore_points(&profile)
    .await
    .map_err(|e| failure(&profile_id, e))
}

/// Keeps the profile as it is now. What this computer has not sent yet goes
/// along, unless the profile cannot sync at the moment (its browser runs).
#[tauri::command]
pub async fn create_restore_point(
  app_handle: tauri::AppHandle,
  profile_id: String,
) -> Result<RestorePoint, String> {
  let (engine, profile) = engine_for(&app_handle, &profile_id).await?;
  engine
    .sync_profile_with_bias(&app_handle, &profile, DiffBias::Auto)
    .await
    .map_err(|e| failure(&profile_id, e))?;
  engine
    .create_restore_point(&profile, "manual", None)
    .await
    .map_err(|e| failure(&profile_id, e))
}

/// Only whoever may take the profile off the server deletes a version of it.
#[tauri::command]
pub async fn delete_restore_point(
  app_handle: tauri::AppHandle,
  profile_id: String,
  id: String,
) -> Result<(), String> {
  let (engine, profile) = engine_for(&app_handle, &profile_id).await?;
  crate::workspace::may_unshare(&profile)
    .map_err(|refusal| refusal.replace("WORKSPACE_PROFILE_NOT_YOURS", "RESTORE_POINT_NOT_YOURS"))?;
  engine
    .delete_restore_point(&profile, &id)
    .await
    .map_err(|e| failure(&profile_id, e))?;
  log::info!("Restore point deleted profile={profile_id}");
  Ok(())
}

/// A restore of the profile as long as what this returns is kept.
#[cfg(test)]
pub(crate) async fn begin_for_test(profile_id: &str) -> impl Sized {
  Restoring::begin(profile_id, "point").await.unwrap()
}

/// Restore `id` into a closed profile. The data it replaces is kept first, as
/// a restore point of its own, so a restore can itself be undone.
#[tauri::command]
pub async fn restore_restore_point(
  app_handle: tauri::AppHandle,
  profile_id: String,
  id: String,
) -> Result<(), String> {
  let (engine, profile) = engine_for(&app_handle, &profile_id).await?;
  refuse_running(&profile_id)?;
  crate::team_lock::while_restoring(&profile, || async {
    let _restoring = Restoring::begin(&profile_id, &id).await?;
    engine.bring_back(&app_handle, &profile, &id).await
  })
  .await
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::sync::manifest::ManifestFileEntry;

  #[test]
  fn an_automatic_point_is_made_once_a_day() {
    assert!(auto_due(0, AUTO_EVERY_SECS));
    assert!(!auto_due(1_000, 1_000 + AUTO_EVERY_SECS - 1));
    assert!(auto_due(1_000, 1_000 + AUTO_EVERY_SECS));
  }

  #[test]
  fn a_copy_another_member_made_today_counts() {
    let point = |kind: &str, created_at: &str| {
      serde_json::from_value::<RestorePoint>(serde_json::json!({
        "id": "p", "createdAt": created_at, "kind": kind, "files": 1, "bytes": 1,
      }))
      .unwrap()
    };
    assert_eq!(newest_auto(&[]), 0);
    let points = [
      point("manual", "1970-01-03T00:00:00.000Z"),
      point("auto", "1970-01-01T00:00:50.000Z"),
      point("auto", "1970-01-01T00:01:40.250Z"),
      point("auto", "not a date"),
    ];
    assert_eq!(newest_auto(&points), 100);

    let marked = |incomplete: bool| RestorePoint {
      incomplete: Some(incomplete),
      ..point("auto", "1970-01-01T00:03:20.000Z")
    };
    assert_eq!(newest_auto(&[points[1].clone(), marked(true)]), 50);
    assert_eq!(newest_auto(&[marked(true)]), 0);
    assert_eq!(newest_auto(&[points[1].clone(), marked(false)]), 200);
  }

  fn refusal(error: String) -> serde_json::Value {
    serde_json::from_str(&error).unwrap()
  }

  #[test]
  fn a_server_code_reaches_the_app_and_an_old_server_says_so() {
    let refused = SyncError::AuthError(
      "(400 Bad Request) {\"message\":{\"code\":\"SNAPSHOT_NOTHING_TO_KEEP\"},\"statusCode\":400}"
        .to_string(),
    );
    assert!(failure("p", refused).contains("SNAPSHOT_NOTHING_TO_KEEP"));
    let read_only =
      SyncError::AuthError("(403 Forbidden) {\"code\":\"TEAM_ROLE_READ_ONLY\"}".to_string());
    assert!(failure("p", read_only).contains("TEAM_ROLE_READ_ONLY"));
    let old = SyncError::AuthError("(404 Not Found) Cannot POST".to_string());
    assert!(failure("p", old).contains("RESTORE_POINTS_UNSUPPORTED"));
  }

  #[test]
  fn a_version_is_restored_only_where_its_files_open() {
    let version = |encrypted: bool, files: &[&str]| {
      let mut manifest = SyncManifest::new("p".to_string(), Vec::new());
      manifest.encrypted = encrypted;
      manifest.files = files
        .iter()
        .map(|path| ManifestFileEntry {
          path: path.to_string(),
          size: 1,
          mtime: 0,
          hash: "h".to_string(),
        })
        .collect();
      manifest
    };
    const MARKER: &str = "profile/.donut-pw-verify";
    let open = version(false, &["profile/cookies.sqlite"]);
    assert!(opens_here(&open, false, false));
    assert!(!opens_here(&open, true, true), "the profile is encrypted");
    assert!(!opens_here(&version(true, &["profile/a"]), false, true));
    assert!(opens_here(&version(true, &["profile/a"]), true, false));

    let sealed = version(false, &[MARKER, seal_salt::FILE_NAME]);
    assert!(opens_here(&sealed, false, false), "its salt comes along");
    let earlier_app = version(false, &[MARKER]);
    assert!(opens_here(&earlier_app, false, true));
    assert!(!opens_here(&earlier_app, false, false));
  }

  fn isolated() -> (tempfile::TempDir, crate::app_dirs::TestDirGuard) {
    let data = tempfile::TempDir::new().unwrap();
    let guard = crate::app_dirs::set_test_data_dir(data.path().to_path_buf());
    (data, guard)
  }

  #[tokio::test]
  async fn nothing_starts_or_lets_go_of_a_profile_that_goes_back() {
    let _data = isolated();
    let profile = BrowserProfile {
      id: uuid::Uuid::new_v4(),
      ..BrowserProfile::default()
    };
    let id = profile.id.to_string();
    let restoring = Restoring::begin(&id, "point").await.unwrap();
    assert_eq!(being_restored(&id).as_deref(), Some("point"));
    // A launch from the window or a script, and an import into its files.
    let refused = |answer: Result<(), String>| {
      assert_eq!(
        refusal(answer.unwrap_err())["code"],
        "PROFILE_BEING_RESTORED"
      );
    };
    refused(refuse_restoring(&id));
    refused(
      crate::team_lock::acquire_team_lock_if_needed(&profile)
        .await
        .map(|_| ()),
    );
    refused(crate::team_lock::while_editing(&profile, || async { Ok(()) }).await);
    // Or a password for files that are about to be others.
    let password = "correct horse".to_string();
    refused(crate::profile::password::set_profile_password(id.clone(), password).await);
    assert!(crate::browser_runner::try_lock_profile_launch(&id)
      .await
      .is_none());
    assert!(Restoring::begin(&id, "other").await.is_err());
    assert_eq!(being_restored(&id).as_deref(), Some("point"));

    drop(restoring);
    refuse_restoring(&id).unwrap();
    assert!(crate::browser_runner::try_lock_profile_launch(&id)
      .await
      .is_some());
  }

  #[tokio::test]
  async fn a_restore_waits_for_no_launch() {
    let _data = isolated();
    let id = uuid::Uuid::new_v4().to_string();
    let launch = crate::browser_runner::lock_profile_launch(&id).await;
    let refused = Restoring::begin(&id, "point").await.err().unwrap();
    assert_eq!(refusal(refused)["code"], "PROFILE_RUNNING");
    assert!(being_restored(&id).is_none());
    drop(launch);
    assert!(Restoring::begin(&id, "point").await.is_ok());
  }

  #[test]
  fn every_way_to_launch_asks_whether_the_profile_goes_back() {
    let source = include_str!("../browser_runner.rs");
    for launch in [
      "pub async fn launch_browser_profile_impl(",
      "pub async fn open_url_with_profile(",
    ] {
      let body = source.split(launch).nth(1).unwrap();
      let asks = body.find("refuse_restoring(").unwrap();
      let waits = body.find("lock_profile_launch(").unwrap();
      assert!(asks < waits, "{launch}");
    }
  }

  /// What the app sends to the server for a restore, and makes of the answer.
  mod replacing {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const POINT: &str = "20261223T101500Z-abcd";

    fn profile() -> BrowserProfile {
      BrowserProfile {
        id: uuid::Uuid::new_v4(),
        name: "restored".to_string(),
        ..BrowserProfile::default()
      }
    }

    /// The computer a version is brought back on, with the profile's files.
    struct Here {
      data: tempfile::TempDir,
      _guard: crate::app_dirs::TestDirGuard,
      profile: BrowserProfile,
    }

    impl Here {
      fn new() -> Self {
        let (data, guard) = isolated();
        let profile = profile();
        ProfileManager::instance().save_profile(&profile).unwrap();
        let here = Self {
          data,
          _guard: guard,
          profile,
        };
        std::fs::create_dir_all(here.dir().join("profile")).unwrap();
        std::fs::write(here.dir().join("profile/cookies.sqlite"), "logins").unwrap();
        here
      }

      fn dir(&self) -> std::path::PathBuf {
        crate::app_dirs::profiles_dir().join(self.profile.id.to_string())
      }

      async fn restore(&self, server: &MockServer) -> Result<(), String> {
        let manifest = SyncManifest {
          updated_at: "2026-01-01T00:00:00Z".to_string(),
          ..SyncManifest::new(self.profile.id.to_string(), Vec::new())
        };
        SyncEngine::new(server.uri(), "token".to_string())
          .replace_and_keep(&self.profile, POINT, manifest)
          .await
      }

      /// How many copies this computer put away, and whether it still owes one.
      fn kept(&self) -> (usize, bool) {
        let copies = std::fs::read_dir(self.data.path().join("local-backups"));
        let copies = copies.map_or(0, |entries| {
          entries
            .flatten()
            .filter(|entry| entry.path().join("profile.json").exists())
            .count()
        });
        (copies, crate::sync::conflict_copy::is_owed(&self.dir()))
      }
    }

    /// The point with what was there, as a server that keeps it answers.
    fn before(incomplete: Option<bool>) -> serde_json::Value {
      json!({
        "id": "20261223T101600Z-abcd",
        "createdAt": "2026-12-23T10:16:00.000Z",
        "kind": "before",
        "files": 1,
        "bytes": 6,
        "incomplete": incomplete,
      })
    }

    async fn answers(server: &MockServer, status: u16, body: serde_json::Value) {
      Mock::given(method("POST"))
        .and(path("/v1/objects/snapshots/restore-files"))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(server)
        .await;
    }

    /// Takes the manifest an app uploads itself.
    async fn takes_manifest(server: &MockServer, times: u64) {
      Mock::given(method("POST"))
        .and(path("/v1/objects/presign-upload"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
          "url": format!("{}/bucket/manifest", server.uri()),
          "expiresAt": "2099-01-01T00:00:00Z",
        })))
        .mount(server)
        .await;
      Mock::given(method("PUT"))
        .and(path("/bucket/manifest"))
        .respond_with(ResponseTemplate::new(200))
        .expect(times)
        .mount(server)
        .await;
    }

    #[tokio::test]
    async fn a_server_that_publishes_the_manifest_leaves_nothing_to_do() {
      let server = MockServer::start().await;
      takes_manifest(&server, 0).await;
      answers(
        &server,
        200,
        json!({ "restored": 1, "removed": 0, "published": true, "before": before(None) }),
      )
      .await;
      let here = Here::new();
      here.restore(&server).await.unwrap();
      assert_eq!(here.kept(), (0, false));
    }

    #[tokio::test]
    async fn files_the_server_does_not_have_whole_are_kept_here() {
      for before in [before(Some(true)), json!(null)] {
        let server = MockServer::start().await;
        answers(
          &server,
          200,
          json!({ "restored": 1, "removed": 0, "published": true, "before": before }),
        )
        .await;
        let here = Here::new();
        here.restore(&server).await.unwrap();
        assert_eq!(here.kept(), (1, false));
      }
    }

    #[tokio::test]
    async fn a_restore_ends_where_the_last_whole_copy_cannot_be_kept() {
      let mix = json!({ "restored": 1, "published": true, "before": before(Some(true)) });
      for (status, answer) in [(200, mix), (502, json!({}))] {
        let server = MockServer::start().await;
        answers(&server, status, answer).await;
        let here = Here::new();
        // No room for the copies.
        std::fs::write(here.data.path().join("local-backups"), "").unwrap();
        let ended = refusal(here.restore(&server).await.unwrap_err());
        assert_eq!(ended["code"], "RESTORE_POINT_COPY_NOT_KEPT");
        assert_eq!(here.kept(), (0, true), "the next sync tries again first");
      }
    }

    #[tokio::test]
    async fn an_earlier_server_gets_the_manifest_with_its_restore_named() {
      let server = MockServer::start().await;
      takes_manifest(&server, 1).await;
      answers(&server, 200, json!({ "restored": 1, "removed": 0 })).await;
      Here::new().restore(&server).await.unwrap();

      let requests = server.received_requests().await.unwrap();
      let sent = requests
        .iter()
        .find(|request| request.url.path() == "/bucket/manifest")
        .unwrap();
      let manifest: SyncManifest = serde_json::from_slice(&sent.body).unwrap();
      assert!(manifest.updated_at.as_str() > "2026-01-01T00:00:00Z");
      assert!(manifest.restored_at.is_some());
    }

    #[tokio::test]
    async fn a_profile_open_elsewhere_is_named_with_who_has_it() {
      let here = Here::new();
      let server = MockServer::start().await;
      answers(
        &server,
        409,
        json!({ "code": "PROFILE_LOCKED_BY_MEMBER", "lockedBy": "m1", "lockedByEmail": "Olga" }),
      )
      .await;
      assert_eq!(
        refusal(here.restore(&server).await.unwrap_err()),
        json!({ "code": "PROFILE_LOCKED_BY_MEMBER", "params": { "email": "Olga" } })
      );

      let server = MockServer::start().await;
      answers(
        &server,
        409,
        json!({
          "code": "PROFILE_LEASE_HELD",
          "holder": { "deviceId": "d1", "deviceName": "Mac" },
          "expiresAt": "2026-12-23T10:00:00Z",
          "sameAccount": true,
        }),
      )
      .await;
      let held = refusal(here.restore(&server).await.unwrap_err());
      assert_eq!(held["code"], "PROFILE_LEASE_HELD");
      assert_eq!(held["params"]["device"], "Mac");
      assert_eq!(held["params"]["profileId"], here.profile.id.to_string());
      assert_eq!(here.kept(), (0, false), "nothing was replaced");
    }

    #[tokio::test]
    async fn a_break_after_the_request_is_not_called_a_refusal() {
      let server = MockServer::start().await;
      answers(&server, 502, json!({})).await;
      let here = Here::new();
      let cut = refusal(here.restore(&server).await.unwrap_err());
      assert_eq!(cut["code"], "RESTORE_POINT_UNFINISHED");
      assert_eq!(here.kept(), (1, false), "nobody knows what the server has");
      // Files put back, the manifest not.
      let server = MockServer::start().await;
      answers(&server, 200, json!({ "restored": 1, "removed": 0 })).await;
      let cut = refusal(Here::new().restore(&server).await.unwrap_err());
      assert_eq!(cut["code"], "RESTORE_POINT_UNFINISHED");
    }

    /// Takes a new point of `kind`, asked to spare the one being restored.
    async fn takes_point(server: &MockServer, profile: &BrowserProfile, kind: &str, times: u64) {
      Mock::given(method("POST"))
        .and(path("/v1/objects/snapshots/create"))
        .and(body_json(json!({
          "profileRoot": format!("profiles/{}/", profile.id),
          "kind": kind,
          "keep": POINT,
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
          "id": "20261223T101600Z-abcd",
          "createdAt": "2026-12-23T10:16:00.000Z",
          "kind": kind,
          "files": 3,
          "bytes": 9,
        })))
        .expect(times)
        .mount(server)
        .await;
    }

    #[tokio::test]
    async fn only_an_earlier_server_is_asked_to_keep_what_is_replaced() {
      for (last_restore, asked) in [(None, 1), (Some(0), 0)] {
        let kept = profile();
        let server = MockServer::start().await;
        let mut link = json!({ "url": "http://127.0.0.1:9/", "expiresAt": "2099-01-01T00:00:00Z" });
        if let Some(last_restore) = last_restore {
          link["lastRestore"] = json!(last_restore);
        }
        Mock::given(method("POST"))
          .and(path("/v1/objects/presign-download"))
          .respond_with(ResponseTemplate::new(200).set_body_json(link))
          .mount(&server)
          .await;
        takes_point(&server, &kept, "before", asked).await;
        SyncEngine::new(server.uri(), "token".to_string())
          .keep_before_restore(&kept, POINT)
          .await
          .unwrap();
      }
    }

    #[tokio::test]
    async fn no_copy_made_during_a_restore_pushes_the_version_out() {
      let _data = isolated();
      let kept = profile();
      let server = MockServer::start().await;
      takes_point(&server, &kept, "auto", 1).await;
      let _restoring = Restoring::begin(&kept.id.to_string(), POINT).await.unwrap();
      // The daily copy, and the server's copy a sync puts away.
      SyncEngine::new(server.uri(), "token".to_string())
        .create_restore_point(&kept, "auto", None)
        .await
        .unwrap();
    }

    /// The server's copy of a version made with a password, or without one.
    async fn has_version(server: &MockServer, sealed: bool) {
      let mut version = SyncManifest::new("p".to_string(), Vec::new());
      let marker = if sealed {
        "profile/.donut-pw-verify"
      } else {
        "profile/cookies.sqlite"
      };
      version.files.push(ManifestFileEntry {
        path: marker.to_string(),
        size: 1,
        mtime: 0,
        hash: "h".to_string(),
      });
      for (at, answer) in [
        ("stat", json!({ "exists": true })),
        (
          "presign-download",
          json!({
            "url": format!("{}/bucket/version", server.uri()),
            "expiresAt": "2099-01-01T00:00:00Z",
          }),
        ),
      ] {
        Mock::given(method("POST"))
          .and(path(format!("/v1/objects/{at}")))
          .respond_with(ResponseTemplate::new(200).set_body_json(answer))
          .mount(server)
          .await;
      }
      Mock::given(method("GET"))
        .and(path("/bucket/version"))
        .respond_with(ResponseTemplate::new(200).set_body_json(version))
        .mount(server)
        .await;
    }

    #[tokio::test]
    async fn the_list_says_what_each_version_opens_with() {
      let server = MockServer::start().await;
      has_version(&server, true).await;
      let point = |id: &str| {
        json!({
          "id": id,
          "createdAt": "2026-12-23T10:16:00.000Z",
          "kind": "auto",
          "files": 3,
          "bytes": 9,
        })
      };
      let mut told = point("20261223T101600Z-abcd");
      told["needsPassword"] = json!(false);
      told["incomplete"] = json!(true);
      Mock::given(method("POST"))
        .and(path("/v1/objects/snapshots/list"))
        .respond_with(
          ResponseTemplate::new(200).set_body_json(json!({ "snapshots": [told, point(POINT)] })),
        )
        .mount(&server)
        .await;
      let listed = SyncEngine::new(server.uri(), "token".to_string())
        .list_restore_points(&profile())
        .await
        .unwrap();
      assert_eq!(listed[0].needs_password, Some(false), "as the server says");
      assert_eq!(listed[0].incomplete, Some(true));
      assert_eq!(
        listed[1].needs_password,
        Some(true),
        "read from the version"
      );
      assert_eq!(listed[1].incomplete, None);
    }

    #[tokio::test]
    async fn only_the_sharer_or_the_owner_takes_a_password_off() {
      let (data, _guard) = isolated();
      std::fs::write(
        data.path().join("workspace.json"),
        json!({
          "server": "https://owl.example.com",
          "name": "Team",
          "member": { "id": "me", "name": "Me", "role": "member" },
        })
        .to_string(),
      )
      .unwrap();
      let server = MockServer::start().await;
      has_version(&server, false).await;
      let engine = SyncEngine::new(server.uri(), "token".to_string());
      let shared = |by: &str, password_protected: bool| BrowserProfile {
        password_protected,
        sync_mode: crate::profile::types::SyncMode::Regular,
        shared_by: Some(crate::workspace::SharedBy {
          id: by.to_string(),
          name: by.to_string(),
        }),
        ..profile()
      };
      let theirs = shared("other", true);
      let refused = engine.manifest_to_restore(&theirs, POINT).await.err();
      assert_eq!(
        refusal(refused.unwrap())["code"],
        "SNAPSHOT_TAKES_PASSWORD_OFF"
      );
      for allowed in [shared("me", true), shared("other", false)] {
        engine.manifest_to_restore(&allowed, POINT).await.unwrap();
      }
    }
  }
}
