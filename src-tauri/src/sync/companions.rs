//! What a profile takes along when its sync is turned on, and which of that
//! syncs already (fork).
//!
//! Its proxy, VPN, group, status and extensions follow it, and a syncing
//! profile uploads the first three whatever their own switch says. So a
//! profile that goes back to its server by itself may use nothing that server
//! is not to have (`workspace_servers::Homecoming`).
//!
//! A proxy, VPN, group, extension or extension group of another Owl server
//! never comes along: the profile syncs without it (`is_withheld`), and the
//! person who gave it to the profile is told. Its own switch shares it here on
//! purpose and takes it off the other server's list. Where this server has one
//! too, its newer copy still comes down, the local one never goes up over it,
//! and there is nothing to tell. Two servers then share the one local copy.

use super::config_entities;
use super::engine::SyncEngine;
use super::records;
use super::types::SyncResult;
use super::withdraw::brought_by;
use crate::extension_manager::EXTENSION_MANAGER;
use crate::group_manager::GROUP_MANAGER;
use crate::profile::BrowserProfile;
use crate::profile_statuses::ProfileStatus;
use crate::proxy_manager::PROXY_MANAGER;
use crate::vpn::VPN_STORAGE;
use std::sync::PoisonError;

const STATUSES: &str = "statuses";
const WITHHELD_EVENT: &str = "companions-withheld";

