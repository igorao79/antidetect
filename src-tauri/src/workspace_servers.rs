//! The Owl servers this app has joined (fork). One is active at a time, as
//! the sync engine has one server; the others wait in `workspaces.json` with
//! their member tokens sealed beside it, and the app switches between them
//! without a new invite.
//!
//! The sync engine syncs whatever has sync turned on to the active server, so
//! a switch parks what belongs to the server being left: every profile, proxy,
//! group, VPN, extension and extension group with sync on, and every template
//! and status, has it turned off
//! locally (no `updated_at` bump, nothing sent anywhere) and is listed in that
//! server's entry, and switching back turns it on again. Leaving a server for
//! good does the same and forgets the list, so its profiles stay on this
//! computer as local copies and never reach another server.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

use crate::profile::types::SyncMode;
use crate::profile::ProfileManager;
use crate::settings_manager::SettingsManager;
use crate::workspace::{WorkspaceInfo, WorkspaceMember};

const SAVED_FILE: &str = "workspaces.json";
const TOKENS_DIR: &str = "workspace-tokens";
const TOKEN_MAGIC: &[u8; 6] = b"OWLWS1";

/// What sync was turned off for when its server stopped being the active one.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Parked {
  #[serde(default)]
  pub profiles: Vec<(String, SyncMode)>,
  #[serde(default)]
  pub proxies: Vec<String>,
  #[serde(default)]
  pub groups: Vec<String>,
  #[serde(default)]
  pub vpns: Vec<String>,
  #[serde(default)]
  pub extensions: Vec<String>,
  #[serde(default)]
  pub extension_groups: Vec<String>,
  #[serde(default)]
  pub templates: Vec<String>,
  #[serde(default)]
  pub statuses: Vec<String>,
}

impl Parked {
  /// Whether anything is in both.
  fn shares_with(&self, other: &Parked) -> bool {
    fn common(a: &[String], b: &[String]) -> bool {
      a.iter().any(|id| b.contains(id))
    }
    self
      .profiles
      .iter()
      .any(|(id, _)| other.profiles.iter().any(|(theirs, _)| theirs == id))
      || common(&self.proxies, &other.proxies)
      || common(&self.groups, &other.groups)
      || common(&self.vpns, &other.vpns)
      || common(&self.extensions, &other.extensions)
      || common(&self.extension_groups, &other.extension_groups)
      || common(&self.templates, &other.templates)
      || common(&self.statuses, &other.statuses)
  }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedServer {
  info: WorkspaceInfo,
  #[serde(default)]
  parked: Parked,
}

/// A joined server as the Server page lists it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SavedWorkspace {
  pub server: String,
  pub name: String,
  pub member: WorkspaceMember,
  pub active: bool,
}

fn error(code: &str) -> String {
  crate::backend_error(code)
}

fn saved_path() -> PathBuf {
  crate::app_dirs::data_dir().join(SAVED_FILE)
}

fn token_path(server: &str) -> PathBuf {
  let digest = Sha256::digest(server.as_bytes());
  let name: String = digest[..12].iter().map(|b| format!("{b:02x}")).collect();
  crate::app_dirs::data_dir()
    .join(TOKENS_DIR)
    .join(format!("{name}.token"))
}

/// The joined servers. A list that is there but cannot be read is an error:
/// taken for an empty one, the next write would lose every other server and
/// what is parked for it.
fn read_saved() -> Result<Vec<SavedServer>, String> {
  let path = saved_path();
  let text = match std::fs::read_to_string(&path) {
    Ok(text) => text,
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
    Err(e) => {
      log::error!("The list of Owl servers cannot be read err=\"{e}\"");
      return Err(crate::backend_error_with_detail("INTERNAL_ERROR", e));
    }
  };
  match serde_json::from_str(&text) {
    Ok(saved) => Ok(saved),
    Err(e) => {
      // Kept beside it, and the list starts again from the server in use.
      let aside = path.with_extension(format!("corrupt-{}.json", crate::proxy_manager::now_secs()));
      log::error!(
        "The list of Owl servers is damaged, set aside file={} err=\"{e}\"",
        aside.display()
      );
      std::fs::rename(&path, &aside)
        .map_err(|e| crate::backend_error_with_detail("INTERNAL_ERROR", e))?;
      Ok(Vec::new())
    }
  }
}

