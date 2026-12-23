//! Fury-specific profile operations (fork).

use super::{BrowserProfile, ProfileManager};
use crate::events;
use crate::fury::FuryConfig;

fn load_profile(manager: &ProfileManager, profile_id: &str) -> Result<BrowserProfile, String> {
  let id =
    uuid::Uuid::parse_str(profile_id).map_err(|_| crate::backend_error("INVALID_PROFILE_ID"))?;
  manager
    .lookup_profile(&id)
    .map_err(|e| crate::backend_error_with_detail("INTERNAL_ERROR", e))?
    .ok_or_else(|| crate::backend_error("PROFILE_NOT_FOUND"))
}

impl ProfileManager {
  /// Change what a person chose for a stopped Fury profile.
  pub async fn update_fury_config(
    &self,
    app_handle: tauri::AppHandle,
    profile_id: &str,
    choices: &FuryConfig,
  ) -> Result<BrowserProfile, String> {
    let profile = load_profile(self, profile_id)?;
    if profile.browser != "fury" {
      return Err(crate::backend_error("PROFILE_NOT_FOUND"));
    }
    if self
      .check_browser_status(app_handle, &profile)
      .await
      .map_err(|e| crate::backend_error_with_detail("INTERNAL_ERROR", e))?
    {
      return Err(crate::backend_error("PROFILE_RUNNING"));
    }
    self.save_fury_choices(profile, choices)
  }

  /// Store the language and the switches of `choices`. The seed and the machine
  /// the profile poses as stay: they are the device, and a different one is a
  /// different profile.
  pub fn save_fury_choices(
    &self,
    mut profile: BrowserProfile,
    choices: &FuryConfig,
  ) -> Result<BrowserProfile, String> {
    let device = profile.fury_config.clone().unwrap_or_default().completed();
    profile.fury_config = Some(device.with_choices_of(choices));
    profile.updated_at = Some(crate::proxy_manager::edit_stamp(profile.updated_at));
    self
      .save_profile(&profile)
      .map_err(|e| crate::backend_error_with_detail("INTERNAL_ERROR", e))?;
    crate::sync::queue_profile_sync_if_eligible(&profile);
    if let Err(e) = events::emit_empty("profiles-changed") {
      log::warn!("Event emit failed event=profiles-changed err=\"{e}\"");
    }
    Ok(profile)
  }

  /// Whether the profile's Fury is running, keeping the stored PID in step
  /// with what is there.
  pub(super) async fn check_fury_status(
    &self,
    app_handle: &tauri::AppHandle,
    profile: &BrowserProfile,
  ) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    let profile_path =
      crate::ephemeral_dirs::get_effective_profile_path(profile, &self.get_profiles_dir());
    let running =
      crate::fury::process::find_running(&profile_path.to_string_lossy(), profile.process_id);
    let running_pid = running.map(|process| process.pid);
    self
      .note_running_pid(app_handle, profile, running_pid)
      .await;
    Ok(running_pid.is_some())
  }

  /// Keep the stored PID of a profile in step with the browser that is there,
  /// and give a profile whose browser has gone what it is owed. Every engine
  /// the fork adds is watched through this.
  pub(super) async fn note_running_pid(
    &self,
    app_handle: &tauri::AppHandle,
    profile: &BrowserProfile,
    running_pid: Option<u32>,
  ) {
    // Read again so a concurrent metadata edit is not overwritten.
    let mut previous = None;
    let updated = self
      .update_stored(&profile.id, |stored| {
        previous = stored.process_id;
        stored.process_id = running_pid;
        previous != running_pid
      })
      .map_err(|e| e.to_string());
    let mut latest = match updated {
      Ok(latest) => latest,
      Err(e) => {
        log::warn!("Browser pid not saved profile={} err=\"{e}\"", profile.id);
        return;
      }
    };
    if previous == running_pid {
      return;
    }
    log::info!(
      "Browser pid changed profile={} pid={running_pid:?} old_pid={previous:?}",
      profile.id
    );
    match (previous, running_pid) {
      (Some(prev), Some(new)) => {
        let _ = crate::proxy_manager::PROXY_MANAGER.update_proxy_pid(prev, new);
      }
      (Some(_), None) => {
        // The person closed the window; the app never ran its stop path.
        super::after_exit::settle(app_handle, &latest).await;
        if latest.temporary {
          return;
        }
        if let Some(updated) = crate::auto_updater::AutoUpdater::instance()
          .update_profile_to_latest_installed(app_handle, &latest)
        {
          latest = updated;
        }
      }
      _ => {}
    }
    if let Err(e) = events::emit("profile-updated", &latest) {
      log::warn!("Event emit failed event=profile-updated err=\"{e}\"");
    }
  }
}

#[tauri::command]
pub async fn update_fury_config(
  app_handle: tauri::AppHandle,
  profile_id: String,
  config: FuryConfig,
) -> Result<(), String> {
  ProfileManager::instance()
    .update_fury_config(app_handle, &profile_id, &config)
    .await
    .map(|_| ())
}
