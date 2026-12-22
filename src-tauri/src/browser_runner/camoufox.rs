//! Camoufox (Firefox) launch, open-URL and stop paths of `BrowserRunner`.
//!
//! Restored from upstream Donut (removed in 23859333c6) and adapted to the
//! current launch pipeline via [`super::launch_network`].

use super::engine_common::{exit_ip, force_kill, process_is_gone, require_location_database};
use super::{emit_launch_stage, BrowserRunner};
use crate::camoufox_manager::{CamoufoxConfig, CamoufoxManager};
use crate::profile::BrowserProfile;
use crate::proxy_manager::PROXY_MANAGER;
use std::collections::HashMap;
use std::time::Duration;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Bring a stored fingerprint's location in line with where this launch comes
/// out. It was located when it was generated, and the profile's proxy, or the
/// address behind it, may have changed since. Left as stored when the user
/// turned automatic location off or named an address, and when the exit
/// cannot be measured.
async fn refresh_location(
  profile: &BrowserProfile,
  config: &mut CamoufoxConfig,
  local_proxy_url: &str,
) {
  if !config.location_follows_exit() {
    return;
  }
  let Some(stored) = config.fingerprint.as_deref() else {
    return;
  };
  let Ok(mut fingerprint) = serde_json::from_str::<HashMap<String, serde_json::Value>>(stored)
  else {
    return;
  };
  let Some(ip) = exit_ip(profile, local_proxy_url).await else {
    log::warn!(
      "Could not measure the exit for Camoufox profile {}; keeping its stored location",
      profile.name
    );
    return;
  };
  let block_webrtc = config.block_webrtc.unwrap_or(false);
  if crate::camoufox::geolocation::apply_exit_ip(&mut fingerprint, &ip, block_webrtc).is_none() {
    return;
  }
  if let Ok(located) = serde_json::to_string(&fingerprint) {
    config.fingerprint = Some(located);
  }
}