fn write_saved(saved: &[SavedServer]) -> Result<(), String> {
  let path = saved_path();
  if let Some(parent) = path.parent() {
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
  }
  let text = serde_json::to_string_pretty(saved).map_err(|e| e.to_string())?;
  crate::app_dirs::write_owner_only(&path, text.as_bytes()).map_err(|e| e.to_string())
}

fn set_parked(server: &str, parked: Parked) -> Result<(), String> {
  let saved: Vec<SavedServer> = read_saved()?
    .into_iter()
    .map(|entry| {
      if entry.info.server == server {
        SavedServer {
          parked: parked.clone(),
          ..entry
        }
      } else {
        entry
      }
    })
    .collect();
  write_saved(&saved)
}

/// Keep the active server, and its token, in the list. Called after a join
/// and before anything reads the list, so an install that joined before the
/// list existed shows its server too.
pub async fn remember_active(app_handle: &tauri::AppHandle) -> Result<(), String> {
  let Some(info) = crate::workspace::current() else {
    return Ok(());
  };
  if let Some(token) = SettingsManager::instance()
    .get_sync_token(app_handle)
    .await
    .ok()
    .flatten()
  {
    crate::vault::seal(&token_path(&info.server), TOKEN_MAGIC, &token)?;
  }
  let mut saved = read_saved()?;
  match saved.iter_mut().find(|s| s.info.server == info.server) {
    Some(entry) => entry.info = info,
    None => saved.push(SavedServer {
      info,
      parked: Parked::default(),
    }),
  }
  write_saved(&saved)
}

/// A switch while a shared profile is open would hand its lock back while the
/// browser still writes to it, so it waits until those are closed.
pub(crate) fn refuse_while_shared_profiles_run() -> Result<(), String> {
  let running = ProfileManager::instance()
    .list_profiles()
    .unwrap_or_default()
    .into_iter()
    .any(|p| p.is_sync_enabled() && p.process_id.is_some());
  if running {
    return Err(error("WORKSPACE_PROFILES_RUNNING"));
  }
  Ok(())
}

/// Everything that syncs now.
fn synced_now() -> Parked {
  use crate::sync::config_entities::{all_local_ids, ConfigKind};
  let ids = |kind| {
    all_local_ids()
      .into_iter()
      .filter(|(k, _)| *k == kind)
      .map(|(_, id)| id)
      .collect()
  };
  Parked {
    profiles: ProfileManager::instance()
      .list_profiles()
      .unwrap_or_default()
      .into_iter()
      .filter(|p| p.is_sync_enabled())
      .map(|p| (p.id.to_string(), p.sync_mode))
      .collect(),
    proxies: crate::proxy_manager::PROXY_MANAGER
      .get_stored_proxies()
      .into_iter()
      .filter(|p| p.sync_enabled && !p.is_cloud_managed)
      .map(|p| p.id)
      .collect(),
    groups: crate::group_manager::GROUP_MANAGER
      .lock()
      .map(|manager| manager.get_all_groups().unwrap_or_default())
      .unwrap_or_default()
      .into_iter()
      .filter(|g| g.sync_enabled)
      .map(|g| g.id)
      .collect(),
    vpns: crate::vpn::VPN_STORAGE
      .lock()
      .map(|storage| storage.list_configs().unwrap_or_default())
      .unwrap_or_default()
      .into_iter()
      .filter(|v| v.sync_enabled)
      .map(|v| v.id)
      .collect(),
    extensions: crate::extension_manager::EXTENSION_MANAGER
      .lock()
      .map(|manager| manager.list_extensions().unwrap_or_default())
      .unwrap_or_default()
      .into_iter()
      .filter(|e| e.sync_enabled)
      .map(|e| e.id)
      .collect(),
    extension_groups: crate::extension_manager::EXTENSION_MANAGER
      .lock()
      .map(|manager| manager.list_groups().unwrap_or_default())
      .unwrap_or_default()
      .into_iter()
      .filter(|g| g.sync_enabled)
      .map(|g| g.id)
      .collect(),
    templates: ids(ConfigKind::Template),
    statuses: ids(ConfigKind::Status),
  }
}

