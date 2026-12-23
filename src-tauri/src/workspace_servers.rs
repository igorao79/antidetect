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
//!
//! What waits in the trash notes the server it synced with. Restored while
//! another one is in use, it stays off that server's sync and is listed in its
//! own server's entry as well, apart from what a switch parked: its delete left
//! a tombstone there, which has to go before its sync is turned on, or the next
//! sync would delete it here. It waits no longer once it is shared with another
//! server, and a profile goes back only while all it uses is its server's too:
//! nothing of one server, and nothing private, reaches another by itself.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use crate::entity_trash::EntityKind;
use crate::profile::types::SyncMode;
use crate::profile::{BrowserProfile, ProfileManager};
use crate::settings_manager::SettingsManager;
use crate::sync::owed_deletes::server_in_use;
use crate::workspace::{WorkspaceInfo, WorkspaceMember};

const SAVED_FILE: &str = "workspaces.json";
const TOKENS_DIR: &str = "workspace-tokens";
const TOKEN_MAGIC: &[u8; 6] = b"OWLWS1";
/// For the log: why something restored does not sync.
const AWAY: &str = "it does not belong to the server in use";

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

  /// What is listed of one cloud folder.
  fn of(&self, folder: &str) -> &[String] {
    match folder {
      "proxies" => &self.proxies,
      "groups" => &self.groups,
      "vpns" => &self.vpns,
      "extensions" => &self.extensions,
      "extension_groups" => &self.extension_groups,
      "templates" => &self.templates,
      "statuses" => &self.statuses,
      _ => &[],
    }
  }

  fn holds(&self, item: &Restored) -> bool {
    match item {
      Restored::Profile { id, .. } => self.profiles.iter().any(|(parked, _)| parked == id),
      Restored::Entity { kind, id, .. } => self.of(kind.cloud_folder()).contains(id),
    }
  }

  /// All of it but `<folder>/<id>`, a record with a sync switch of its own.
  fn without(self, folder: &str, id: &str) -> Self {
    let rest = |listed: &str, ids: Vec<String>| -> Vec<String> {
      let is_other = |other: &String| listed != folder || other != id;
      ids.into_iter().filter(is_other).collect()
    };
    Self {
      proxies: rest("proxies", self.proxies),
      groups: rest("groups", self.groups),
      vpns: rest("vpns", self.vpns),
      extensions: rest("extensions", self.extensions),
      extension_groups: rest("extension_groups", self.extension_groups),
      ..self
    }
  }
}

/// Something brought back from the trash that synced when it was deleted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Restored {
  Profile {
    id: String,
    mode: SyncMode,
    /// What it used that synced with it; `None` when nobody wrote it down.
    #[serde(default)]
    companions: Option<Vec<String>>,
  },
  Entity {
    kind: EntityKind,
    id: String,
    /// What the journal calls it.
    name: Option<String>,
  },
}

impl Restored {
  /// For the log.
  fn key(&self) -> String {
    match self {
      Restored::Profile { id, .. } => format!("profile={id}"),
      Restored::Entity { kind, id, .. } => format!("{}={id}", kind.key()),
    }
  }

  fn is_record(&self, folder: &str, id: &str) -> bool {
    matches!(self, Restored::Entity { kind, id: own, .. }
      if kind.cloud_folder() == folder && own == id)
  }

  fn is_live(&self) -> bool {
    match self {
      Restored::Profile { id, .. } => ProfileManager::instance().find_profile(id).is_ok(),
      Restored::Entity { kind, id, .. } => {
        crate::entity_trash::exists_live(*kind, id).unwrap_or(true)
      }
    }
  }

  /// Whether it can sync with the server in use without bringing it anything
  /// else.
  fn comes_alone(&self) -> bool {
    match self {
      Restored::Profile { id, companions, .. } => ProfileManager::instance()
        .find_profile(id)
        .is_ok_and(|profile| brings_only_its_own(&profile, companions.as_deref())),
      Restored::Entity { .. } => true,
    }
  }

