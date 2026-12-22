//! Cloud deletes of synced profiles that this device still owes.
//!
//! Deleting a synced profile removes it from the cloud in the background. A
//! delete that cannot reach the server (offline, server down) is recorded here
//! and retried by the next reconcile. Without the record, that reconcile finds
//! the profile still in the cloud and downloads it back.
//!
//! The running delete is kept as well, so a restore of the same profile can
//! wait for it. The server writes the tombstone only after it has removed every
//! file, and a tombstone that lands after the restore turned sync back on
//! erases the restored profile.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard};

const FILE_NAME: &str = "pending_profile_deletes.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingDelete {
  pub profile_id: String,
  /// Unix seconds. A cloud copy changed after this wins over the delete.
  pub deleted_at: u64,
  /// The server that owes it: another one never had this profile. Unset in
  /// records of earlier versions.
  #[serde(default)]
  pub server: Option<String>,
}

static FILE_LOCK: Mutex<()> = Mutex::new(());

static RUNNING: LazyLock<Mutex<HashMap<String, tauri::async_runtime::JoinHandle<()>>>> =
  LazyLock::new(Default::default);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
  mutex
    .lock()
    .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn file() -> PathBuf {
  crate::app_dirs::data_dir().join(FILE_NAME)
}

fn read() -> Vec<PendingDelete> {
  let Ok(content) = std::fs::read_to_string(file()) else {
    return Vec::new();
  };
  serde_json::from_str(&content).unwrap_or_else(|e| {
    log::warn!("Pending cloud deletes unreadable, ignored file={FILE_NAME} err=\"{e}\"");
    Vec::new()
  })
}

fn write(entries: &[PendingDelete]) {
  let path = file();
  if entries.is_empty() {
    if let Err(e) = std::fs::remove_file(&path) {
      if e.kind() != std::io::ErrorKind::NotFound {
        log::warn!("Pending cloud deletes not removed file={FILE_NAME} err=\"{e}\"");
      }
    }
    return;
  }
  let result = serde_json::to_vec_pretty(entries)
    .map_err(std::io::Error::other)
    .and_then(|json| {
      if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
      }
      let tmp = path.with_extension("json.tmp");
      std::fs::write(&tmp, json)?;
      std::fs::rename(&tmp, &path)
    });
  if let Err(e) = result {
    log::warn!("Pending cloud deletes not written file={FILE_NAME} err=\"{e}\"");
  }
}

/// What the server in use still owes.
pub fn list() -> Vec<PendingDelete> {
  let server = super::owed_deletes::server_in_use();
  let _guard = lock(&FILE_LOCK);
  read()
    .into_iter()
    .filter(|entry| entry.server.is_none() || entry.server == server)
    .collect()
}

/// Owe the cloud a delete of `profile_id`, replacing an older record.
pub fn record(profile_id: &str, deleted_at: u64) {
  let server = super::owed_deletes::server_in_use();
  let _guard = lock(&FILE_LOCK);
  let mut entries = read();
  entries.retain(|entry| entry.profile_id != profile_id);
  entries.push(PendingDelete {
    profile_id: profile_id.to_string(),
    deleted_at,
    server,
  });
  write(&entries);
}

/// The delete landed, or it no longer applies.
pub fn forget(profile_id: &str) {
  let _guard = lock(&FILE_LOCK);
  let mut entries = read();
  let before = entries.len();
  entries.retain(|entry| entry.profile_id != profile_id);
  if entries.len() != before {
    write(&entries);
  }
}

/// Keep the task running the cloud delete of `profile_id`.
pub fn track(profile_id: &str, handle: tauri::async_runtime::JoinHandle<()>) {
  let mut running = lock(&RUNNING);
  running.retain(|_, task| !task.inner().is_finished());
  running.insert(profile_id.to_string(), handle);
}

/// Wait for a cloud delete of `profile_id` started in this session to end.
pub async fn wait_for(profile_id: &str) {
  let handle = lock(&RUNNING).remove(profile_id);
  if let Some(handle) = handle {
    if let Err(e) = handle.await {
      log::warn!("Cloud profile delete task ended abnormally profile={profile_id} err=\"{e}\"");
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn records_replace_and_forget_by_profile() {
    let dir = tempfile::TempDir::new().unwrap();
    let _guard = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());

    assert!(list().is_empty());
    record("a", 10);
    record("b", 20);
    record("a", 30);
    let owed: Vec<(String, u64)> = list()
      .into_iter()
      .map(|entry| (entry.profile_id, entry.deleted_at))
      .collect();
    assert_eq!(owed, [("b".to_string(), 20), ("a".to_string(), 30)]);

    forget("missing");
    forget("b");
    assert_eq!(list().len(), 1);
    forget("a");
    assert!(list().is_empty());
    assert!(!file().exists(), "an empty record leaves no file behind");
  }

  #[test]
  fn a_delete_waits_for_the_server_that_owes_it() {
    let dir = tempfile::TempDir::new().unwrap();
    let _guard = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());

    let entry = |id: &str, server: Option<&str>| PendingDelete {
      profile_id: id.to_string(),
      deleted_at: 1,
      server: server.map(str::to_string),
    };
    write(&[
      entry("of-another", Some("https://another.test")),
      entry("of-an-earlier-version", None),
    ]);
    let owed: Vec<String> = list().into_iter().map(|e| e.profile_id).collect();
    assert_eq!(owed, ["of-an-earlier-version"]);
    forget("of-an-earlier-version");
    assert_eq!(read().len(), 1, "the other server is still owed its delete");
  }

  #[tokio::test]
  async fn wait_for_returns_once_the_delete_has_ended() {
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = done.clone();
    let handle = tauri::async_runtime::spawn(async move {
      let _ = rx.await;
      flag.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    track("waited-profile", handle);
    tx.send(()).unwrap();
    wait_for("waited-profile").await;
    assert!(done.load(std::sync::atomic::Ordering::SeqCst));
    // A second wait finds nothing and returns at once.
    wait_for("waited-profile").await;
  }
}