/// Turn sync off locally for everything that has it on, and say what that was.
fn park_all() -> Parked {
  use crate::sync::config_entities::{part, ConfigKind};
  let mut parked = Parked {
    templates: part(ConfigKind::Template),
    statuses: part(ConfigKind::Status),
    ..Parked::default()
  };

  let profiles = ProfileManager::instance();
  for mut profile in profiles.list_profiles().unwrap_or_default() {
    if !profile.is_sync_enabled() {
      continue;
    }
    let id = profile.id.to_string();
    let mode = profile.sync_mode;
    profile.sync_mode = SyncMode::Disabled;
    match profiles.save_profile(&profile) {
      Ok(()) => parked.profiles.push((id, mode)),
      Err(e) => log::warn!("Could not park profile {id}: {e}"),
    }
  }

  let proxies = &crate::proxy_manager::PROXY_MANAGER;
  for proxy in proxies.get_stored_proxies() {
    if proxy.sync_enabled && !proxy.is_cloud_managed {
      match proxies.set_stored_proxy_sync_state(&proxy.id, false, proxy.last_sync) {
        Ok(_) => parked.proxies.push(proxy.id),
        Err(e) => log::warn!("Could not park proxy {}: {e}", proxy.id),
      }
    }
  }

  if let Ok(manager) = crate::group_manager::GROUP_MANAGER.lock() {
    for mut group in manager.get_all_groups().unwrap_or_default() {
      if group.sync_enabled {
        group.sync_enabled = false;
        if manager.update_group_internal(&group).is_ok() {
          parked.groups.push(group.id);
        }
      }
    }
  }

  if let Ok(storage) = crate::vpn::VPN_STORAGE.lock() {
    for config in storage.list_configs().unwrap_or_default() {
      if config.sync_enabled
        && storage
          .update_sync_fields(&config.id, false, config.last_sync)
          .is_ok()
      {
        parked.vpns.push(config.id);
      }
    }
  }

  if let Ok(manager) = crate::extension_manager::EXTENSION_MANAGER.lock() {
    for mut ext in manager.list_extensions().unwrap_or_default() {
      if ext.sync_enabled {
        ext.sync_enabled = false;
        if manager.update_extension_internal(&ext).is_ok() {
          parked.extensions.push(ext.id);
        }
      }
    }
    for mut group in manager.list_groups().unwrap_or_default() {
      if group.sync_enabled {
        group.sync_enabled = false;
        if manager.update_group_internal(&group).is_ok() {
          parked.extension_groups.push(group.id);
        }
      }
    }
  }

  parked
}

/// Turn sync back on for what a server's entry parked. Anything deleted
/// meanwhile is skipped.
fn unpark(parked: &Parked) {
  use crate::sync::config_entities::{rejoin, ConfigKind};
  rejoin(ConfigKind::Template, &parked.templates);
  rejoin(ConfigKind::Status, &parked.statuses);

  let profiles = ProfileManager::instance();
  let local = profiles.list_profiles().unwrap_or_default();
  for (id, mode) in &parked.profiles {
    if let Some(mut profile) = local.iter().find(|p| &p.id.to_string() == id).cloned() {
      profile.sync_mode = *mode;
      if let Err(e) = profiles.save_profile(&profile) {
        log::warn!("Could not unpark profile {id}: {e}");
      }
    }
  }

  let proxies = &crate::proxy_manager::PROXY_MANAGER;
  for proxy in proxies.get_stored_proxies() {
    if parked.proxies.contains(&proxy.id) {
      let _ = proxies.set_stored_proxy_sync_state(&proxy.id, true, proxy.last_sync);
    }
  }

  if let Ok(manager) = crate::group_manager::GROUP_MANAGER.lock() {
    for mut group in manager.get_all_groups().unwrap_or_default() {
      if parked.groups.contains(&group.id) {
        group.sync_enabled = true;
        let _ = manager.update_group_internal(&group);
      }
    }
  }

  if let Ok(storage) = crate::vpn::VPN_STORAGE.lock() {
    for config in storage.list_configs().unwrap_or_default() {
      if parked.vpns.contains(&config.id) {
        let _ = storage.update_sync_fields(&config.id, true, config.last_sync);
      }
    }
  }

  if let Ok(manager) = crate::extension_manager::EXTENSION_MANAGER.lock() {
    for mut ext in manager.list_extensions().unwrap_or_default() {
      if parked.extensions.contains(&ext.id) {
        ext.sync_enabled = true;
        let _ = manager.update_extension_internal(&ext);
      }
    }
    for mut group in manager.list_groups().unwrap_or_default() {
      if parked.extension_groups.contains(&group.id) {
        group.sync_enabled = true;
        let _ = manager.update_group_internal(&group);
      }
    }
  }
}