impl BrowserRunner {
  pub(super) async fn launch_camoufox_internal(
    &self,
    app_handle: tauri::AppHandle,
    profile: &BrowserProfile,
    startup: crate::profile::startup::Startup,
    remote_debugging_port: Option<u16>,
    headless: bool,
    gate: &crate::launch_gate::FingerprintGate,
  ) -> Result<BrowserProfile, BoxError> {
    let camoufox_manager = CamoufoxManager::instance();
    let mut camoufox_config = profile.camoufox_config.clone().unwrap_or_else(|| {
      log::info!(
        "No camoufox config found for profile {}, using default",
        profile.name
      );
      CamoufoxConfig::default()
    });

    // Automatic location needs the database; an explicit address needs it
    // too, to be turned into a place.
    if !matches!(camoufox_config.geoip, Some(serde_json::Value::Bool(false))) {
      require_location_database(&app_handle).await?;
    }

    emit_launch_stage(profile, "network", None);
    // Firefox's QUIC stack bypasses a configured proxy, so Camoufox keeps the
    // local HTTP proxy (QUIC is disabled in user.js) and HTTP CONNECT carries
    // everything.
    let mut network = self
      .prepare_launch_network(&app_handle, profile, gate, "http")
      .await?;

    let local_proxy_url = format!(
      "http://{}:{}",
      network.local_proxy.host, network.local_proxy.port
    );
    camoufox_config.proxy = Some(local_proxy_url.clone());
    // Geolocation spoofing is derived from the proxy exit unless the user set
    // it explicitly.
    if camoufox_config.geoip.is_none() {
      camoufox_config.geoip = Some(serde_json::Value::Bool(true));
    }

    let mut updated_profile = profile.clone();
    let randomize = camoufox_config.randomize_fingerprint_on_launch == Some(true);
    if randomize || camoufox_config.fingerprint.is_none() {
      log::info!(
        "Generating {} fingerprint for Camoufox profile: {}",
        if randomize { "a random" } else { "a missing" },
        profile.name
      );
      let mut config_for_generation = camoufox_config.clone();
      config_for_generation.fingerprint = None;
      let new_fingerprint = camoufox_manager
        .generate_fingerprint_config(&app_handle, profile, &config_for_generation)
        .await
        .map_err(|e| format!("Failed to generate Camoufox fingerprint: {e}"))?;

      camoufox_config.fingerprint = Some(new_fingerprint.clone());

      // Persist only the fingerprint; the stored config keeps the user's own
      // proxy/geoip choices, not this launch's local proxy.
      let mut stored = updated_profile.camoufox_config.clone().unwrap_or_default();
      stored.fingerprint = Some(new_fingerprint);
      stored.randomize_fingerprint_on_launch = camoufox_config.randomize_fingerprint_on_launch;
      if camoufox_config.os.is_some() {
        stored.os = camoufox_config.os.clone();
      }
      updated_profile.camoufox_config = Some(stored);
    } else {
      refresh_location(profile, &mut camoufox_config, &local_proxy_url).await;
    }
    if let Some(exit) = crate::proxy_reconnect::launch_exit_of_fingerprint(
      camoufox_config.location_follows_exit(),
      camoufox_config.fingerprint.as_deref(),
    ) {
      crate::proxy_reconnect::note_launch_exit(Some(&local_proxy_url), exit);
    }

    let override_profile_path = if profile.password_protected {
      Some(
        crate::profile::password::prepare_for_launch(profile)
          .map_err(|e| -> BoxError { e.into() })?,
      )
    } else if profile.ephemeral {
      Some(
        crate::ephemeral_dirs::create_ephemeral_dir(&profile.id.to_string())
          .map_err(|e| -> BoxError { e.into() })?,
      )
    } else {
      None
    };

    emit_launch_stage(profile, "extensions", None);
    // Run even with no group: the installer must remove the xpis a group that
    // was unassigned left behind, while keeping the person's own add-ons.
    let profiles_dir = self.profile_manager.get_profiles_dir();
    let ext_profile_path = override_profile_path
      .clone()
      .unwrap_or_else(|| updated_profile.get_profile_data_path(&profiles_dir));
    {
      // Scoped so the manager lock is gone before the launch `.await`; holding
      // a std::sync guard across it makes the whole Tauri command non-Send.
      let mgr = crate::extension_manager::EXTENSION_MANAGER.lock().unwrap();
      match mgr.install_extensions_for_profile(&updated_profile, &ext_profile_path) {
        Ok(paths) if !paths.is_empty() => log::info!(
          "Installed {} Firefox extensions for profile: {}",
          paths.len(),
          updated_profile.name
        ),
        Ok(_) => {}
        Err(e) => log::warn!("Failed to install extensions for Camoufox profile: {e}"),
      }
    }

    emit_launch_stage(profile, "starting", None);
    log::info!("Launching Camoufox for profile: {}", profile.name);
    let camoufox_result = camoufox_manager
      .launch_camoufox_profile(
        app_handle.clone(),
        updated_profile.clone(),
        camoufox_config,
        startup,
        override_profile_path,
        remote_debugging_port,
        headless,
      )
      .await
      .map_err(|e| -> BoxError { format!("Failed to launch Camoufox: {e}").into() })?;

    let Some(process_id) = camoufox_result.processId.filter(|pid| *pid != 0) else {
      let _ = camoufox_manager
        .stop_camoufox(&app_handle, &camoufox_result.id)
        .await;
      return Err(
        crate::backend_error_with_detail(
          "INTERNAL_ERROR",
          "Camoufox did not report a process identifier",
        )
        .into(),
      );
    };
    log::info!("Camoufox launched successfully with PID: {process_id}");

    if let Err(error) = network.commit(&updated_profile.id.to_string(), process_id) {
      let _ = camoufox_manager
        .stop_camoufox(&app_handle, &camoufox_result.id)
        .await;
      return Err(error);
    }

    self.record_launch(&mut updated_profile, process_id)?;
    Ok(updated_profile)
  }

