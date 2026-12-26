//! Camoufox (Firefox) launch, open-URL and stop paths of `BrowserRunner`.
//!
//! Restored from upstream Donut (removed in 23859333c6) and adapted to the
//! current launch pipeline via [`super::launch_network`].

use super::engine_common::{force_kill, located_exit, process_is_gone, require_location_database};
use super::{emit_launch_stage, exit_record, BrowserRunner};
use crate::camoufox_manager::{CamoufoxConfig, CamoufoxManager};
use crate::profile::manager::run_blocking;
use crate::profile::BrowserProfile;
use crate::proxy_manager::PROXY_MANAGER;
use std::collections::HashMap;
use std::time::Duration;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Bring a stored fingerprint's location in line with where this launch comes
/// out. It was located when it was generated, and the profile's proxy, or the
/// address behind it, may have changed since.
fn relocate(config: &mut CamoufoxConfig, exit_ip: &str) {
  let Some(stored) = config.fingerprint.as_deref() else {
    return;
  };
  let Ok(mut fingerprint) = serde_json::from_str::<HashMap<String, serde_json::Value>>(stored)
  else {
    return;
  };
  let block_webrtc = config.block_webrtc.unwrap_or(false);
  crate::camoufox::geolocation::apply_exit_ip(&mut fingerprint, exit_ip, block_webrtc);
  if let Ok(located) = serde_json::to_string(&fingerprint) {
    config.fingerprint = Some(located);
  }
}

/// Update the device shown by the editor on a successful launch. Do this
/// before applying the temporary location and language for this session.
fn updated_device(fingerprint: &str, version: &str, webgl: bool) -> Option<String> {
  let mut device: HashMap<String, serde_json::Value> = serde_json::from_str(fingerprint).ok()?;
  let agent = device.get("navigator.userAgent")?.as_str()?;
  let os = crate::camoufox::env_vars::determine_ua_os(agent);
  let mut changed = false;
  if let Some(major) = crate::camoufox::config::parse_major_version(version) {
    let current = crate::camoufox::config::replace_ff_version(agent, major);
    if current != agent {
      device.insert("navigator.userAgent".into(), current.into());
      changed = true;
    }
  }
  // Earlier versions left the graphics card out when WebGL was off.
  if webgl && !device.contains_key("webGl:renderer") {
    match crate::camoufox::sample_webgl(os, None, None) {
      Ok(card) => {
        device.extend(card.config);
        changed = true;
      }
      Err(e) => log::warn!("WebGL not drawn err=\"{e}\""),
    }
  }
  if !changed {
    return None;
  }
  serde_json::to_string(&device).ok()
}