type Record = (&'static str, String);

/// The ids of what `profile` uses and syncs with.
pub(crate) fn synced(profile: &BrowserProfile) -> Vec<String> {
  with_switch(profile, true)
}

/// The ids of what `profile` uses and only this computer has.
pub(crate) fn kept_here(profile: &BrowserProfile) -> Vec<String> {
  with_switch(profile, false)
}

/// Whether the record is another Owl server's and nothing of it is sent to the
/// one in use, whatever names it. One that syncs here is this server's as well.
pub(crate) fn is_withheld(folder: &str, id: &str) -> bool {
  syncs(folder, id) == Some(false) && crate::workspace_servers::is_another_servers(folder, id)
}

/// What `profile` uses of another server's.
pub(crate) fn withheld(profile: &BrowserProfile) -> Vec<Record> {
  used_by(profile)
    .into_iter()
    .filter(|(folder, id)| is_withheld(folder, id))
    .collect()
}

/// What has to be shared before others get all that `profile` uses. The
/// extensions of a withheld group stay here with it. A status has no switch.
fn to_share(profile: &BrowserProfile) -> Vec<Record> {
  let withheld = withheld(profile);
  let without_group = withheld
    .iter()
    .any(|(folder, _)| *folder == "extension_groups");
  used_by(profile)
    .into_iter()
    .filter(|record| {
      let (folder, id) = record;
      let stays_with_group =
        without_group && *folder == "extensions" && syncs(folder, id) == Some(false);
      *folder != STATUSES && (stays_with_group || withheld.contains(record))
    })
    .collect()
}

impl SyncEngine {
  /// Whether the server's own copy of a withheld record replaces the local
  /// one. The caller uploads nothing, whichever is newer.
  pub(super) async fn updates_withheld(&self, folder: &str, id: &str) -> SyncResult<bool> {
    let Some(edited_there) = self.edited_there(folder, id).await? else {
      return Ok(false);
    };
    let Some(local) = records::stored(folder, id).filter(|local| local.edited_at < edited_there)
    else {
      return Ok(false);
    };
    super::conflicts::note_download(
      self.is_read_only(),
      entity(folder),
      id,
      Some(&local.name),
      local.edited_at,
      local.last_sync,
      edited_there,
    );
    Ok(true)
  }

  /// When the server's copy of the record was last edited. `None` when it has
  /// none, or a tombstone in its place.
  async fn edited_there(&self, folder: &str, id: &str) -> SyncResult<Option<u64>> {
    let key = format!("{folder}/{id}.json");
    let copy = self.client.stat(&key).await?;
    if !copy.exists {
      return Ok(None);
    }
    let tombstone = format!("tombstones/{folder}/{id}.json");
    if self.client.stat(&tombstone).await?.exists {
      return Ok(None);
    }
    Ok(Some(self.remote_updated_at(&copy, &key).await))
  }

  /// What the server's other members miss of what `profile` uses.
  pub(super) async fn missing_there(&self, profile: &BrowserProfile) -> SyncResult<Vec<Record>> {
    let mut missing = Vec::new();
    for (folder, id) in to_share(profile) {
      if self.edited_there(folder, &id).await?.is_none() {
        missing.push((folder, id));
      }
    }
    Ok(missing)
  }

  /// Tell the interface what the server does not get of `profile`, which this
  /// computer just sent there. An empty list ends an earlier notice; when the
  /// server does not answer, nothing is said either way.
  pub(super) async fn report_withheld(&self, profile: &BrowserProfile) {
    if crate::workspace::current().is_none() {
      return;
    }
    match self.missing_there(profile).await {
      Ok(records) => announce_withheld(profile, records),
      Err(e) => log::warn!(
        "Another server's records not looked up on this one profile={} err=\"{e}\"",
        profile.id
      ),
    }
  }
}

/// What the interface calls a record of this cloud folder.
fn entity(folder: &str) -> &str {
  match folder {
    "proxies" => "proxy",
    "vpns" => "vpn",
    "groups" => "group",
    "extensions" => "extension",
    "extension_groups" => "extension_group",
    _ => folder,
  }
}

fn announce_withheld(profile: &BrowserProfile, records: Vec<Record>) {
  if !records.is_empty() {
    let listed: Vec<String> = records
      .iter()
      .map(|(folder, id)| format!("{folder}={id}"))
      .collect();
    log::info!(
      "Another server's records kept off this one profile={} records=[{}]",
      profile.id,
      listed.join(" ")
    );
  }
  let records: Vec<serde_json::Value> = records
    .into_iter()
    .map(|(folder, id)| serde_json::json!({ "folder": folder, "id": id }))
    .collect();
  let _ = crate::events::emit(
    WITHHELD_EVENT,
    serde_json::json!({
      "profile_id": profile.id.to_string(),
      "profile_name": profile.name,
      "records": records,
    }),
  );
}

fn used_by(profile: &BrowserProfile) -> Vec<Record> {
  let status = profile.status_id.clone().map(|id| (STATUSES, id));
  brought_by(profile).into_iter().chain(status).collect()
}

fn with_switch(profile: &BrowserProfile, on: bool) -> Vec<String> {
  used_by(profile)
    .into_iter()
    .filter(|(folder, id)| syncs(folder, id) == Some(on))
    .map(|(_, id)| id)
    .collect()
}

/// Whether the record syncs. `None` when it is not here or never leaves this
/// computer.
fn syncs(folder: &str, id: &str) -> Option<bool> {
  match folder {
    "proxies" => PROXY_MANAGER
      .get_stored_proxies()
      .into_iter()
      .find(|proxy| proxy.id == id && !proxy.is_cloud_managed)
      .map(|proxy| proxy.sync_enabled),
    "vpns" => VPN_STORAGE
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .list_configs()
      .ok()?
      .into_iter()
      .find(|vpn| vpn.id == id)
      .map(|vpn| vpn.sync_enabled),
    "groups" => GROUP_MANAGER
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .get_all_groups()
      .ok()?
      .into_iter()
      .find(|group| group.id == id)
      .map(|group| group.sync_enabled),
    "extensions" => EXTENSION_MANAGER
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .get_extension(id)
      .ok()
      .filter(|extension| !extension.is_linked())
      .map(|extension| extension.sync_enabled),
    "extension_groups" => EXTENSION_MANAGER
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .get_group(id)
      .ok()
      .map(|group| group.sync_enabled),
    STATUSES => Some(config_entities::syncs::<ProfileStatus>(id)),
    _ => None,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::sync::{enable_extension_group_sync_if_needed, enable_group_sync_if_needed};
  use crate::workspace_servers::{list_joined, set_parked, take_from_others, Parked};

  const A: &str = "https://a.example";
  const B: &str = "https://b.example";

  fn isolated() -> (tempfile::TempDir, crate::app_dirs::TestDirGuard) {
    let dir = tempfile::tempdir().unwrap();
    let guard = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    (dir, guard)
  }

  fn use_server(server: &str) {
    crate::settings_manager::SettingsManager::instance()
      .save_sync_server_url(Some(server.to_string()))
      .unwrap();
  }

  fn group(name: &str, sync_enabled: bool) -> String {
    let group = crate::group_manager::ProfileGroup {
      id: uuid::Uuid::new_v4().to_string(),
      name: name.to_string(),
      bookmarks: Vec::new(),
      sync_enabled,
      last_sync: None,
      updated_at: None,
      extra: Default::default(),
    };
    let manager = GROUP_MANAGER.lock().unwrap_or_else(PoisonError::into_inner);
    manager.upsert_group_internal(&group).unwrap();
    group.id
  }

  fn extension() -> String {
    let id = uuid::Uuid::new_v4().to_string();
    let extension = serde_json::from_value(serde_json::json!({
      "id": id, "name": "Extension", "file_name": "extension.zip", "file_type": "zip",
      "browser_compatibility": ["firefox"], "created_at": 1, "updated_at": 1
    }))
    .unwrap();
    let manager = EXTENSION_MANAGER
      .lock()
      .unwrap_or_else(PoisonError::into_inner);
    manager.upsert_extension_internal(&extension).unwrap();
    id
  }

  fn extension_group(extensions: &[&String]) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    let group = serde_json::from_value(serde_json::json!({
      "id": id, "name": "Extensions", "extension_ids": extensions,
      "created_at": 1, "updated_at": 1
    }))
    .unwrap();
    let manager = EXTENSION_MANAGER
      .lock()
      .unwrap_or_else(PoisonError::into_inner);
    manager.upsert_group_internal(&group).unwrap();
    id
  }

  fn using(group_id: &str) -> BrowserProfile {
    BrowserProfile {
      id: uuid::Uuid::new_v4(),
      group_id: Some(group_id.to_string()),
      ..Default::default()
    }
  }

  #[test]
  fn what_a_profile_uses_is_told_apart_by_its_sync_switch() {
    let _dirs = isolated();
    let shared = group("Shared", true);
    assert_eq!(synced(&using(&shared)), vec![shared.clone()]);
    assert!(kept_here(&using(&shared)).is_empty());

    let private = group("Private", false);
    assert_eq!(kept_here(&using(&private)), vec![private.clone()]);
    assert!(synced(&using(&private)).is_empty());

    let gone = using("no-such-group");
    assert!(synced(&gone).is_empty() && kept_here(&gone).is_empty());
  }

  #[test]
  fn only_a_record_of_another_server_is_withheld() {
    let _dirs = isolated();
    use_server(A);
    list_joined(&[A, B]);
    let of_b = group("B's", false);
    let of_both = group("On both", true);
    let private = group("Private", false);
    let parked = Parked {
      groups: vec![of_b.clone(), of_both.clone()],
      ..Parked::default()
    };
    set_parked(B, parked).unwrap();

    assert_eq!(withheld(&using(&of_b)), [("groups", of_b.clone())]);
    assert!(withheld(&using(&of_both)).is_empty(), "it syncs here too");
    assert!(withheld(&using(&private)).is_empty(), "never shared");
    assert!(
      withheld(&using("a-colleague's")).is_empty(),
      "it is still to come from this server"
    );
    use_server(B);
    assert!(withheld(&using(&of_b)).is_empty(), "it is home");
  }

  #[test]
  fn a_record_this_computer_put_on_another_server_is_withheld_until_that_one_is_left() {
    let _dirs = isolated();
    list_joined(&[A, B]);
    let put_on_b = group("Put on B", false);
    use_server(B);
    super::super::shared_here::note_first_upload("groups", &put_on_b, None);
    use_server(A);
    assert!(is_withheld("groups", &put_on_b));
    list_joined(&[A]);
    assert!(!is_withheld("groups", &put_on_b));
  }

  #[tokio::test]
  async fn naming_a_record_of_another_server_does_not_share_it() {
    let _dirs = isolated();
    use_server(A);
    list_joined(&[A, B]);
    let of_b = group("B's", false);
    let (ext_of_b, private_ext) = (extension(), extension());
    let own_set = extension_group(&[&ext_of_b, &private_ext]);
    let in_set_of_b = extension();
    let set_of_b = extension_group(&[&in_set_of_b]);
    let parked = Parked {
      groups: vec![of_b.clone()],
      extensions: vec![ext_of_b.clone()],
      extension_groups: vec![set_of_b.clone()],
      ..Parked::default()
    };
    set_parked(B, parked).unwrap();

    enable_group_sync_if_needed(&of_b).await.unwrap();
    assert_eq!(syncs("groups", &of_b), Some(false));

    enable_extension_group_sync_if_needed(&own_set)
      .await
      .unwrap();
    assert_eq!(syncs("extension_groups", &own_set), Some(true));
    assert_eq!(syncs("extensions", &private_ext), Some(true));
    assert_eq!(syncs("extensions", &ext_of_b), Some(false));

    enable_extension_group_sync_if_needed(&set_of_b)
      .await
      .unwrap();
    assert_eq!(syncs("extension_groups", &set_of_b), Some(false));
    assert_eq!(syncs("extensions", &in_set_of_b), Some(false));
    let profile = BrowserProfile {
      extension_group_id: Some(set_of_b.clone()),
      ..Default::default()
    };
    assert_eq!(
      to_share(&profile),
      [("extension_groups", set_of_b), ("extensions", in_set_of_b)],
      "the set is of no use without what is in it"
    );

    // Its own switch.
    assert!(take_from_others("groups", &of_b).unwrap());
    enable_group_sync_if_needed(&of_b).await.unwrap();
    assert_eq!(syncs("groups", &of_b), Some(true));
  }
}