  pub(super) async fn open_url_in_camoufox(
    &self,
    profile: &BrowserProfile,
    url: &str,
  ) -> Result<(), BoxError> {
    let profiles_dir = self.profile_manager.get_profiles_dir();
    let profile_data_path =
      crate::ephemeral_dirs::get_effective_profile_path(profile, &profiles_dir);
    let profile_path_str = profile_data_path.to_string_lossy();

    match CamoufoxManager::instance()
      .find_camoufox_by_profile(&profile_path_str)
      .await
    {
      Ok(Some(_)) => {
        let executable_path = self
          .get_browser_executable_path(profile)
          .map_err(|e| format!("Failed to get Camoufox executable path: {e}"))?;
        // Firefox remoting: a second invocation on the same profile hands the
        // URL to the running instance.
        let output = std::process::Command::new(&executable_path)
          .arg("-profile")
          .arg(&*profile_path_str)
          .arg("-new-tab")
          .arg(url)
          .output()
          .map_err(|e| format!("Failed to execute Camoufox: {e}"))?;
        if output.status.success() {
          Ok(())
        } else {
          let stderr = String::from_utf8_lossy(&output.stderr);
          Err(format!("Failed to open URL in existing Camoufox instance: {stderr}").into())
        }
      }
      Ok(None) => Err("Camoufox browser is not running".into()),
      Err(e) => Err(format!("Error checking Camoufox process: {e}").into()),
    }
  }

  pub(super) async fn kill_camoufox_process(
    &self,
    app_handle: tauri::AppHandle,
    profile: &BrowserProfile,
  ) -> Result<(), BoxError> {
    let camoufox_manager = CamoufoxManager::instance();
    let profiles_dir = self.profile_manager.get_profiles_dir();
    let profile_data_path =
      crate::ephemeral_dirs::get_effective_profile_path(profile, &profiles_dir);
    let profile_path_str = profile_data_path.to_string_lossy().to_string();

    log::info!(
      "Attempting to kill Camoufox process for profile: {} (ID: {})",
      profile.name,
      profile.id
    );

    let profile_id_str = profile.id.to_string();
    if let Err(e) = PROXY_MANAGER
      .stop_proxy_by_profile_id(app_handle.clone(), &profile_id_str)
      .await
    {
      log::warn!("Warning: Failed to stop proxy for profile {profile_id_str}: {e}");
    }

    let stopped = match camoufox_manager
      .find_camoufox_by_profile(&profile_path_str)
      .await
    {
      Ok(Some(instance)) if closed_gracefully(&instance).await => {
        camoufox_manager.forget_instance(&instance.id).await;
        true
      }
      Ok(Some(instance)) => {
        let stop_result = camoufox_manager
          .stop_camoufox(&app_handle, &instance.id)
          .await;
        match (instance.processId, stop_result) {
          (Some(pid), Ok(true)) => {
            tokio::time::sleep(Duration::from_millis(500)).await;
            process_is_gone(pid) || force_kill(pid, &profile_path_str).await
          }
          (Some(pid), Ok(false) | Err(_)) => force_kill(pid, &profile_path_str).await,
          (None, Ok(stopped)) => stopped,
          (None, Err(e)) => {
            log::error!("Error stopping Camoufox process {}: {e}", instance.id);
            false
          }
        }
      }
      Ok(None) => true,
      Err(e) => {
        log::error!(
          "Error finding Camoufox process for profile {}: {e}",
          profile.name
        );
        false
      }
    };

    if !stopped {
      return Err(
        format!(
          "Failed to stop Camoufox process for profile {} - process may still be running",
          profile.name
        )
        .into(),
      );
    }

    self.finish_stop(&app_handle, profile).await
  }
}

/// Quit the browser over WebDriver BiDi and wait for it to exit, so it saves
/// its session; SIGTERM, the fallback, leaves Firefox no time to.
async fn closed_gracefully(instance: &crate::camoufox_manager::CamoufoxLaunchResult) -> bool {
  let (Some(pid), Some(port)) = (instance.processId, instance.cdp_port) else {
    return false;
  };
  // A synchronizer session holds the one BiDi session Firefox allows.
  crate::synchronizer_bidi::release(port).await;
  if !crate::camoufox_manager::close_over_bidi(port).await {
    return false;
  }
  for _ in 0..40 {
    if process_is_gone(pid) {
      return true;
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
  log::warn!("Camoufox {pid} was asked to quit and is still running; stopping it");
  false
}