/// How long a running browser may take to open a link given to it.
const OPEN_URL_LIMIT: Duration = Duration::from_secs(15);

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
      log::info!("No Camoufox config, using default profile={}", profile.id);
      CamoufoxConfig::default()
    });

    // Automatic location needs the database; an explicit address needs it
    // too, to be turned into a place.
    if !matches!(camoufox_config.geoip, Some(serde_json::Value::Bool(false))) {
      require_location_database(&app_handle).await?;
    }

    if super::launch_cancelled(&profile.id.to_string()) {
      return Err(crate::backend_error("LAUNCH_CANCELLED").into());
    }
    emit_launch_stage(profile, "network", None);
    // Firefox's QUIC stack bypasses a configured proxy, so Camoufox keeps the
    // local HTTP proxy (QUIC is disabled in user.js) and HTTP CONNECT carries
    // everything.
    let network_started = crate::proxy_manager::now_secs();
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

    // Left as stored when the user turned automatic location off or named an
    // address.
    let exit = if camoufox_config.location_follows_exit() {
      located_exit(profile, &network.local_proxy).await?
    } else {
      None
    };
    let measured_exit = match &exit {
      Some(exit) => exit.measured_ip(),
      None => exit_record::measured_by_gate(profile, network_started),
    };

    let mut updated_profile = profile.clone();
    let randomize = camoufox_config.randomize_fingerprint_on_launch == Some(true);
    if randomize || camoufox_config.fingerprint.is_none() {
      log::info!(
        "Generating Camoufox fingerprint profile={} random={randomize}",
        profile.id
      );
      let mut config_for_generation = camoufox_config.clone();
      config_for_generation.fingerprint = None;
      if let Some(exit) = &exit {
        config_for_generation.geoip = Some(serde_json::Value::String(exit.ip.clone()));
      }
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
      let completed = camoufox_config.fingerprint.as_deref().and_then(|stored| {
        updated_device(
          stored,
          &profile.version,
          camoufox_config.block_webgl != Some(true),
        )
      });
      if let Some(completed) = completed {
        let mut stored = updated_profile.camoufox_config.clone().unwrap_or_default();
        stored.fingerprint = Some(completed.clone());
        updated_profile.camoufox_config = Some(stored);
        camoufox_config.fingerprint = Some(completed);
      }
      if let Some(exit) = &exit {
        relocate(&mut camoufox_config, &exit.ip);
      }
    }
    if let Some(exit) = crate::proxy_reconnect::launch_exit_of_fingerprint(
      camoufox_config.location_follows_exit(),
      camoufox_config.fingerprint.as_deref(),
    ) {
      crate::proxy_reconnect::note_launch_exit(Some(&local_proxy_url), exit);
    }

    let override_profile_path = if profile.password_protected {
      // Decrypts the whole profile.
      let sealed = profile.clone();
      Some(
        run_blocking(move || crate::profile::password::prepare_for_launch(&sealed))
          .await?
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

    if super::launch_cancelled(&profile.id.to_string()) {
      return Err(crate::backend_error("LAUNCH_CANCELLED").into());
    }
    emit_launch_stage(profile, "extensions", None);
    // Run even with no group: the installer must remove the xpis a group that
    // was unassigned left behind, while keeping the person's own add-ons.
    let profiles_dir = self.profile_manager.get_profiles_dir();
    let ext_profile_path = override_profile_path
      .clone()
      .unwrap_or_else(|| updated_profile.get_profile_data_path(&profiles_dir));
    let extended = updated_profile.clone();
    run_blocking(move || {
      let mgr = crate::extension_manager::EXTENSION_MANAGER
        .lock()
        .unwrap_or_else(|e| e.into_inner());
      match mgr.install_extensions_for_profile(&extended, &ext_profile_path) {
        Ok(paths) if !paths.is_empty() => log::info!(
          "Extensions installed profile={} count={}",
          extended.id,
          paths.len()
        ),
        Ok(_) => {}
        Err(e) => log::warn!(
          "Extensions not installed profile={} err=\"{e}\"",
          extended.id
        ),
      }
    })
    .await?;

    if super::launch_cancelled(&profile.id.to_string()) {
      return Err(crate::backend_error("LAUNCH_CANCELLED").into());
    }
    emit_launch_stage(profile, "starting", None);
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
      .map_err(|e| -> BoxError {
        crate::wrap_backend_error(e, "Failed to launch Camoufox").into()
      })?;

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

    if let Err(error) = network.commit(&updated_profile.id.to_string(), process_id) {
      let _ = camoufox_manager
        .stop_camoufox(&app_handle, &camoufox_result.id)
        .await;
      return Err(error);
    }

    self.record_launch(profile, &mut updated_profile, process_id)?;
    exit_record::after_launch(profile, updated_profile.last_launch, measured_exit);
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
        let handed_over = tokio::process::Command::new(&executable_path)
          .arg("-profile")
          .arg(&*profile_path_str)
          .arg("-new-tab")
          .arg(url)
          .kill_on_drop(true)
          .output();
        // A browser that hangs never takes the link.
        let output = tokio::time::timeout(OPEN_URL_LIMIT, handed_over)
          .await
          .map_err(|_| "Camoufox did not take the link in time")?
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

    let profile_id_str = profile.id.to_string();
    if let Err(e) = PROXY_MANAGER
      .stop_proxy_by_profile_id(app_handle.clone(), &profile_id_str)
      .await
    {
      log::warn!("Proxy worker not stopped profile={profile_id_str} err=\"{e}\"");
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
            crate::proxy_storage::wait_for_exit(pid, Duration::from_millis(500)).await
              || force_kill(pid, &profile_path_str).await
          }
          (Some(pid), Ok(false) | Err(_)) => force_kill(pid, &profile_path_str).await,
          (None, Ok(stopped)) => stopped,
          (None, Err(e)) => {
            log::error!(
              "Camoufox stop failed profile={profile_id_str} id={} err=\"{e}\"",
              instance.id
            );
            false
          }
        }
      }
      Ok(None) => true,
      Err(e) => {
        log::error!("Camoufox process lookup failed profile={profile_id_str} err=\"{e}\"");
        false
      }
    };

    if !stopped {
      return Err(format!("Camoufox of profile {profile_id_str} may still be running").into());
    }

    self.finish_stop(&app_handle, profile).await
  }
}

/// Ask the browser to quit and wait for it to exit, so it saves its session;
/// SIGTERM, the fallback, leaves Firefox no time to.
async fn closed_gracefully(instance: &crate::camoufox_manager::CamoufoxLaunchResult) -> bool {
  let (Some(pid), Some(port)) = (instance.processId, instance.cdp_port) else {
    return false;
  };
  // The synchronizer's own session ends first, so it does not take the quit
  // for a browser that died.
  crate::synchronizer_bidi::release(port).await;
  if !crate::camoufox::quit::request_quit(port).await {
    return false;
  }
  for _ in 0..40 {
    if process_is_gone(pid) {
      return true;
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
  log::warn!("Camoufox still running after it was asked to quit, stopping it pid={pid}");
  false
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_device_without_a_graphics_card_gets_one_and_keeps_it() {
    let agent = "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:156.0) Gecko/20100101 Firefox/156.0";
    let bare = serde_json::json!({ "navigator.userAgent": agent, "canvas:seed": 7 }).to_string();
    let completed = updated_device(&bare, "v156.0", true).unwrap();
    let device: serde_json::Value = serde_json::from_str(&completed).unwrap();
    assert!(device["webGl:renderer"].is_string());
    assert_eq!(device["canvas:seed"], 7);
    assert_eq!(updated_device(&completed, "v156.0", true), None);
  }

  #[test]
  fn an_upgrade_updates_the_stored_user_agent_even_with_webgl_off() {
    let stored = serde_json::json!({
      "navigator.userAgent": "Mozilla/5.0 (X11; Linux x86_64; rv:158.0) Gecko/20100101 Firefox/158.0",
      "audio:seed": 1234,
      "screen.width": 1440,
      "timezone": "Asia/Tokyo"
    });
    let version = "v159.0-beta.44";
    let updated = updated_device(&stored.to_string(), version, false).unwrap();
    let mut expected = stored;
    expected["navigator.userAgent"] =
      "Mozilla/5.0 (X11; Linux x86_64; rv:159.0) Gecko/20100101 Firefox/159.0".into();
    assert_eq!(
      serde_json::from_str::<serde_json::Value>(&updated).unwrap(),
      expected
    );
    assert_eq!(updated_device(&updated, version, false), None);
  }
}
