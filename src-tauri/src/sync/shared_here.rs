//! Which records on the Owl server came from this computer (fork).
//!
//! Members use each other's proxies, VPNs, groups and extensions, and those
//! carry no author. When this member stops sharing a profile, only what this
//! computer put on the server may leave it: a colleague's proxy used in that
//! profile stays. A record whose origin is unknown counts as a colleague's.

use super::owed_deletes::server_in_use;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

const FILE_NAME: &str = "shared_from_here.json";

static FILE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Shared {
  server: String,
  /// The cloud folder: `proxies`, `groups`, ...
  folder: String,
  id: String,
}

fn lock() -> MutexGuard<'static, ()> {
  FILE_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn file() -> PathBuf {
  crate::app_dirs::data_dir().join(FILE_NAME)
}

fn read() -> Vec<Shared> {
  let content = match std::fs::read(file()) {
    Ok(content) => content,
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
    Err(e) => {
      log::warn!("Shared records unreadable file={FILE_NAME} err=\"{e}\"");
      return Vec::new();
    }
  };
  serde_json::from_slice(&content).unwrap_or_else(|e| {
    log::warn!("Shared records unreadable, ignored file={FILE_NAME} err=\"{e}\"");
    Vec::new()
  })
}

fn write(entries: &[Shared]) {
  let written = serde_json::to_vec_pretty(entries)
    .map_err(std::io::Error::other)
    .and_then(|json| crate::app_dirs::write_owner_only(&file(), &json));
  if let Err(e) = written {
    log::warn!("Shared records not written file={FILE_NAME} err=\"{e}\"");
  }
}

fn of_server_in_use(folder: &str, id: &str) -> Option<Shared> {
  Some(Shared {
    server: server_in_use()?,
    folder: folder.to_string(),
    id: id.to_string(),
  })
}

/// `<folder>/<id>` was not on the server and this computer uploaded it.
/// `last_sync` is the record's own: one that synced before may be another
/// member's, uploaded again after the server lost it.
pub(super) fn note_first_upload(folder: &str, id: &str, last_sync: Option<u64>) {
  if last_sync.is_some() {
    return;
  }
  let Some(shared) = of_server_in_use(folder, id) else {
    return;
  };
  let _guard = lock();
  let entries = read();
  if entries.contains(&shared) {
    return;
  }
  let entries: Vec<Shared> = entries.into_iter().chain([shared]).collect();
  write(&entries);
}

/// Whether this computer put `<folder>/<id>` on the server in use.
pub(super) fn is_from_here(folder: &str, id: &str) -> bool {
  let Some(shared) = of_server_in_use(folder, id) else {
    return false;
  };
  let _guard = lock();
  read().contains(&shared)
}

/// The servers this computer put `<folder>/<id>` on.
pub(crate) fn servers_with(folder: &str, id: &str) -> Vec<String> {
  let _guard = lock();
  read()
    .into_iter()
    .filter(|shared| shared.folder == folder && shared.id == id)
    .map(|shared| shared.server)
    .collect()
}

/// The record left the server.
pub(super) fn forget(folder: &str, id: &str) {
  let Some(shared) = of_server_in_use(folder, id) else {
    return;
  };
  let _guard = lock();
  let entries = read();
  if entries.contains(&shared) {
    let kept: Vec<Shared> = entries.into_iter().filter(|e| *e != shared).collect();
    write(&kept);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn use_server(url: &str) {
    crate::settings_manager::SettingsManager::instance()
      .save_sync_server_url(Some(url.to_string()))
      .unwrap();
  }

  #[test]
  fn only_a_first_upload_from_here_counts_and_only_for_its_server() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    use_server("https://a.example");
    note_first_upload("proxies", "mine", None);
    note_first_upload("proxies", "came-from-a-colleague", Some(5));
    assert!(is_from_here("proxies", "mine"));
    assert!(!is_from_here("vpns", "mine"));
    assert!(!is_from_here("proxies", "came-from-a-colleague"));

    use_server("https://b.example");
    assert!(!is_from_here("proxies", "mine"));
    forget("proxies", "mine");

    use_server("https://a.example");
    assert!(is_from_here("proxies", "mine"), "b's list is its own");
    forget("proxies", "mine");
    assert!(!is_from_here("proxies", "mine"));
  }
}