/// A switch the app was closed or killed in the middle of leaves entities
/// syncing with no server set, and the next server joined would get what
/// belongs to another. Called at startup, before anything syncs.
pub fn finish_interrupted_switch() {
  if crate::workspace::current().is_some() || crate::sync::is_sync_configured() {
    return;
  }
  let saved = match read_saved() {
    Ok(saved) => saved,
    Err(e) => {
      log::warn!("Interrupted server switch not checked err=\"{e}\"");
      return;
    }
  };
  let left_syncing = synced_now();
  let belongs_to_a_server = saved
    .iter()
    .any(|server| server.parked.shares_with(&left_syncing));
  if belongs_to_a_server {
    park_all();
    log::info!("Server switch cut short, its entities are parked again");
  }
}

fn emit_entity_changes() {
  for event in [
    "profiles-changed",
    "stored-proxies-changed",
    "groups-changed",
    "vpn-configs-changed",
    "extensions-changed",
    "profile-templates-changed",
    "profile-statuses-changed",
  ] {
    let _ = crate::events::emit(event, ());
  }
}

/// Stop syncing with the active server and park what belongs to it in its
/// entry. `forget` drops the entry and its token instead, leaving those as
/// local copies.
pub async fn deactivate(app_handle: &tauri::AppHandle, forget: bool) -> Result<(), String> {
  let Some(info) = crate::workspace::current() else {
    return Ok(());
  };
  refuse_while_shared_profiles_run()?;
  remember_active(app_handle).await?;
  // Written down before anything is parked: an app killed in between knows
  // what to turn on again when it returns to this server.
  set_parked(&info.server, synced_now())?;
  let token = crate::workspace::member_token(app_handle).await;
  crate::workspace::disconnect(app_handle).await?;

  // Read again: what the last transfers brought belongs to this server too.
  let parked = park_all();
  if forget {
    let saved: Vec<SavedServer> = read_saved()?
      .into_iter()
      .filter(|s| s.info.server != info.server)
      .collect();
    write_saved(&saved)?;
    let _ = std::fs::remove_file(token_path(&info.server));
    if let Some(token) = token {
      crate::workspace::end_membership(info, token);
    }
  } else {
    set_parked(&info.server, parked)?;
  }
  emit_entity_changes();
  Ok(())
}

#[tauri::command]
pub async fn list_saved_workspaces(
  app_handle: tauri::AppHandle,
) -> Result<Vec<SavedWorkspace>, String> {
  remember_active(&app_handle).await?;
  let active = crate::workspace::current().map(|i| i.server);
  Ok(
    read_saved()?
      .into_iter()
      .map(|s| SavedWorkspace {
        active: active.as_deref() == Some(s.info.server.as_str()),
        server: s.info.server,
        name: s.info.name,
        member: s.info.member,
      })
      .collect(),
  )
}

/// Make another joined server the active one.
#[tauri::command]
pub async fn switch_workspace(
  app_handle: tauri::AppHandle,
  server: String,
) -> Result<WorkspaceInfo, String> {
  if crate::workspace::current().is_some_and(|i| i.server == server) {
    return crate::workspace::current().ok_or_else(|| error("WORKSPACE_NOT_JOINED"));
  }
  let target = read_saved()?
    .into_iter()
    .find(|s| s.info.server == server)
    .ok_or_else(|| error("WORKSPACE_SAVED_NOT_FOUND"))?;
  let token = crate::vault::open(&token_path(&server), TOKEN_MAGIC)?
    .ok_or_else(|| error("WORKSPACE_SAVED_NOT_FOUND"))?;

  deactivate(&app_handle, false).await?;
  unpark(&target.parked);
  emit_entity_changes();

  if let Err(e) = crate::workspace::activate(&app_handle, target.info.clone(), &token).await {
    // Without the server its records stay parked, or the next one joined would
    // get them. The list kept for this server turns them on again.
    park_all();
    emit_entity_changes();
    return Err(e);
  }
  // Only now: a switch cut short before this is undone at the next start.
  set_parked(&server, Parked::default())?;
  log::info!("Switched to the Owl server {}", target.info.name);
  Ok(target.info)
}

