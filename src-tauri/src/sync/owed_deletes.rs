//! Deletes of proxies, groups, VPNs, extensions, extension groups, templates
//! and statuses that the sync server has not heard of yet (fork).
//!
//! Such a delete was sent once, in the background. One that did not arrive
//! (offline, server down, the app quitting) left the record on the server, and
//! the next start downloaded it back: a deleted proxy returned with its
//! password. It is written down before it is sent now and settled later, the
//! way `pending_deletes` does it for profiles.

use super::engine::SyncEngine;
use crate::log_streak::KeyedStreak;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

const FILE_NAME: &str = "pending_entity_deletes.json";
/// The name `retries` knows a later settling pass under.
pub(super) const RETRY_KIND: &str = "owed_deletes";

static FILE_LOCK: Mutex<()> = Mutex::new(());
static DELETE: KeyedStreak = KeyedStreak::new(module_path!(), "Remote delete failed");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Owed {
  /// The cloud folder: `proxies`, `groups`, ...
  folder: String,
  id: String,
  /// Unix seconds, never before the deleted copy's own last edit: a device
  /// whose clock runs ahead may have stamped it. A cloud copy edited after
  /// this wins over the delete.
  deleted_at: u64,
  /// The server that owes it: another one never had this record.
  #[serde(default)]
  server: Option<String>,
}

fn lock() -> MutexGuard<'static, ()> {
  FILE_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn file() -> PathBuf {
  crate::app_dirs::data_dir().join(FILE_NAME)
}

/// The server this app syncs with now.
pub(super) fn server_in_use() -> Option<String> {
  crate::settings_manager::SettingsManager::instance()
    .load_settings()
    .ok()?
    .sync_server_url
}

fn read() -> Vec<Owed> {
  let content = match std::fs::read_to_string(file()) {
    Ok(content) => content,
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
    Err(e) => {
      log::warn!("Owed deletes unreadable file={FILE_NAME} err=\"{e}\"");
      return Vec::new();
    }
  };
  serde_json::from_str(&content).unwrap_or_else(|e| {
    log::warn!("Owed deletes unreadable, ignored file={FILE_NAME} err=\"{e}\"");
    Vec::new()
  })
}

fn write(entries: &[Owed]) {
  let result = if entries.is_empty() {
    match std::fs::remove_file(file()) {
      Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
      _ => Ok(()),
    }
  } else {
    serde_json::to_vec_pretty(entries)
      .map_err(std::io::Error::other)
      .and_then(|json| crate::app_dirs::write_owner_only(&file(), &json))
  };
  if let Err(e) = result {
    log::warn!("Owed deletes not written file={FILE_NAME} err=\"{e}\"");
  }
}

fn is(entry: &Owed, folder: &str, id: &str) -> bool {
  entry.folder == folder && entry.id == id
}

/// Owe the server in use a delete of `<folder>/<id>`, last edited at
/// `edited_at`.
pub(super) fn record(folder: &str, id: &str, edited_at: Option<u64>) {
  let server = server_in_use();
  let _guard = lock();
  let others = read().into_iter().filter(|entry| !is(entry, folder, id));
  let entries: Vec<Owed> = others
    .chain([Owed {
      folder: folder.to_string(),
      id: id.to_string(),
      deleted_at: crate::proxy_manager::now_secs().max(edited_at.unwrap_or(0)),
      server,
    }])
    .collect();
  write(&entries);
}

/// The delete arrived, or the entity is back.
pub fn forget(folder: &str, id: &str) {
  let _guard = lock();
  let entries = read();
  let kept: Vec<Owed> = entries
    .iter()
    .filter(|entry| !is(entry, folder, id))
    .cloned()
    .collect();
  if kept.len() != entries.len() {
    write(&kept);
  }
}

/// Whether this device deleted `<folder>/<id>` and the server may still hold it.
pub(super) fn owes(folder: &str, id: &str) -> bool {
  let _guard = lock();
  read().iter().any(|entry| is(entry, folder, id))
}

/// Delete the server's copy of `<folder>/<id>` in the background, now or as
/// soon as the server answers. `edited_at` is the deleted copy's last edit.
pub fn delete_remote(
  app_handle: &tauri::AppHandle,
  folder: &'static str,
  id: &str,
  edited_at: Option<u64>,
) -> tauri::async_runtime::JoinHandle<()> {
  let configured = crate::sync::is_sync_configured();
  let server = server_in_use();
  if configured {
    record(folder, id, edited_at);
  }
  let app_handle = app_handle.clone();
  let id = id.to_string();
  tauri::async_runtime::spawn(async move {
    if !configured {
      return;
    }
    match SyncEngine::create_from_settings(&app_handle).await {
      // The app moved to another server meanwhile: the one that had the
      // record is told on the return to it.
      Ok(_) if server_in_use() != server => {}
      Ok(engine) => send(&engine, folder, &id).await,
      Err(e) => {
        super::retries::failed(RETRY_KIND, "", Instant::now());
        log::warn!("Remote delete postponed: no sync engine {folder}={id} err=\"{e}\"");
      }
    }
  })
}

async fn send(engine: &SyncEngine, folder: &str, id: &str) {
  let key = format!("{folder}={id}");
  match engine.delete_entity(folder, id).await {
    Ok(()) => {
      forget(folder, id);
      DELETE.succeeded(&key);
    }
    Err(e) => {
      super::retries::failed(RETRY_KIND, "", Instant::now());
      DELETE.failed(&key, e);
    }
  }
}

/// Send what is still owed to the server in use. Called before anything is
/// downloaded from it.
pub(super) async fn settle(engine: &SyncEngine) {
  super::retries::settled(RETRY_KIND, "");
  let server = server_in_use();
  let owed: Vec<Owed> = {
    let _guard = lock();
    read()
      .into_iter()
      .filter(|entry| entry.server == server)
      .collect()
  };
  for entry in owed {
    let key = format!("{}/{}.json", entry.folder, entry.id);
    match engine.edited_since(&key, entry.deleted_at).await {
      Ok(true) => {
        log::info!("Owed delete dropped: cloud copy is newer key={key}");
        forget(&entry.folder, &entry.id);
      }
      Ok(false) => send(engine, &entry.folder, &entry.id).await,
      Err(e) => {
        super::retries::failed(RETRY_KIND, "", Instant::now());
        DELETE.failed(&format!("{}={}", entry.folder, entry.id), e);
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_delete_is_never_older_than_the_edit_it_removes() {
    let dir = tempfile::TempDir::new().unwrap();
    let _guard = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());

    let ahead = crate::proxy_manager::now_secs() + 3_600;
    record("proxies", "stamped-by-a-fast-clock", Some(ahead));
    record("proxies", "old", Some(5));
    let at = |id: &str| read().into_iter().find(|e| e.id == id).unwrap().deleted_at;
    assert_eq!(at("stamped-by-a-fast-clock"), ahead);
    assert!(at("old") > 5);
  }

  #[test]
  fn a_delete_is_owed_until_it_is_forgotten() {
    let dir = tempfile::TempDir::new().unwrap();
    let _guard = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());

    record("proxies", "a", None);
    record("proxies", "a", None);
    record("groups", "a", None);
    assert_eq!(read().len(), 2, "one record per entity");
    assert!(owes("proxies", "a"));
    assert!(!owes("vpns", "a"));

    forget("proxies", "a");
    assert!(!owes("proxies", "a"));
    assert!(owes("groups", "a"));

    forget("groups", "a");
    assert!(!file().exists(), "nothing owed leaves no file");
  }
}
