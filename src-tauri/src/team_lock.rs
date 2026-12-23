use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinHandle;

use crate::cloud_auth::AuthorizedError;
use crate::workspace::lock_request;

pub const LOCK_CHANGED_EVENT: &str = "profile-lock-changed";
pub const SHUTDOWN_RELEASE_TIMEOUT: Duration = Duration::from_secs(2);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
const RELEASE_RETRY_DELAYS: [Duration; 4] = [
  Duration::from_secs(1),
  Duration::from_secs(2),
  Duration::from_secs(4),
  Duration::from_secs(8),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileLockInfo {
  #[serde(rename = "profileId")]
  pub profile_id: String,
  #[serde(rename = "lockedBy")]
  pub locked_by: String,
  #[serde(rename = "lockedByEmail")]
  pub locked_by_email: String,
  #[serde(rename = "lockedAt")]
  pub locked_at: String,
  #[serde(rename = "expiresAt", default)]
  pub expires_at: Option<String>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct AcquireLockResponse {
  success: bool,
  #[serde(rename = "lockedBy")]
  locked_by: Option<String>,
  #[serde(rename = "lockedByEmail")]
  locked_by_email: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HeartbeatResponse {
  #[serde(default)]
  refreshed: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Renewal {
  Refreshed,
  Lost,
  Failed,
}

#[derive(Debug, PartialEq, Eq)]
enum ReleaseStep {
  Done,
  Retry,
  GiveUp,
}

fn renewal_outcome(status: u16, body: &str) -> Renewal {
  if !(200..300).contains(&status) {
    return Renewal::Failed;
  }
  match serde_json::from_str::<HeartbeatResponse>(body) {
    Ok(reply) if reply.refreshed => Renewal::Refreshed,
    Ok(_) => Renewal::Lost,
    Err(_) => Renewal::Failed,
  }
}

fn release_step(status: u16) -> ReleaseStep {
  match status {
    200..=299 | 404 => ReleaseStep::Done,
    408 | 500..=599 => ReleaseStep::Retry,
    _ => ReleaseStep::GiveUp,
  }
}

fn release_retry_delay(attempt: usize) -> Option<Duration> {
  RELEASE_RETRY_DELAYS.get(attempt).copied()
}

fn lock_signature(locks: &HashMap<String, ProfileLockInfo>) -> BTreeSet<(String, String)> {
  locks
    .values()
    .map(|lock| (lock.profile_id.clone(), lock.locked_by.clone()))
    .collect()
}

fn emit_lock_change(profile_id: Option<&str>, action: &str) {
  let _ = crate::events::emit(
    LOCK_CHANGED_EVENT,
    serde_json::json!({ "profileId": profile_id, "action": action }),
  );
}

/// The lock calls go to a joined Owl server or to the Donut cloud
/// (`workspace::lock_request`); both speak this protocol.
fn lock_path(profile_id: &str) -> String {
  format!("/{profile_id}")
}

/// The path that takes a lock. By `for=edit` and `for=restore` an Owl server's
/// journal tells an import into a stopped profile, and an earlier version
/// brought back, from opening it.
fn acquire_path(profile_id: &str) -> String {
  let path = lock_path(profile_id);
  match purpose_of(profile_id) {
    Some(purpose) => format!("{path}?for={purpose}"),
    None => path,
  }
}

/// The path that gives a lock back. `started=0` keeps a browser that did not
/// start from reading as opened and closed in the server's journal.
fn release_path(profile_id: &str, started: bool) -> String {
  let outcome = if started { "" } else { "?started=0" };
  format!("{}{outcome}", lock_path(profile_id))
}

async fn release_attempt(profile_id: &str, started: bool) -> Option<Duration> {
  let path = release_path(profile_id, started);
  match lock_request(reqwest::Method::DELETE, &path).await {
    Ok(response) => match release_step(response.status().as_u16()) {
      ReleaseStep::Done => None,
      ReleaseStep::Retry => Some(Duration::ZERO),
      ReleaseStep::GiveUp => {
        log::warn!(
          "Profile lock release refused profile={profile_id} status={}",
          response.status().as_u16()
        );
        None
      }
    },
    Err(AuthorizedError::SignedOut) => None,
    Err(AuthorizedError::RateLimited(wait)) => Some(wait),
    Err(AuthorizedError::Transport(e)) => {
      log::debug!("Profile lock release attempt failed profile={profile_id} err=\"{e}\"");
      Some(Duration::ZERO)
    }
  }
}

async fn release_with_retry(profile_id: String, started: bool, mut pending: Option<Duration>) {
  let mut attempt = 0;
  while let Some(wait) = pending {
    let Some(delay) = release_retry_delay(attempt) else {
      log::warn!("Profile lock release gave up after retries profile={profile_id}");
      return;
    };
    attempt += 1;
    tokio::time::sleep(delay.max(wait)).await;
    if PROFILE_LOCK.holds(&profile_id).await {
      return;
    }
    pending = release_attempt(&profile_id, started).await;
  }
}

pub struct ProfileLockManager {
  locks: RwLock<HashMap<String, ProfileLockInfo>>,
  held: RwLock<HashSet<String>>,
  heartbeat_handle: Mutex<Option<JoinHandle<()>>>,
  connected: Mutex<bool>,
  paused_until: std::sync::Mutex<Option<Instant>>,
}

pub static PROFILE_LOCK: std::sync::LazyLock<ProfileLockManager> =
  std::sync::LazyLock::new(ProfileLockManager::new);

// Keep backward compatibility alias
pub use PROFILE_LOCK as TEAM_LOCK;

impl ProfileLockManager {
  fn new() -> Self {
    Self {
      locks: RwLock::new(HashMap::new()),
      held: RwLock::new(HashSet::new()),
      heartbeat_handle: Mutex::new(None),
      connected: Mutex::new(false),
      paused_until: std::sync::Mutex::new(None),
    }
  }

  pub async fn connect(&self) {
    {
      let mut c = self.connected.lock().await;
      *c = true;
    }

    match self.fetch_locks().await {
      Ok(_) => log::info!("Profile lock manager connected"),
      Err(e) => log::warn!("Profile lock manager connected, initial lock fetch failed err=\"{e}\""),
    }

    self.start_heartbeat_loop().await;
  }

  pub async fn disconnect(&self) {
    log::info!("Profile lock manager disconnected");

    {
      let mut handle = self.heartbeat_handle.lock().await;
      if let Some(h) = handle.take() {
        h.abort();
      }
    }

    {
      let mut locks = self.locks.write().await;
      locks.clear();
    }

    self.held.write().await.clear();

    {
      let mut c = self.connected.lock().await;
      *c = false;
    }
  }

  pub async fn is_connected(&self) -> bool {
    *self.connected.lock().await
  }

  pub async fn holds(&self, profile_id: &str) -> bool {
    self.held.read().await.contains(profile_id)
  }

  async fn held_ids(&self) -> Vec<String> {
    self.held.read().await.iter().cloned().collect()
  }

  async fn forget(&self, profile_id: &str) {
    self.held.write().await.remove(profile_id);
    self.locks.write().await.remove(profile_id);
  }

  fn pause_for(&self, wait: Duration) {
    *self
      .paused_until
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now() + wait);
  }

  fn is_paused(&self) -> bool {
    self
      .paused_until
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .is_some_and(|until| Instant::now() < until)
  }

  fn note_failure(&self, error: &AuthorizedError) {
    if let AuthorizedError::RateLimited(wait) = error {
      self.pause_for(*wait);
    }
  }

  pub async fn acquire_lock(&self, profile_id: &str) -> Result<(), String> {
    let response = lock_request(reqwest::Method::POST, &acquire_path(profile_id))
      .await
      .map_err(|e| {
        self.note_failure(&e);
        log::warn!("Profile lock not acquired profile={profile_id} err=\"{e}\"");
        crate::backend_error("PROFILE_LOCK_UNAVAILABLE")
      })?;

    if !response.status().is_success() {
      let status = response.status();
      let body = response.text().await.unwrap_or_default();
      log::warn!(
        "Profile lock not acquired profile={profile_id} status={} err=\"{body}\"",
        status.as_u16()
      );
      return Err(crate::backend_error("PROFILE_LOCK_UNAVAILABLE"));
    }

    let result: AcquireLockResponse = response.json().await.map_err(|e| {
      log::warn!("Profile lock response unparsable profile={profile_id} err=\"{e}\"");
      crate::backend_error("PROFILE_LOCK_UNAVAILABLE")
    })?;

    if !result.success {
      return Err(lock_conflict_error(
        profile_id,
        result.locked_by.as_deref(),
        result.locked_by_email.as_deref(),
      ));
    }

    self.held.write().await.insert(profile_id.to_string());

    // Update local cache
    if let Some((holder_id, holder_name)) = crate::workspace::lock_holder().await {
      let mut locks = self.locks.write().await;
      locks.insert(
        profile_id.to_string(),
        ProfileLockInfo {
          profile_id: profile_id.to_string(),
          locked_by: holder_id,
          locked_by_email: holder_name,
          locked_at: chrono::Utc::now().to_rfc3339(),
          expires_at: None,
        },
      );
    }

    emit_lock_change(Some(profile_id), "acquired");

    Ok(())
  }

  /// `started` is false when the browser the lock was taken for did not start.
  pub async fn release_lock(&self, profile_id: &str, started: bool) {
    self.forget(profile_id).await;
    emit_lock_change(Some(profile_id), "released");

    let pending = release_attempt(profile_id, started).await;
    if pending.is_some() {
      let profile_id = profile_id.to_string();
      tauri::async_runtime::spawn(release_with_retry(profile_id, started, pending));
    }
  }

  pub async fn release_all_held_within(&self, limit: Duration) {
    let held: Vec<String> = self.held.write().await.drain().collect();
    if held.is_empty() {
      return;
    }
    {
      let mut locks = self.locks.write().await;
      for profile_id in &held {
        locks.remove(profile_id);
      }
    }
    for profile_id in &held {
      emit_lock_change(Some(profile_id), "released");
    }

    let releases = held.into_iter().map(|profile_id| async move {
      let pending = release_attempt(&profile_id, true).await;
      release_with_retry(profile_id, true, pending).await;
    });
    if tokio::time::timeout(limit, futures_util::future::join_all(releases))
      .await
      .is_err()
    {
      log::warn!(
        "Profile lock release timed out limit_ms={}",
        limit.as_millis()
      );
    }
  }

  pub async fn get_locks(&self) -> Vec<ProfileLockInfo> {
    let locks = self.locks.read().await;
    locks.values().cloned().collect()
  }

  pub async fn get_lock_status(&self, profile_id: &str) -> Option<ProfileLockInfo> {
    let locks = self.locks.read().await;
    locks.get(profile_id).cloned()
  }

  pub async fn is_locked_by_another(&self, profile_id: &str) -> bool {
    let locks = self.locks.read().await;
    if let Some(lock) = locks.get(profile_id) {
      if let Some((holder_id, _)) = crate::workspace::lock_holder().await {
        return lock.locked_by != holder_id;
      }
    }
    false
  }

  pub(crate) async fn fetch_locks(&self) -> Result<(), String> {
    let response = lock_request(reqwest::Method::GET, "").await.map_err(|e| {
      self.note_failure(&e);
      format!("Failed to fetch locks: {e}")
    })?;

    if !response.status().is_success() {
      return Err("Failed to fetch locks".to_string());
    }

    let lock_list: Vec<ProfileLockInfo> = response
      .json()
      .await
      .map_err(|e| format!("Failed to parse locks: {e}"))?;

    if self.replace_display_locks(lock_list).await {
      emit_lock_change(None, "refreshed");
    }

    Ok(())
  }

  async fn replace_display_locks(&self, lock_list: Vec<ProfileLockInfo>) -> bool {
    let mut locks = self.locks.write().await;
    let before = lock_signature(&locks);
    locks.clear();
    for lock in lock_list {
      locks.insert(lock.profile_id.clone(), lock);
    }
    lock_signature(&locks) != before
  }

  async fn renew(&self, profile_id: &str) -> Result<Renewal, AuthorizedError> {
    let path = format!("{}/heartbeat", lock_path(profile_id));
    let response = lock_request(reqwest::Method::POST, &path).await?;
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    Ok(renewal_outcome(status, &body))
  }

  async fn recover_lost_lock(&self, profile_id: &str) {
    if !self.holds(profile_id).await {
      return;
    }
    if crate::browser_runner::browser_is_running_for(profile_id) {
      log::warn!("Profile lock lost while running, taking it again profile={profile_id}");
      if let Err(e) = self.acquire_lock(profile_id).await {
        log::warn!("Profile lock not taken again profile={profile_id} err=\"{e}\"");
        self.forget(profile_id).await;
        emit_lock_change(Some(profile_id), "released");
      }
    } else {
      self.forget(profile_id).await;
      emit_lock_change(Some(profile_id), "released");
    }
  }

  async fn start_heartbeat_loop(&self) {
    let mut handle = self.heartbeat_handle.lock().await;
    if let Some(h) = handle.take() {
      h.abort();
    }

    let h = tokio::spawn(async move {
      loop {
        tokio::time::sleep(HEARTBEAT_INTERVAL).await;

        if !PROFILE_LOCK.is_connected().await {
          break;
        }

        if PROFILE_LOCK.is_paused() {
          continue;
        }

        // Send heartbeat for each held lock
        let held_locks = PROFILE_LOCK.held_ids().await;
        let mut signed_out = false;

        for profile_id in held_locks {
          match PROFILE_LOCK.renew(&profile_id).await {
            Ok(Renewal::Refreshed) => {}
            Ok(Renewal::Lost) => PROFILE_LOCK.recover_lost_lock(&profile_id).await,
            Ok(Renewal::Failed) => {
              log::debug!("Profile lock heartbeat not accepted profile={profile_id}");
            }
            Err(AuthorizedError::SignedOut) => {
              signed_out = true;
              break;
            }
            Err(e) => {
              PROFILE_LOCK.note_failure(&e);
              log::debug!("Profile lock heartbeat failed profile={profile_id} err=\"{e}\"");
              if PROFILE_LOCK.is_paused() {
                break;
              }
            }
          }
        }

        if signed_out || PROFILE_LOCK.is_paused() {
          continue;
        }

        // Refresh lock state from server
        if let Err(e) = PROFILE_LOCK.fetch_locks().await {
          log::debug!("Profile lock refresh failed err=\"{e}\"");
        }
      }
    });

    *handle = Some(h);
  }
}

/// Separator the cloud API puts between a user id and a non-desktop holder's
/// sub-identity. Must match the server's holder format exactly.
///
/// A remote VM session takes the lock under `<user id>:vm:<session id>` so it
/// contends with this desktop instead of silently sharing its lock. That makes
/// the holder string the one place a client can tell "a teammate has this open"
/// apart from "this is my own profile, running remotely" — two refusals that
/// need completely different words.
const VM_HOLDER_SEPARATOR: &str = ":vm:";

/// The `{"code":…}` for a lock this caller could not take.
pub(crate) fn lock_conflict_error(
  profile_id: &str,
  holder: Option<&str>,
  holder_email: Option<&str>,
) -> String {
  if holder.is_some_and(|id| id.contains(VM_HOLDER_SEPARATOR)) {
    // The user's own remote session. Saying "in use by you@example.com" here,
    // which is what the raw backend message did, reads as a bug.
    log::info!("Profile lock held by a remote session profile={profile_id}");
    return crate::backend_error("PROFILE_RUNNING_REMOTELY");
  }
  match holder_email {
    Some(email) if !email.is_empty() => serde_json::json!({
      "code": "PROFILE_LOCKED_BY_MEMBER",
      "params": { "email": email }
    })
    .to_string(),
    _ => crate::backend_error("PROFILE_LOCKED_ELSEWHERE"),
  }
}

/// Takes what a launch of a synced profile needs: the profile lock (one team
/// member at a time, on a joined Owl server or on the Donut cloud with a paid
/// subscription), then this device's sync lease (one device at a time,
/// `sync::lease`). A teammate's lock is checked first and is the one refusal
/// shown; a refused lease gives the lock back.
/// A download that was cut off while it changed the profile is finished first,
/// shared or not any more, or the launch is refused. So is one while the
/// profile goes back to an earlier version here.
/// Returns whether anything was taken, so a caller that unwinds a failed
/// launch releases only what it acquired. Releasing unconditionally would drop
/// a lock a REST handler up the stack still owns.
pub async fn acquire_team_lock_if_needed(
  profile: &crate::profile::BrowserProfile,
) -> Result<bool, String> {
  crate::sync::restore_points::refuse_restoring(&profile.id.to_string())?;
  crate::sync::finish_interrupted_download(&profile.id.to_string()).await?;
  crate::profile::password::refuse_unknown_seal(profile)?;
  if !profile.is_sync_enabled() {
    return Ok(false);
  }
  let locked = acquire_cloud_lock(profile).await?;
  match crate::sync::lease::acquire(profile, false).await {
    Ok(leased) => Ok(locked || leased),
    Err(e) => {
      if locked {
        PROFILE_LOCK
          .release_lock(&profile.id.to_string(), false)
          .await;
      }
      Err(e)
    }
  }
}

async fn acquire_cloud_lock(profile: &crate::profile::BrowserProfile) -> Result<bool, String> {
  // The lock lives on a joined Owl server or in the account: a signed-out
  // device that joined none has none to take.
  if !crate::workspace::locks_apply().await {
    return Ok(false);
  }

  // Ensure lock manager is connected
  if !PROFILE_LOCK.is_connected().await {
    PROFILE_LOCK.connect().await;
  }

  if PROFILE_LOCK
    .is_locked_by_another(&profile.id.to_string())
    .await
  {
    let held = PROFILE_LOCK.get_lock_status(&profile.id.to_string()).await;
    return Err(lock_conflict_error(
      &profile.id.to_string(),
      held.as_ref().map(|lock| lock.locked_by.as_str()),
      held.as_ref().map(|lock| lock.locked_by_email.as_str()),
    ));
  }

  PROFILE_LOCK
    .acquire_lock(&profile.id.to_string())
    .await
    .map(|()| true)
}

tokio::task_local! {
  /// The profile whose files the current task is writing, and what for
  /// (`while_editing`, `while_restoring`).
  static EDITING: (String, &'static str);
}

fn purpose_of(profile_id: &str) -> Option<&'static str> {
  EDITING
    .try_with(|(id, purpose)| (id == profile_id).then_some(*purpose))
    .ok()
    .flatten()
}

/// Runs `edit`, which writes into a stopped profile's files (a cookie or
/// storage import), under what a launch takes. The newest copy comes down
/// first, a device or teammate that runs the profile refuses the edit with
/// `PROFILE_LEASE_HELD` or `PROFILE_LOCKED_BY_MEMBER`, and a successful edit
/// is uploaded before the lease is freed. Another device that started from
/// the copy before the edit would revoke the imported session. A nested call
/// for the same profile runs under the outer one.
pub async fn while_editing<T, Fut>(
  profile: &crate::profile::BrowserProfile,
  edit: impl FnOnce() -> Fut,
) -> Result<T, String>
where
  Fut: std::future::Future<Output = Result<T, String>>,
{
  under_lock(profile, "edit", edit).await
}

/// `while_editing` for an earlier version that takes the place of the files.
pub async fn while_restoring<T, Fut>(
  profile: &crate::profile::BrowserProfile,
  restore: impl FnOnce() -> Fut,
) -> Result<T, String>
where
  Fut: std::future::Future<Output = Result<T, String>>,
{
  under_lock(profile, "restore", restore).await
}

async fn under_lock<T, Fut>(
  profile: &crate::profile::BrowserProfile,
  purpose: &'static str,
  edit: impl FnOnce() -> Fut,
) -> Result<T, String>
where
  Fut: std::future::Future<Output = Result<T, String>>,
{
  let profile_id = profile.id.to_string();
  if purpose_of(&profile_id).is_some() {
    return edit().await;
  }
  let editing = (profile_id.clone(), purpose);
  let taken = EDITING
    .scope(editing.clone(), acquire_team_lock_if_needed(profile))
    .await?;
  let result = EDITING.scope(editing, edit()).await;
  if result.is_ok() && profile.is_sync_enabled() {
    if let Some(scheduler) = crate::sync::get_global_scheduler() {
      scheduler.queue_profile_sync(profile_id).await;
    }
  }
  if taken {
    release_after_edit(profile).await;
  }
  result
}

/// A launch pressed during the edit took the lock and lease as well, and they
/// are its own from then on: it gives them back when it fails, its browser
/// when it stops.
async fn release_after_edit(profile: &crate::profile::BrowserProfile) {
  let profile_id = profile.id.to_string();
  if let Some(_launch) = crate::browser_runner::try_lock_profile_launch(&profile_id).await {
    release_unless_running(profile).await;
    return;
  }
  let profile = profile.clone();
  tauri::async_runtime::spawn(async move {
    let _launch = crate::browser_runner::lock_profile_launch(&profile_id).await;
    release_unless_running(&profile).await;
  });
}

async fn release_unless_running(profile: &crate::profile::BrowserProfile) {
  if !crate::browser_runner::browser_is_running_for(&profile.id.to_string()) {
    release_team_lock_if_needed(profile).await;
  }
}

/// Gives back what `acquire_team_lock_if_needed` took once the browser
/// stopped. The sync lease waits for the upload that follows.
pub async fn release_team_lock_if_needed(profile: &crate::profile::BrowserProfile) {
  release_held(profile, true).await;
}

/// The same after a launch whose browser did not start.
pub async fn release_after_failed_launch(profile: &crate::profile::BrowserProfile) {
  release_held(profile, false).await;
}

async fn release_held(profile: &crate::profile::BrowserProfile, started: bool) {
  let profile_id = profile.id.to_string();
  // A restore holds them until it is done, whoever else is.
  if crate::sync::restore_points::being_restored(&profile_id).is_some() {
    return;
  }
  crate::sync::lease::browser_stopped(&profile_id).await;
  if !PROFILE_LOCK.holds(&profile_id).await {
    return;
  }

  PROFILE_LOCK.release_lock(&profile_id, started).await;
}

// --- Tauri commands ---

#[tauri::command]
pub async fn get_team_locks() -> Result<Vec<ProfileLockInfo>, String> {
  Ok(PROFILE_LOCK.get_locks().await)
}

#[tauri::command]
pub async fn get_team_lock_status(profile_id: String) -> Result<Option<ProfileLockInfo>, String> {
  Ok(PROFILE_LOCK.get_lock_status(&profile_id).await)
}

/// What a "Release" of another session's lock may do.
#[derive(Debug, PartialEq, Eq)]
enum ForcedRelease {
  /// No lock is held any more, nothing to ask the server.
  Gone,
  Allowed,
  Refused,
}

/// The server's owner and the member holding a lock may drop it; the server
/// checks the same, this keeps the refusal coded and local.
fn forced_release(
  is_owner: bool,
  member_id: &str,
  held: Option<&ProfileLockInfo>,
  held_here: bool,
) -> ForcedRelease {
  match held {
    None => ForcedRelease::Gone,
    Some(_) if held_here => ForcedRelease::Refused,
    Some(lock) if is_owner || lock.locked_by == member_id => ForcedRelease::Allowed,
    Some(_) => ForcedRelease::Refused,
  }
}

/// Release a shared profile's lock that another session of an Owl server
/// still holds (its machine went away without letting go). Only for a joined
/// server: the Donut cloud's locks stay as they are.
#[tauri::command]
pub async fn release_team_lock(profile_id: String) -> Result<(), String> {
  let info =
    crate::workspace::current().ok_or_else(|| crate::backend_error("LOCK_RELEASE_NOT_ALLOWED"))?;
  if !PROFILE_LOCK.is_connected().await {
    PROFILE_LOCK.connect().await;
  }
  let held = PROFILE_LOCK.get_lock_status(&profile_id).await;
  let held_here = PROFILE_LOCK.holds(&profile_id).await;
  match forced_release(
    info.member.is_owner(),
    &info.member.id,
    held.as_ref(),
    held_here,
  ) {
    ForcedRelease::Refused => return Err(crate::backend_error("LOCK_RELEASE_NOT_ALLOWED")),
    ForcedRelease::Gone => {
      emit_lock_change(Some(&profile_id), "released");
      return Ok(());
    }
    ForcedRelease::Allowed => {}
  }

  let path = format!("{}?force=1", lock_path(&urlencoding::encode(&profile_id)));
  let response = lock_request(reqwest::Method::DELETE, &path)
    .await
    .map_err(|e| crate::coded_failure("LOCK_RELEASE_FAILED", e))?;
  let status = response.status();
  if status == reqwest::StatusCode::FORBIDDEN {
    return Err(crate::backend_error("LOCK_RELEASE_NOT_ALLOWED"));
  }
  // A 404 means it lapsed or was released meanwhile: the wish is met.
  if !status.is_success() && status != reqwest::StatusCode::NOT_FOUND {
    return Err(crate::coded_failure(
      "LOCK_RELEASE_FAILED",
      format!("HTTP {}", status.as_u16()),
    ));
  }
  log::info!("Profile lock released by force profile={profile_id}");
  PROFILE_LOCK.locks.write().await.remove(&profile_id);
  emit_lock_change(Some(&profile_id), "released");
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  /// The variable reaches the runtime a release waits on.
  struct Isolated {
    _data: tempfile::TempDir,
    _guard: crate::app_dirs::TestDirGuard,
  }

  impl Isolated {
    fn new() -> Self {
      let data = tempfile::TempDir::new().unwrap();
      std::env::set_var("DONUTBROWSER_DATA_DIR", data.path());
      let guard = crate::app_dirs::set_test_data_dir(data.path().to_path_buf());
      Self {
        _data: data,
        _guard: guard,
      }
    }
  }

  impl Drop for Isolated {
    fn drop(&mut self) {
      std::env::remove_var("DONUTBROWSER_DATA_DIR");
    }
  }

  #[tokio::test]
  #[serial_test::serial]
  async fn an_edit_that_ends_beside_a_launch_leaves_the_lock_to_it() {
    let _isolated = Isolated::new();
    let profile = |process_id: Option<u32>| crate::profile::BrowserProfile {
      id: uuid::Uuid::new_v4(),
      name: "edited".to_string(),
      browser: "camoufox".to_string(),
      process_id,
      ..Default::default()
    };
    let manager = crate::profile::ProfileManager::instance();

    let starting = profile(None);
    let id = starting.id.to_string();
    PROFILE_LOCK.held.write().await.insert(id.clone());
    let launch = crate::browser_runner::lock_profile_launch(&id).await;
    release_after_edit(&starting).await;
    assert!(PROFILE_LOCK.holds(&id).await, "the launch needs it");
    // It opened, and then the launch was over.
    manager
      .save_profile(&crate::profile::BrowserProfile {
        process_id: Some(std::process::id()),
        ..starting
      })
      .unwrap();
    drop(launch);
    // The release that waited for the launch has its turn before this one.
    drop(crate::browser_runner::lock_profile_launch(&id).await);
    assert!(PROFILE_LOCK.holds(&id).await, "its browser is open");
    PROFILE_LOCK.forget(&id).await;

    let open = profile(Some(std::process::id()));
    let id = open.id.to_string();
    manager.save_profile(&open).unwrap();
    PROFILE_LOCK.held.write().await.insert(id.clone());
    release_after_edit(&open).await;
    assert!(PROFILE_LOCK.holds(&id).await, "its browser is open");
    PROFILE_LOCK.forget(&id).await;
  }

  #[tokio::test]
  #[serial_test::serial]
  async fn a_lock_is_not_let_go_while_the_profile_goes_back() {
    let _isolated = Isolated::new();
    let profile = crate::profile::BrowserProfile {
      id: uuid::Uuid::new_v4(),
      ..Default::default()
    };
    let id = profile.id.to_string();
    PROFILE_LOCK.held.write().await.insert(id.clone());
    let restoring = crate::sync::restore_points::begin_for_test(&id).await;
    // A script's launch that was refused gives back what it did not take.
    release_team_lock_if_needed(&profile).await;
    assert!(PROFILE_LOCK.holds(&id).await);
    drop(restoring);
    PROFILE_LOCK.forget(&id).await;
  }

  #[tokio::test]
  async fn a_nested_edit_runs_under_the_outer_one() {
    let profile = crate::profile::BrowserProfile {
      id: uuid::Uuid::new_v4(),
      ..Default::default()
    };
    let written = while_editing(&profile, || async {
      while_editing(&profile, || async { Ok::<_, String>(7) }).await
    })
    .await;
    assert_eq!(written, Ok(7));
    let refused: Result<(), String> = while_editing(&profile, || async {
      Err("COOKIE_DB_UNAVAILABLE".to_string())
    })
    .await;
    assert_eq!(refused, Err("COOKIE_DB_UNAVAILABLE".to_string()));
  }

  #[tokio::test]
  async fn a_lock_says_when_it_is_not_taken_to_open_the_profile() {
    let profile = crate::profile::BrowserProfile {
      id: uuid::Uuid::new_v4(),
      ..Default::default()
    };
    let id = profile.id.to_string();
    let paths = || async { Ok::<_, String>((acquire_path(&id), acquire_path("p2"))) };
    assert_eq!(acquire_path(&id), format!("/{id}"));
    let import = while_editing(&profile, paths).await.unwrap();
    assert_eq!(import, (format!("/{id}?for=edit"), "/p2".to_string()));
    let restore = while_restoring(&profile, paths).await.unwrap();
    assert_eq!(restore, (format!("/{id}?for=restore"), "/p2".to_string()));
  }

  #[test]
  fn a_release_says_when_the_browser_did_not_start() {
    assert_eq!(release_path("p1", true), "/p1");
    assert_eq!(release_path("p1", false), "/p1?started=0");
  }

  #[test]
  fn a_users_own_remote_session_is_not_reported_as_a_teammate() {
    // The holder for a remote session is `<user id>:vm:<session id>` and it
    // carries the OWNER's email, so the previous message read "Profile is in use
    // by you@example.com" — the user's own address, about their own profile.
    let err = lock_conflict_error(
      "p1",
      Some("11111111-2222-3333-4444-555555555555:vm:run-remote:p1:abc"),
      Some("owner@example.com"),
    );
    assert_eq!(err, r#"{"code":"PROFILE_RUNNING_REMOTELY"}"#);
    assert!(!err.contains("owner@example.com"));
  }

  #[test]
  fn a_teammates_lock_names_them_through_a_translatable_code() {
    let err = lock_conflict_error("p1", Some("other-user-id"), Some("mate@example.com"));
    let json: serde_json::Value = serde_json::from_str(&err).expect("a code envelope");
    assert_eq!(json["code"], "PROFILE_LOCKED_BY_MEMBER");
    assert_eq!(json["params"]["email"], "mate@example.com");
  }

  #[test]
  fn only_the_owner_or_the_holder_may_force_a_lock_free() {
    let lock = server_lock("p1", "m1");
    assert_eq!(
      forced_release(false, "m2", None, false),
      ForcedRelease::Gone
    );
    assert_eq!(
      forced_release(false, "m2", Some(&lock), false),
      ForcedRelease::Refused
    );
    assert_eq!(
      forced_release(true, "m2", Some(&lock), false),
      ForcedRelease::Allowed
    );
    assert_eq!(
      forced_release(false, "m1", Some(&lock), false),
      ForcedRelease::Allowed
    );
    // A lock this very app holds is released by stopping the profile.
    assert_eq!(
      forced_release(true, "m1", Some(&lock), true),
      ForcedRelease::Refused
    );
  }

  fn server_lock(profile_id: &str, holder: &str) -> ProfileLockInfo {
    ProfileLockInfo {
      profile_id: profile_id.to_string(),
      locked_by: holder.to_string(),
      locked_by_email: "owner@example.com".to_string(),
      locked_at: "2026-09-27T00:00:00Z".to_string(),
      expires_at: None,
    }
  }

  #[tokio::test]
  async fn listing_the_server_locks_never_makes_them_renewal_targets() {
    let manager = ProfileLockManager::new();
    manager.held.write().await.insert("taken-here".to_string());

    let changed = manager
      .replace_display_locks(vec![
        server_lock("left-by-a-crash", "user-1"),
        server_lock("taken-here", "user-1"),
      ])
      .await;
    assert!(changed);
    assert_eq!(manager.held_ids().await, vec!["taken-here".to_string()]);
    assert_eq!(manager.get_locks().await.len(), 2);

    manager.replace_display_locks(vec![]).await;
    assert!(manager.get_locks().await.is_empty());
    assert!(manager.holds("taken-here").await);
    assert!(!manager.holds("left-by-a-crash").await);
  }

  #[tokio::test]
  async fn an_unchanged_listing_is_not_reported_as_a_change() {
    let manager = ProfileLockManager::new();
    assert!(
      manager
        .replace_display_locks(vec![server_lock("p1", "user-1")])
        .await
    );
    assert!(
      !manager
        .replace_display_locks(vec![server_lock("p1", "user-1")])
        .await
    );
    assert!(
      manager
        .replace_display_locks(vec![server_lock("p1", "user-2")])
        .await
    );
  }

  #[tokio::test]
  async fn disconnecting_forgets_every_lock_taken_here() {
    let manager = ProfileLockManager::new();
    manager.held.write().await.insert("p1".to_string());
    manager
      .replace_display_locks(vec![server_lock("p1", "user-1")])
      .await;
    manager.disconnect().await;
    assert!(manager.held_ids().await.is_empty());
    assert!(manager.get_locks().await.is_empty());
    assert!(!manager.is_connected().await);
  }

  #[tokio::test]
  async fn releasing_with_nothing_held_returns_at_once() {
    let manager = ProfileLockManager::new();
    let started = std::time::Instant::now();
    manager
      .release_all_held_within(SHUTDOWN_RELEASE_TIMEOUT)
      .await;
    assert!(started.elapsed() < Duration::from_millis(500));
  }

  #[test]
  fn a_renewal_that_did_not_refresh_means_the_lock_is_gone() {
    assert_eq!(
      renewal_outcome(201, r#"{"refreshed":true}"#),
      Renewal::Refreshed
    );
    assert_eq!(
      renewal_outcome(200, r#"{"refreshed":false}"#),
      Renewal::Lost
    );
    assert_eq!(renewal_outcome(201, "{}"), Renewal::Lost);
    assert_eq!(
      renewal_outcome(502, r#"{"refreshed":false}"#),
      Renewal::Failed
    );
    assert_eq!(renewal_outcome(200, "<html>"), Renewal::Failed);
  }

  #[test]
  fn a_release_is_retried_only_when_the_server_may_still_accept_it() {
    assert_eq!(release_step(200), ReleaseStep::Done);
    assert_eq!(release_step(404), ReleaseStep::Done);
    assert_eq!(release_step(500), ReleaseStep::Retry);
    assert_eq!(release_step(503), ReleaseStep::Retry);
    assert_eq!(release_step(408), ReleaseStep::Retry);
    assert_eq!(release_step(403), ReleaseStep::GiveUp);
    assert_eq!(release_step(400), ReleaseStep::GiveUp);
  }

  #[test]
  fn release_retries_back_off_and_then_stop() {
    let delays: Vec<Duration> = (0..).map_while(release_retry_delay).collect();
    assert_eq!(delays.len(), 4);
    assert!(delays.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(release_retry_delay(4), None);
  }

  #[test]
  fn the_frontend_listens_to_the_one_event_rust_emits() {
    let hook = include_str!("../../src/hooks/use-team-locks.ts");
    assert!(hook.contains(&format!("\"{LOCK_CHANGED_EVENT}\"")));
    assert!(!hook.contains("team-lock-acquired"));
    assert!(!hook.contains("team-lock-released"));
    let source = include_str!("team_lock.rs");
    let runtime = &source[..source.find("#[cfg(test)]").unwrap_or(source.len())];
    assert_eq!(runtime.matches("crate::events::emit(").count(), 1);
    assert_eq!(runtime.matches("LOCK_CHANGED_EVENT,").count(), 1);
  }

  #[test]
  fn releasing_depends_on_what_this_process_took_and_not_on_the_plan() {
    let source = include_str!("team_lock.rs");
    let release = source
      .split("async fn release_held(")
      .nth(1)
      .expect("release_held must exist");
    let body = &release[..release.find("\n}").unwrap_or(release.len())];
    assert!(body.contains("PROFILE_LOCK.holds("));
    assert!(!body.contains("has_active_paid_subscription"));
    assert!(!body.contains("is_sync_enabled"));
  }

  #[test]
  fn the_app_releases_what_it_holds_when_it_exits() {
    let lib = include_str!("lib.rs");
    let exit = lib
      .split("if let tauri::RunEvent::Exit = _event {")
      .nth(1)
      .expect("the exit handler must exist");
    let body = &exit[..exit.find("\n      }").unwrap_or(exit.len())];
    assert!(body.contains("release_all_held_within(team_lock::SHUTDOWN_RELEASE_TIMEOUT)"));
    assert_eq!(SHUTDOWN_RELEASE_TIMEOUT, Duration::from_secs(2));
  }

  #[test]
  fn a_lock_with_no_identifiable_holder_still_produces_a_code() {
    // Raw English here is what reaches a Russian user untranslated.
    for holder in [None, Some("")] {
      let err = lock_conflict_error("p1", holder, None);
      assert_eq!(err, r#"{"code":"PROFILE_LOCKED_ELSEWHERE"}"#);
    }
  }
}