/// Take a server that is not the active one off the list. Its profiles stay
/// on this computer as local copies.
#[tauri::command]
pub async fn forget_saved_workspace(server: String) -> Result<(), String> {
  if crate::workspace::current().is_some_and(|i| i.server == server) {
    return Err(error("WORKSPACE_SAVED_IS_ACTIVE"));
  }
  let (forgotten, saved): (Vec<SavedServer>, Vec<SavedServer>) = read_saved()?
    .into_iter()
    .partition(|s| s.info.server == server);
  write_saved(&saved)?;
  let token = crate::vault::open(&token_path(&server), TOKEN_MAGIC);
  let _ = std::fs::remove_file(token_path(&server));
  if let (Some(entry), Ok(Some(token))) = (forgotten.into_iter().next(), token) {
    crate::workspace::end_membership(entry.info, token);
  }
  let _ = crate::events::emit("workspace-changed", ());
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn each_server_has_its_own_token_file() {
    let a = token_path("https://owl.example.com");
    let b = token_path("https://other.example.com");
    assert_ne!(a, b);
    assert_eq!(a, token_path("https://owl.example.com"));
    assert!(a.file_name().unwrap().to_string_lossy().ends_with(".token"));
  }

  #[test]
  fn an_entry_written_before_parking_existed_still_reads() {
    let text = r#"[{"info":{"server":"https://a","name":"A","member":{"id":"m1","name":"Ivan","role":"owner"}}}]"#;
    let saved: Vec<SavedServer> = serde_json::from_str(text).unwrap();
    assert_eq!(saved[0].parked, Parked::default());
    let parked = Parked {
      profiles: vec![("p1".into(), SyncMode::Encrypted)],
      ..Parked::default()
    };
    let round: Parked = serde_json::from_str(&serde_json::to_string(&parked).unwrap()).unwrap();
    assert_eq!(round, parked);
  }

  fn saved_server(server: &str) -> SavedServer {
    serde_json::from_value(serde_json::json!({
      "info": { "server": server, "name": server,
        "member": { "id": "m1", "name": "Ivan", "role": "owner" } }
    }))
    .unwrap()
  }

  #[test]
  fn what_is_parked_for_one_server_leaves_the_others_alone() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    write_saved(&[saved_server("https://a"), saved_server("https://b")]).unwrap();
    let parked = Parked {
      templates: vec!["t1".into()],
      ..Parked::default()
    };
    set_parked("https://b", parked.clone()).unwrap();
    let saved = read_saved().unwrap();
    assert_eq!(saved[0].parked, Parked::default());
    assert_eq!(saved[1].parked, parked);
  }

  #[test]
  fn a_damaged_list_is_set_aside_and_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    std::fs::create_dir_all(saved_path().parent().unwrap()).unwrap();
    std::fs::write(saved_path(), "[{\"info\": cut").unwrap();
    assert!(read_saved().unwrap().is_empty());
    let aside: Vec<_> = std::fs::read_dir(saved_path().parent().unwrap())
      .unwrap()
      .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
      .filter(|name| name.contains("corrupt"))
      .collect();
    assert_eq!(aside.len(), 1, "{aside:?}");
  }

  #[test]
  fn a_cut_switch_is_known_by_what_still_syncs() {
    let parked = Parked {
      proxies: vec!["p".into()],
      ..Parked::default()
    };
    let syncing = Parked {
      proxies: vec!["other".into(), "p".into()],
      ..Parked::default()
    };
    assert!(parked.shares_with(&syncing));
    assert!(!parked.shares_with(&Parked::default()));
    assert!(!Parked::default().shares_with(&syncing));
  }
}