  /// Sync it with `server`, while that is the one in use.
  async fn rejoin(
    &self,
    app_handle: &tauri::AppHandle,
    server: Option<&str>,
  ) -> Result<(), String> {
    match self {
      Restored::Profile {
        id,
        mode,
        companions,
      } => {
        let homecoming = Homecoming {
          server: server.map(str::to_string),
          companions: companions.clone(),
        };
        crate::profile::trash::rejoin_server(app_handle, id, *mode, &homecoming).await
      }
      Restored::Entity { kind, id, name } => {
        crate::entity_trash::rejoin_server(app_handle, server, *kind, id, name.as_deref()).await
      }
    }
  }
}

/// On what terms a profile from the trash syncs again without being asked for.
pub struct Homecoming {
  /// The server it synced with.
  server: Option<String>,
  /// What it used that synced with it there.
  companions: Option<Vec<String>>,
}

impl Homecoming {
  /// Asked before its server hears of the profile, and once more right before
  /// its sync is turned on: a switch may come in between.
  pub(crate) fn check(&self, profile: &BrowserProfile) -> Result<(), String> {
    refuse_away_from(self.server.as_deref())?;
    if !brings_only_its_own(profile, self.companions.as_deref()) {
      return Err("it uses something that is not that server's".to_string());
    }
    Ok(())
  }
}

/// An error once the app is not at `server`, where something is to sync again.
pub(crate) fn refuse_away_from(server: Option<&str>) -> Result<(), String> {
  if is_home(server) {
    return Ok(());
  }
  Err(AWAY.to_string())
}

fn brings_only_its_own(profile: &BrowserProfile, companions: Option<&[String]>) -> bool {
  use crate::sync::companions::{kept_here, withheld};
  let elsewhere: Vec<String> = withheld(profile).into_iter().map(|(_, id)| id).collect();
  may_come_along(&kept_here(profile), companions, &elsewhere)
}

