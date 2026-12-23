//! This device's side of a config record (proxy, group, VPN, extension,
//! extension group) while it syncs (fork).
//!
//! A transfer waits on the network, and the person may edit, delete or stop
//! sharing the same record meanwhile. The copy read before the transfer is
//! therefore never written back: an upload changes only when the record was
//! last synced, and a download gives way to an edit newer than what it brings.

use super::engine::SyncEngine;
use super::types::{SyncError, SyncResult};
use crate::extension_manager::EXTENSION_MANAGER;
use crate::group_manager::GROUP_MANAGER;
use crate::proxy_manager::PROXY_MANAGER;
use crate::vpn::VPN_STORAGE;
use std::sync::{Mutex, MutexGuard, PoisonError};

fn lock<T>(store: &Mutex<T>) -> MutexGuard<'_, T> {
  store.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a sync compares of the record as it is stored now.
pub(super) struct Stored {
  pub(super) name: String,
  pub(super) edited_at: u64,
  pub(super) last_sync: Option<u64>,
}

/// The stored record; `None` when there is none.
pub(super) fn stored(folder: &str, id: &str) -> Option<Stored> {
  let (name, edited_at, last_sync) = match folder {
    "proxies" => PROXY_MANAGER
      .get_stored_proxies()
      .into_iter()
      .find(|proxy| proxy.id == id)
      .map(|proxy| (proxy.name, proxy.updated_at.unwrap_or(0), proxy.last_sync))?,
    "groups" => lock(&GROUP_MANAGER)
      .get_all_groups()
      .ok()?
      .into_iter()
      .find(|group| group.id == id)
      .map(|group| (group.name, group.updated_at.unwrap_or(0), group.last_sync))?,
    "vpns" => lock(&VPN_STORAGE)
      .list_configs()
      .ok()?
      .into_iter()
      .find(|vpn| vpn.id == id)
      .map(|vpn| (vpn.name, vpn.updated_at.unwrap_or(0), vpn.last_sync))?,
    "extensions" => lock(&EXTENSION_MANAGER)
      .get_extension(id)
      .ok()
      .map(|ext| (ext.name, ext.updated_at, ext.last_sync))?,
    "extension_groups" => lock(&EXTENSION_MANAGER)
      .get_group(id)
      .ok()
      .map(|group| (group.name, group.updated_at, group.last_sync))?,
    _ => return None,
  };
  Some(Stored {
    name,
    edited_at,
    last_sync,
  })
}

/// When the stored record was last edited; `None` when there is none.
pub(super) fn edited_at(folder: &str, id: &str) -> Option<u64> {
  stored(folder, id).map(|record| record.edited_at)
}

/// The copy edited at `uploaded_edit` is on the server. An edit made since is
/// not, so it does not count as synced.
pub(super) fn note_uploaded(folder: &str, id: &str, uploaded_edit: u64) {
  if edited_at(folder, id) != Some(uploaded_edit) {
    return;
  }
  let synced_at = super::conflicts::synced_at(Some(uploaded_edit));
  if let Err(e) = set_last_sync(folder, id, synced_at) {
    log::warn!("Record last_sync not saved {folder}={id} err=\"{e}\"");
  }
}

fn set_last_sync(folder: &str, id: &str, now: u64) -> Result<(), String> {
  match folder {
    "proxies" => PROXY_MANAGER.note_proxy_synced(id, now),
    "groups" => {
      let manager = lock(&GROUP_MANAGER);
      let groups = manager.get_all_groups().map_err(|e| e.to_string())?;
      let Some(group) = groups.into_iter().find(|group| group.id == id) else {
        return Ok(());
      };
      manager
        .update_group_internal(&crate::group_manager::ProfileGroup {
          last_sync: Some(now),
          ..group
        })
        .map_err(|e| e.to_string())
    }
    "vpns" => {
      let storage = lock(&VPN_STORAGE);
      let configs = storage.list_configs().map_err(|e| e.to_string())?;
      let Some(vpn) = configs.into_iter().find(|vpn| vpn.id == id) else {
        return Ok(());
      };
      storage
        .update_sync_fields(id, vpn.sync_enabled, Some(now))
        .map_err(|e| e.to_string())
    }
    "extensions" => {
      let manager = lock(&EXTENSION_MANAGER);
      let ext = manager.get_extension(id).map_err(|e| e.to_string())?;
      manager
        .update_extension_internal(&crate::extension_manager::Extension {
          last_sync: Some(now),
          ..ext
        })
        .map_err(|e| e.to_string())
    }
    "extension_groups" => {
      let manager = lock(&EXTENSION_MANAGER);
      let group = manager.get_group(id).map_err(|e| e.to_string())?;
      manager
        .update_group_internal(&crate::extension_manager::ExtensionGroup {
          last_sync: Some(now),
          ..group
        })
        .map_err(|e| e.to_string())
    }
    _ => Ok(()),
  }
}

impl SyncEngine {
  /// Whether the record just downloaded from `<folder>/<id>.json` may be
  /// stored. `Ok(false)` when it was deleted or edited here while it came: that
  /// change has its own sync queued. An error when it is not that record: its
  /// id names what it replaces.
  pub(super) fn may_store(
    &self,
    folder: &str,
    id: &str,
    record_id: &str,
    remote_edit: u64,
  ) -> SyncResult<bool> {
    if record_id != id || !crate::app_dirs::is_plain_path_part(id) {
      return Err(SyncError::InvalidData(format!(
        "The record at {folder}/{id} names another id"
      )));
    }
    let edited_since = edited_at(folder, id).is_some_and(|local| local > remote_edit);
    let keeps_local =
      super::owed_deletes::owes(folder, id) || (edited_since && !self.is_read_only());
    if keeps_local {
      log::debug!("Download not stored, changed here meanwhile {folder}={id}");
    }
    Ok(!keeps_local)
  }
}
