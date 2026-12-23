//! Fury (anti-detect Chromium) launch, open-URL and stop paths of
//! `BrowserRunner` (fork).

use super::engine_common::{
  force_kill, located_exit, process_is_gone, require_location_database, Exit,
};
use super::{emit_launch_stage, exit_record, BrowserRunner};
use crate::fury::config::{self, ExitPlace};
use crate::fury::process::{self, LaunchRequest};
use crate::profile::BrowserProfile;
use crate::proxy_manager::PROXY_MANAGER;
use std::time::Duration;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// How long a browser gets to exit after `Browser.close` before it is killed.
const GRACEFUL_EXIT_TIMEOUT: Duration = Duration::from_secs(8);

/// Where this launch comes out, for the core's config. Empty only for a direct
/// connection that could not be located, which is where this computer is.
fn exit_place(exit: Option<Exit>, local_proxy_url: &str) -> ExitPlace {
  let Some(exit) = exit else {
    return ExitPlace::default();
  };
  crate::proxy_reconnect::note_launch_exit(
    Some(local_proxy_url),
    crate::proxy_reconnect::LaunchExit::Follows(crate::proxy_reconnect::ExitPlace::of(&exit.place)),
  );
  ExitPlace {
    timezone: Some(exit.place.timezone.clone()),
    locale: Some(exit.place.locale.as_string()),
    coordinates: Some((exit.place.latitude, exit.place.longitude)),
    ip: Some(exit.ip),
  }
}

/// The executable a launch runs: on macOS a per-profile clone of `Fury.app`
/// with the profile's name and icon, so each profile gets its own Dock tile
/// (`camoufox::profile_app`); elsewhere, or when no clone can be made, the
/// shared core.
async fn profile_executable(
  profile: &BrowserProfile,
  core: std::path::PathBuf,
) -> std::path::PathBuf {
  let profile_for_app = profile.clone();
  let source = core.clone();
  match tokio::task::spawn_blocking(move || {
    crate::camoufox::profile_app::prepare_profile_app(&profile_for_app, &source, || {})
  })
  .await
  {
    Ok(Ok(path)) => path,
    Ok(Err(e)) => {
      log::warn!(
        "Per-profile app unavailable, using Fury.app profile={} err=\"{e}\"",
        profile.id
      );
      core
    }
    Err(e) => {
      log::warn!(
        "Per-profile app task failed, using Fury.app profile={} err=\"{e}\"",
        profile.id
      );
      core
    }
  }
}