/// Whether all that a profile uses and only this computer has now may go back
/// with it: it did sync with the profile, and no other server has it.
fn may_come_along(
  kept_here: &[String],
  companions: Option<&[String]>,
  elsewhere: &[String],
) -> bool {
  kept_here.iter().all(|id| {
    companions.is_none_or(|companions| companions.contains(id)) && !elsewhere.contains(id)
  })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedServer {
  info: WorkspaceInfo,
  #[serde(default)]
  parked: Parked,
  /// Brought back from the trash while another server was in use.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  restored: Vec<Restored>,
}

impl SavedServer {
  /// Whether a switch to it turns the sync of `<folder>/<id>` on.
  fn awaits(&self, folder: &str, id: &str) -> bool {
    self.parked.of(folder).iter().any(|parked| parked == id)
      || self.restored.iter().any(|item| item.is_record(folder, id))
  }

  fn let_go(self, folder: &str, id: &str) -> Self {
    Self {
      parked: self.parked.without(folder, id),
      restored: self
        .restored
        .into_iter()
        .filter(|item| !item.is_record(folder, id))
        .collect(),
      ..self
    }
  }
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

/// Change the list under one lock: a switch and a restore may both write it.
fn change_saved(change: impl FnOnce(Vec<SavedServer>) -> Vec<SavedServer>) -> Result<(), String> {
  static LIST: Mutex<()> = Mutex::new(());
  let _guard = LIST.lock().unwrap_or_else(PoisonError::into_inner);
  write_saved(&change(read_saved()?))
}

fn change_entry(server: &str, change: impl Fn(SavedServer) -> SavedServer) -> Result<(), String> {
  change_saved(|saved| {
    saved
      .into_iter()
      .map(|entry| {
        if entry.info.server == server {
          change(entry)
        } else {
          entry
        }
      })
      .collect()
  })
}

pub(crate) fn set_parked(server: &str, parked: Parked) -> Result<(), String> {
  change_entry(server, |entry| SavedServer {
    parked: parked.clone(),
    ..entry
  })
}

/// `parked` belongs to `server`, which is about to be left. What of it waited
/// for another server waits no longer, or it would sync with both. Returns the
/// names of those other servers.
fn claim(server: &str, parked: Parked) -> Result<Vec<String>, String> {
  let mut given_up = Vec::new();
  change_saved(|saved| {
    saved
      .into_iter()
      .map(|entry| {
        if entry.info.server == server {
          return SavedServer {
            parked: parked.clone(),
            ..entry
          };
        }
        let (claimed, restored): (Vec<_>, Vec<_>) = entry
          .restored
          .into_iter()
          .partition(|item| parked.holds(item));
        if !claimed.is_empty() {
          given_up.push(entry.info.name.clone());
        }
        SavedServer { restored, ..entry }
      })
      .collect()
  })?;
  Ok(given_up)
}

// --- Records of another server ----------------------------------------------

fn other_servers() -> Result<Vec<SavedServer>, String> {
  let in_use = server_in_use();
  let is_other = |entry: &SavedServer| in_use.as_deref() != Some(entry.info.server.as_str());
  Ok(read_saved()?.into_iter().filter(is_other).collect())
}

/// Whether another joined server than the one in use has `<folder>/<id>`: it
/// waits here for a switch to that one, or this computer put it there. A list
/// that cannot be read may name it.
pub(crate) fn is_another_servers(folder: &str, id: &str) -> bool {
  let Ok(others) = other_servers() else {
    return true;
  };
  if others.is_empty() {
    return false;
  }
  let put_on = crate::sync::shared_here::servers_with(folder, id);
  others
    .iter()
    .any(|entry| entry.awaits(folder, id) || put_on.contains(&entry.info.server))
}

/// `<folder>/<id>` is being shared with the server in use on purpose, so a
/// switch to another one does not turn its sync on there. `true` when it would
/// have: the server in use has not seen the record yet.
pub(crate) fn take_from_others(folder: &str, id: &str) -> Result<bool, String> {
  let failed = |e: String| crate::coded_failure("INTERNAL_ERROR", e);
  let waiting: Vec<String> = other_servers()
    .map_err(failed)?
    .into_iter()
    .filter(|entry| entry.awaits(folder, id))
    .map(|entry| entry.info.server)
    .collect();
  if waiting.is_empty() {
    return Ok(false);
  }
  change_saved(|saved| {
    saved
      .into_iter()
      .map(|entry| {
        if waiting.contains(&entry.info.server) {
          entry.let_go(folder, id)
        } else {
          entry
        }
      })
      .collect()
  })
  .map_err(failed)?;
  log::info!("Record is shared here, no longer with another server {folder}={id}");
  Ok(true)
}

// --- Out of the trash ------------------------------------------------------

/// Whether something deleted while it synced with `server` may sync with the
/// server in use. An entry from before the trash noted the server may unless
/// another one is joined, which it could be from.
pub fn is_home(server: Option<&str>) -> bool {
  match server {
    Some(server) => server_in_use().as_deref() == Some(server),
    None => other_servers().is_ok_and(|others| others.is_empty()),
  }
}

/// Whether its sync turns on again with a switch: it belongs to another server
/// the app has joined, and has not left.
pub fn is_from_elsewhere(server: Option<&str>) -> bool {
  server.is_some_and(|server| {
    let is_joined = |saved: Vec<SavedServer>| saved.iter().any(|s| s.info.server == server);
    !is_home(Some(server)) && read_saved().is_ok_and(is_joined)
  })
}

/// Turn sync on again for something restored that synced with `server`. While
/// another server is in use it waits, listed in its own server's entry; when
/// the app has left its server it stays a local copy.
pub async fn resume(
  app_handle: &tauri::AppHandle,
  server: Option<&str>,
  item: Restored,
) -> Result<(), String> {
  if is_home(server) {
    let rejoined = item.rejoin(app_handle, server).await;
    // A switch meanwhile leaves it waiting like any other.
    if rejoined.is_ok() || is_home(server) {
      return rejoined;
    }
  }
  if let Some(server) = server {
    keep_waiting(server, &item)?;
  }
  Err(AWAY.to_string())
}

fn keep_waiting(server: &str, item: &Restored) -> Result<(), String> {
  change_entry(server, |entry| {
    let others = entry.restored.into_iter().filter(|other| other != item);
    SavedServer {
      restored: others.chain([item.clone()]).collect(),
      ..entry
    }
  })
}

fn stop_waiting(server: &str, item: &Restored) -> Result<(), String> {
  change_entry(server, |entry| SavedServer {
    restored: entry
      .restored
      .into_iter()
      .filter(|other| other != item)
      .collect(),
    ..entry
  })
}

/// Tell the person that not everything they restored went back to `server`.
fn tell_left_out(server: &str) {
  let _ = crate::events::emit("restored-left-out", serde_json::json!({ "server": server }));
}

/// Sync what was restored while another server was in use, now that its own
/// is. Called once the sync with that server has started. What cannot join yet
/// waits for the next start or switch; a profile that would bring along what is
/// not that server's stays on this computer until it is shared by hand.
pub async fn resume_waiting(app_handle: &tauri::AppHandle) {
  let Some(WorkspaceInfo { server, name, .. }) = crate::workspace::current() else {
    return;
  };
  let waiting = match read_saved() {
    Ok(saved) => saved
      .into_iter()
      .filter(|entry| entry.info.server == server)
      .flat_map(|entry| entry.restored)
      .collect::<Vec<_>>(),
    Err(e) => {
      log::warn!("Restored items not looked up err=\"{e}\"");
      return;
    }
  };
  let mut left_out = false;
  for item in waiting {
    if !is_home(Some(&server)) {
      break;
    }
    if item.is_live() {
      if !item.comes_alone() {
        log::info!("Restored item stays on this computer {}", item.key());
        left_out = true;
      } else if let Err(e) = item.rejoin(app_handle, Some(&server)).await {
        log::warn!("Restored item does not sync yet {} err=\"{e}\"", item.key());
        continue;
      }
    }
    if let Err(e) = stop_waiting(&server, &item) {
      log::warn!("Restored item still listed {} err=\"{e}\"", item.key());
    }
  }
  if left_out {
    tell_left_out(&name);
  }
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
  change_saved(|mut saved| {
    match saved.iter_mut().find(|s| s.info.server == info.server) {
      Some(entry) => entry.info = info,
      None => saved.push(SavedServer {
        info,
        parked: Parked::default(),
        restored: Vec::new(),
      }),
    }
    saved
  })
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
  for other in claim(&info.server, synced_now())? {
    tell_left_out(&other);
  }
  let token = crate::workspace::member_token(app_handle).await;
  crate::workspace::disconnect(app_handle).await?;

  // Read again: what the last transfers brought belongs to this server too.
  let parked = park_all();
  if forget {
    change_saved(|saved| {
      saved
        .into_iter()
        .filter(|s| s.info.server != info.server)
        .collect()
    })?;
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
  let mut forgotten = Vec::new();
  change_saved(|saved| {
    let (left, kept) = saved.into_iter().partition(|s| s.info.server == server);
    forgotten = left;
    kept
  })?;
  let token = crate::vault::open(&token_path(&server), TOKEN_MAGIC);
  let _ = std::fs::remove_file(token_path(&server));
  if let (Some(entry), Ok(Some(token))) = (forgotten.into_iter().next(), token) {
    crate::workspace::end_membership(entry.info, token);
  }
  let _ = crate::events::emit("workspace-changed", ());
  Ok(())
}

/// Lists `servers` as joined.
#[cfg(test)]
pub(crate) fn list_joined(servers: &[&str]) {
  let saved: Vec<SavedServer> = servers
    .iter()
    .map(|server| {
      serde_json::from_value(serde_json::json!({
        "info": { "server": server, "name": server,
          "member": { "id": "m1", "name": "Ivan", "role": "owner" } }
      }))
      .unwrap()
    })
    .collect();
  write_saved(&saved).unwrap();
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

  #[test]
  fn what_is_parked_for_one_server_leaves_the_others_alone() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    list_joined(&["https://a", "https://b"]);
    let parked = Parked {
      templates: vec!["t1".into()],
      ..Parked::default()
    };
    set_parked("https://b", parked.clone()).unwrap();
    let saved = read_saved().unwrap();
    assert_eq!(saved[0].parked, Parked::default());
    assert_eq!(saved[1].parked, parked);
  }

  fn use_server(server: Option<&str>) {
    SettingsManager::instance()
      .save_sync_server_url(server.map(str::to_string))
      .unwrap();
  }

  #[test]
  fn what_the_trash_gives_back_belongs_to_the_server_it_synced_with() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    // An entry from before the server was noted.
    assert!(is_home(None));

    use_server(Some("https://b"));
    list_joined(&["https://a", "https://b"]);
    assert!(is_home(Some("https://b")));
    assert!(!is_home(Some("https://a")));
    assert!(is_from_elsewhere(Some("https://a")));
    assert!(!is_from_elsewhere(Some("https://b")));
    assert!(!is_from_elsewhere(None), "nobody knows where it is from");
    assert!(!is_home(None), "it may be from the other server");

    list_joined(&["https://b"]);
    assert!(
      !is_from_elsewhere(Some("https://a")),
      "the app has left it, so no switch brings it back"
    );
    assert!(is_home(None), "there is no other server it could be from");

    use_server(None);
    assert!(!is_home(Some("https://b")));
    assert!(!is_home(None));
  }

  #[test]
  fn a_restored_item_waits_in_the_entry_of_its_own_server() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    list_joined(&["https://a", "https://b"]);
    let profile = Restored::Profile {
      id: "p1".into(),
      mode: SyncMode::Regular,
      companions: Some(vec!["x1".into()]),
    };
    let proxy = Restored::Entity {
      kind: EntityKind::Proxy,
      id: "x1".into(),
      name: Some("Germany".into()),
    };
    for item in [&profile, &proxy, &proxy] {
      keep_waiting("https://a", item).unwrap();
    }
    // The app has left this one: the item stays a local copy.
    keep_waiting("https://gone", &profile).unwrap();
    // What a switch parks is another list.
    set_parked("https://a", Parked::default()).unwrap();

    let waiting = || -> Vec<Vec<Restored>> {
      let saved = read_saved().unwrap();
      saved.into_iter().map(|entry| entry.restored).collect()
    };
    assert_eq!(waiting(), [vec![profile.clone(), proxy.clone()], vec![]]);
    stop_waiting("https://a", &profile).unwrap();
    assert_eq!(waiting(), [vec![proxy], vec![]]);
  }

  #[test]
  fn what_is_shared_with_another_server_meanwhile_waits_no_longer() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    list_joined(&["https://a", "https://b"]);
    let profile = |id: &str| Restored::Profile {
      id: id.into(),
      mode: SyncMode::Regular,
      companions: None,
    };
    let entity = |kind: EntityKind| Restored::Entity {
      kind,
      id: "x1".into(),
      name: None,
    };
    let waiting = [
      profile("p1"),
      profile("p2"),
      entity(EntityKind::Proxy),
      entity(EntityKind::Vpn),
    ];
    for item in &waiting {
      keep_waiting("https://a", item).unwrap();
    }
    let shared_with_b = Parked {
      profiles: vec![("p1".into(), SyncMode::Regular)],
      proxies: vec!["x1".into()],
      ..Parked::default()
    };
    assert_eq!(
      claim("https://b", shared_with_b.clone()).unwrap(),
      ["https://a"]
    );
    let saved = read_saved().unwrap();
    assert_eq!(
      saved[0].restored,
      [profile("p2"), entity(EntityKind::Vpn)],
      "an id counts only for its own kind"
    );
    assert_eq!(saved[1].parked, shared_with_b);
    assert!(claim("https://b", shared_with_b).unwrap().is_empty());
  }

  #[test]
  fn a_record_shared_here_on_purpose_leaves_the_other_servers_list() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    list_joined(&["https://a", "https://b"]);
    use_server(Some("https://a"));
    let of_b = Parked {
      proxies: vec!["x1".into(), "x2".into()],
      vpns: vec!["x1".into()],
      ..Parked::default()
    };
    set_parked("https://b", of_b.clone()).unwrap();
    let restored = Restored::Entity {
      kind: EntityKind::Group,
      id: "g1".into(),
      name: None,
    };
    keep_waiting("https://b", &restored).unwrap();
    assert!(is_another_servers("proxies", "x1"));
    assert!(is_another_servers("groups", "g1"), "it waits there too");
    assert!(!is_another_servers("proxies", "private"));

    assert!(take_from_others("proxies", "x1").unwrap());
    assert!(!take_from_others("proxies", "x1").unwrap(), "taken already");
    assert!(take_from_others("groups", "g1").unwrap());
    assert!(!is_another_servers("proxies", "x1"));
    let saved = read_saved().unwrap();
    let left = Parked {
      proxies: vec!["x2".into()],
      ..of_b
    };
    assert_eq!(saved[1].parked, left, "only that proxy goes");
    assert!(saved[1].restored.is_empty());

    use_server(Some("https://b"));
    assert!(!take_from_others("proxies", "x2").unwrap());
    assert_eq!(read_saved().unwrap()[1].parked, left, "its own list stays");
  }

  #[test]
  fn a_profile_takes_along_only_what_synced_with_it_before() {
    let ids = |ids: &[&str]| -> Vec<String> { ids.iter().map(ToString::to_string).collect() };
    let had = ids(&["proxy", "group"]);
    let may =
      |kept: &[&str], elsewhere: &[&str]| may_come_along(&ids(kept), Some(&had), &ids(elsewhere));
    assert!(may(&[], &["other"]), "all it uses syncs already");
    assert!(may(&["proxy", "group"], &["other"]));
    assert!(!may(&["proxy", "private"], &[]), "never shared");
    assert!(!may(&["proxy"], &["proxy"]), "another server's now");

    // Deleted before that was written down.
    assert!(may_come_along(&ids(&["proxy"]), None, &[]));
    assert!(!may_come_along(&ids(&["proxy"]), None, &ids(&["proxy"])));
  }

  #[test]
  fn a_profile_that_got_a_private_group_does_not_go_back_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    list_joined(&["https://a", "https://b"]);
    use_server(Some("https://a"));
    let group = crate::group_manager::ProfileGroup {
      id: uuid::Uuid::new_v4().to_string(),
      name: "Private".into(),
      bookmarks: Vec::new(),
      sync_enabled: false,
      last_sync: None,
      updated_at: None,
      extra: Default::default(),
    };
    crate::group_manager::GROUP_MANAGER
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .upsert_group_internal(&group)
      .unwrap();
    let profile = BrowserProfile {
      id: uuid::Uuid::new_v4(),
      group_id: Some(group.id.clone()),
      ..Default::default()
    };
    let going_to = |server: &str, companions: &[&str]| {
      let homecoming = Homecoming {
        server: Some(server.to_string()),
        companions: Some(companions.iter().map(ToString::to_string).collect()),
      };
      homecoming.check(&profile).is_ok()
    };
    assert!(going_to("https://a", &[&group.id]));
    assert!(
      !going_to("https://a", &[]),
      "the server never had the group"
    );
    assert!(!going_to("https://b", &[&group.id]), "a switch came first");

    let of_b = Parked {
      groups: vec![group.id.clone()],
      ..Parked::default()
    };
    set_parked("https://b", of_b).unwrap();
    assert!(!going_to("https://a", &[&group.id]), "the group is b's now");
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
