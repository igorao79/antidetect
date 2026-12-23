//! What a shared profile brought to the Owl server with it goes when the
//! sharing stops (fork).
//!
//! Sharing a profile turns sync on for its proxy, VPN, group and extensions.
//! Stopping deleted the profile only, so members kept the proxy's password and
//! the VPN's key. Now each of them leaves the server as well, unless another
//! shared profile uses it or another member put it there (`shared_here`).

use super::{owed_deletes, shared_here};
use crate::extension_manager::EXTENSION_MANAGER;
use crate::profile::{BrowserProfile, ProfileManager};

/// The records of `profile`, as cloud folder and id.
pub(super) fn brought_by(profile: &BrowserProfile) -> Vec<(&'static str, String)> {
  let extensions = profile
    .extension_group_id
    .as_deref()
    .and_then(|id| {
      let manager = EXTENSION_MANAGER.lock().unwrap_or_else(|e| e.into_inner());
      manager.get_group(id).ok()
    })
    .map(|group| group.extension_ids)
    .unwrap_or_default();
  [
    ("proxies", profile.proxy_id.clone()),
    ("vpns", profile.vpn_id.clone()),
    ("groups", profile.group_id.clone()),
    ("extension_groups", profile.extension_group_id.clone()),
  ]
  .into_iter()
  .filter_map(|(folder, id)| Some((folder, id?)))
  .chain(extensions.into_iter().map(|id| ("extensions", id)))
  .collect()
}

/// What of `profile`'s no profile in `still_shared` uses.
fn left_behind(
  profile: &BrowserProfile,
  still_shared: &[BrowserProfile],
) -> Vec<(&'static str, String)> {
  let used: Vec<(&'static str, String)> = still_shared.iter().flat_map(brought_by).collect();
  brought_by(profile)
    .into_iter()
    .filter(|record| !used.contains(record))
    .collect()
}

/// Turn sync off for the record on this device. `false` when it was off, or
/// is not here: then there is nothing of this device's to take back.
fn keep_here_only(folder: &str, id: &str) -> bool {
  let result = match folder {
    "proxies" => {
      let synced = crate::proxy_manager::PROXY_MANAGER
        .get_stored_proxies()
        .iter()
        .any(|proxy| proxy.id == id && proxy.sync_enabled && !proxy.is_cloud_managed);
      if !synced {
        return false;
      }
      crate::proxy_manager::PROXY_MANAGER
        .set_stored_proxy_sync_state(id, false, None)
        .map(|_| ())
    }
    "vpns" => {
      let storage = crate::vpn::VPN_STORAGE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
      let synced = storage
        .list_configs()
        .unwrap_or_default()
        .iter()
        .any(|vpn| vpn.id == id && vpn.sync_enabled);
      if !synced {
        return false;
      }
      storage
        .update_sync_fields(id, false, None)
        .map_err(|e| e.to_string())
    }
    "groups" => {
      let manager = crate::group_manager::GROUP_MANAGER
        .lock()
        .unwrap_or_else(|e| e.into_inner());
      let group = manager
        .get_all_groups()
        .unwrap_or_default()
        .into_iter()
        .find(|group| group.id == id && group.sync_enabled);
      let Some(group) = group else {
        return false;
      };
      manager
        .update_group_internal(&crate::group_manager::ProfileGroup {
          sync_enabled: false,
          last_sync: None,
          ..group
        })
        .map_err(|e| e.to_string())
    }
    "extensions" => {
      let manager = EXTENSION_MANAGER.lock().unwrap_or_else(|e| e.into_inner());
      let Some(ext) = manager.get_extension(id).ok().filter(|e| e.sync_enabled) else {
        return false;
      };
      manager
        .update_extension_internal(&crate::extension_manager::Extension {
          sync_enabled: false,
          last_sync: None,
          ..ext
        })
        .map_err(|e| e.to_string())
    }
    _ => {
      let manager = EXTENSION_MANAGER.lock().unwrap_or_else(|e| e.into_inner());
      let Some(group) = manager.get_group(id).ok().filter(|g| g.sync_enabled) else {
        return false;
      };
      manager
        .update_group_internal(&crate::extension_manager::ExtensionGroup {
          sync_enabled: false,
          last_sync: None,
          ..group
        })
        .map_err(|e| e.to_string())
    }
  };
  match result {
    Ok(()) => true,
    Err(e) => {
      log::warn!("Sharing not withdrawn {folder}={id} err=\"{e}\"");
      false
    }
  }
}

/// `profile` is not shared any more: take back what came with it. Only for
/// what this member shared on an Owl server; the owner turning off another
/// member's sharing would otherwise delete that member's proxy on their own
/// computer.
pub(crate) async fn after_sharing(app_handle: &tauri::AppHandle, profile: &BrowserProfile) {
  let Some(workspace) = crate::workspace::current() else {
    return;
  };
  let mine = profile
    .shared_by
    .as_ref()
    .is_none_or(|by| by.id == workspace.member.id);
  if !mine {
    return;
  }
  let still_shared: Vec<BrowserProfile> = match ProfileManager::instance().list_profiles() {
    Ok(profiles) => profiles
      .into_iter()
      .filter(|other| other.id != profile.id && other.is_sync_enabled())
      .collect(),
    Err(e) => {
      log::warn!("Sharing not withdrawn, profiles unreadable err=\"{e}\"");
      return;
    }
  };
  let withdrawn: Vec<(&'static str, String)> = left_behind(profile, &still_shared)
    .into_iter()
    .filter(|(folder, id)| shared_here::is_from_here(folder, id) && keep_here_only(folder, id))
    .collect();
  for (folder, id) in &withdrawn {
    shared_here::forget(folder, id);
    let edited_at = super::records::edited_at(folder, id);
    if let Err(e) = owed_deletes::delete_remote(app_handle, folder, id, edited_at).await {
      log::warn!("Withdrawn record not deleted {folder}={id} err=\"{e}\"");
    }
  }
  if !withdrawn.is_empty() {
    log::info!(
      "Sharing withdrawn profile={} records={}",
      profile.id,
      withdrawn.len()
    );
    for event in [
      "stored-proxies-changed",
      "vpn-configs-changed",
      "groups-changed",
      "extensions-changed",
    ] {
      let _ = crate::events::emit(event, ());
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn profile(proxy: Option<&str>, vpn: Option<&str>, group: Option<&str>) -> BrowserProfile {
    BrowserProfile {
      id: uuid::Uuid::new_v4(),
      proxy_id: proxy.map(String::from),
      vpn_id: vpn.map(String::from),
      group_id: group.map(String::from),
      ..Default::default()
    }
  }

  #[test]
  fn a_route_another_shared_profile_uses_stays() {
    let stopped = profile(Some("shared"), Some("own-vpn"), Some("team"));
    let others = [
      profile(Some("shared"), None, None),
      profile(Some("other"), None, Some("team")),
    ];
    assert_eq!(
      left_behind(&stopped, &others),
      vec![("vpns", "own-vpn".to_string())]
    );
  }

  #[test]
  fn everything_goes_with_the_last_profile_that_used_it() {
    let stopped = profile(Some("p"), None, Some("g"));
    assert_eq!(
      left_behind(&stopped, &[]),
      vec![("proxies", "p".to_string()), ("groups", "g".to_string())]
    );
  }
}