impl BrowserRunner {
  pub(super) async fn launch_fury_internal(
    &self,
    app_handle: tauri::AppHandle,
    profile: &BrowserProfile,
    startup: crate::profile::startup::Startup,
    remote_debugging_port: Option<u16>,
    headless: bool,
    gate: &crate::launch_gate::FingerprintGate,
  ) -> Result<BrowserProfile, BoxError> {
    let mut updated_profile = profile.clone();
    let stored = profile.fury_config.clone().unwrap_or_default();
    let fury_config = stored.completed();
    if fury_config != stored {
      updated_profile.fury_config = Some(fury_config.clone());
    }

    let executable = self.get_browser_executable_path(profile)?;
    match crate::fury::browser::remove_apple_double(&executable) {
      Ok(0) => {}
      Ok(removed) => log::info!("Fury core repaired removed_apple_double={removed}"),
      Err(e) => log::warn!("Fury core repair failed err=\"{e}\""),
    }
    let version = crate::fury::browser::core_version(&executable)
      .ok_or_else(|| -> BoxError { crate::backend_error("FURY_CORE_UNREADABLE").into() })?;
    let executable = profile_executable(profile, executable).await;

    require_location_database(&app_handle).await?;

    if super::launch_cancelled(&profile.id.to_string()) {
      return Err(crate::backend_error("LAUNCH_CANCELLED").into());
    }
    emit_launch_stage(profile, "network", None);
    // SOCKS5 sends name lookups through the proxy too; QUIC, which it cannot
    // carry, is switched off in the core.
    let mut network = self
      .prepare_launch_network(&app_handle, profile, gate, "socks5")
      .await?;
    let proxy_url = format!(
      "socks5://{}:{}",
      network.local_proxy.host, network.local_proxy.port
    );
    // Measured for a direct connection too: a system-wide VPN moves the
    // address sites see without the profile knowing.
    let exit = located_exit(profile, &network.local_proxy).await?;
    let measured_exit = exit.as_ref().and_then(Exit::measured_ip);
    let place = exit_place(exit, &proxy_url);
    let launch = config::launch_config(&fury_config, &place, &version)
      .map_err(|e| -> BoxError { e.into() })?;

    if profile.password_protected {
      crate::profile::password::prepare_for_launch(profile)
        .map_err(|e| -> BoxError { e.into() })?;
    } else if profile.ephemeral {
      crate::ephemeral_dirs::create_ephemeral_dir(&profile.id.to_string())
        .map_err(|e| -> BoxError { e.into() })?;
    }
    let profiles_dir = self.profile_manager.get_profiles_dir();
    let profile_data_path =
      crate::ephemeral_dirs::get_effective_profile_path(&updated_profile, &profiles_dir);
    std::fs::create_dir_all(&profile_data_path)?;
    crate::engine_version::check_profile_files("fury", &version.full, &profile_data_path)?;
    crate::protected_video::before_launch(profile, &profile_data_path).await;
    if let Some(bookmarks) = crate::group_bookmarks::bookmarks_for(profile) {
      if let Err(e) = crate::group_bookmarks::apply_managed_folder(&profile_data_path, &bookmarks) {
        log::warn!("Fury bookmarks not applied profile={} err={e}", profile.id);
      }
    }
    crate::fury::settings::write(&profile_data_path, &fury_config)
      .map_err(|e| -> BoxError { e.into() })?;
    let profile_path = profile_data_path.to_string_lossy().to_string();

    if super::launch_cancelled(&profile.id.to_string()) {
      return Err(crate::backend_error("LAUNCH_CANCELLED").into());
    }
    emit_launch_stage(profile, "extensions", None);
    let mut extension_paths = Vec::new();
    if updated_profile.extension_group_id.is_some() {
      let mgr = crate::extension_manager::EXTENSION_MANAGER.lock().unwrap();
      match mgr.install_extensions_for_profile(&updated_profile, &profile_data_path) {
        Ok(paths) => extension_paths = paths,
        Err(e) => log::warn!(
          "Fury extensions not installed profile={} err=\"{e}\"",
          profile.id
        ),
      }
    }

    let port = match remote_debugging_port {
      Some(port) => port,
      None => {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        listener.local_addr()?.port()
      }
    };

    if super::launch_cancelled(&profile.id.to_string()) {
      return Err(crate::backend_error("LAUNCH_CANCELLED").into());
    }
    emit_launch_stage(profile, "starting", None);
    let process = process::launch(LaunchRequest {
      executable: &executable,
      profile_path: &profile_path,
      profile_id: &profile.id.to_string(),
      config: &launch.core,
      ui_locale: &launch.ui_locale,
      proxy_url: &proxy_url,
      urls: &startup.urls,
      restore: startup.restore && !profile.ephemeral,
      remote_debugging_port: port,
      headless,
      ephemeral: profile.ephemeral,
      save_traffic: fury_config.save_traffic.unwrap_or(false),
      extension_paths: &extension_paths,
    })
    .await
    .map_err(|e| -> BoxError { e.into() })?;

    if let Err(error) = network.commit(&updated_profile.id.to_string(), process.pid) {
      force_kill(process.pid, &profile_path).await;
      return Err(error);
    }

    self.record_launch(profile, &mut updated_profile, process.pid)?;
    exit_record::after_launch(profile, updated_profile.last_launch, measured_exit);
    Ok(updated_profile)
  }

  pub(super) async fn open_url_in_fury(
    &self,
    profile: &BrowserProfile,
    url: &str,
  ) -> Result<(), BoxError> {
    let profiles_dir = self.profile_manager.get_profiles_dir();
    let profile_path = crate::ephemeral_dirs::get_effective_profile_path(profile, &profiles_dir);
    let running = process::find_running(&profile_path.to_string_lossy(), profile.process_id)
      .ok_or_else(|| -> BoxError { crate::backend_error("PROFILE_NOT_RUNNING").into() })?;
    let port = running
      .cdp_port
      .ok_or("Fury was started without a DevTools port")?;
    process::open_url(port, url).await.map_err(Into::into)
  }

  pub(super) async fn kill_fury_process(
    &self,
    app_handle: tauri::AppHandle,
    profile: &BrowserProfile,
  ) -> Result<(), BoxError> {
    let profiles_dir = self.profile_manager.get_profiles_dir();
    let profile_path = crate::ephemeral_dirs::get_effective_profile_path(profile, &profiles_dir)
      .to_string_lossy()
      .to_string();

    let profile_id = profile.id.to_string();
    if let Err(e) = PROXY_MANAGER
      .stop_proxy_by_profile_id(app_handle.clone(), &profile_id)
      .await
    {
      log::warn!("Proxy worker not stopped profile={profile_id} err=\"{e}\"");
    }

    if let Some(running) = process::find_running(&profile_path, profile.process_id) {
      // Ask first: a browser that exits on its own has written its cookies.
      let mut exited = false;
      if let Some(port) = running.cdp_port {
        match process::close_gracefully(port).await {
          Ok(()) => {
            for _ in 0..(GRACEFUL_EXIT_TIMEOUT.as_millis() / 250) {
              if process_is_gone(running.pid) {
                exited = true;
                break;
              }
              tokio::time::sleep(Duration::from_millis(250)).await;
            }
          }
          Err(e) => log::warn!(
            "Fury did not take Browser.close pid={} err=\"{e}\"",
            running.pid
          ),
        }
      }
      if !exited {
        log::warn!("Fury killed after no clean exit pid={}", running.pid);
        if !force_kill(running.pid, &profile_path).await && !process_is_gone(running.pid) {
          return Err(format!("Fury pid {} is still running", running.pid).into());
        }
      }
    }

    self.finish_stop(&app_handle, profile).await
  }
}
