//! Bookkeeping every engine Antidetect adds shares around a launch and a stop.

use super::BrowserRunner;
use crate::events;
use crate::profile::BrowserProfile;
use serde::Serialize;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Serialize)]
struct RunningChangedPayload {
  id: String,
  is_running: bool,
}

fn emit_running_changed(profile: &BrowserProfile, is_running: bool) {
  let payload = RunningChangedPayload {
    id: profile.id.to_string(),
    is_running,
  };
  if let Err(e) = events::emit("profile-running-changed", &payload) {
    log::warn!("Warning: Failed to emit profile running changed event: {e}");
  }
}

/// How long a launch waits for the location database a fresh install is still
/// downloading.
const LOCATION_DATABASE_WAIT: Duration = Duration::from_secs(150);

/// Make sure the database that turns an exit address into a timezone and a
/// language is there, starting or waiting out its download if it is not.
///
/// Without it a profile starts with this machine's own timezone and language
/// whatever its proxy, and nothing says so. A launch that depends on the
/// database therefore waits for it, and fails with a code when it does not
/// arrive, instead of going ahead unlocated.
pub(super) async fn require_location_database(
  app_handle: &tauri::AppHandle,
) -> Result<(), BoxError> {
  use crate::geoip_downloader::GeoIPDownloader;
  if GeoIPDownloader::is_geoip_database_available() {
    return Ok(());
  }
  log::info!("Waiting for the location database before launching");
  let arrived = tokio::time::timeout(LOCATION_DATABASE_WAIT, database_arrives(app_handle)).await;
  match arrived {
    Ok(true) => Ok(()),
    _ => Err(crate::backend_error("LOCATION_DATABASE_UNAVAILABLE").into()),
  }
}

/// Whether the database came. `false` as soon as waiting longer cannot help.
async fn database_arrives(app_handle: &tauri::AppHandle) -> bool {
  use crate::geoip_downloader::GeoIPDownloader;
  loop {
    // On its own task, so a launch that stops waiting leaves the download to
    // finish for the next one.
    let handle = app_handle.clone();
    let attempt = tauri::async_runtime::spawn(async move {
      GeoIPDownloader::instance()
        .download_geoip_database(&handle)
        .await
        .map_err(|e| e.to_string())
    })
    .await;
    if GeoIPDownloader::is_geoip_database_available() {
      return true;
    }
    let pause = match attempt {
      // Another caller is downloading it.
      Ok(Ok(())) => Duration::from_secs(2),
      Ok(Err(e)) => {
        log::warn!(
          "Location database download failed err=\"{}\"",
          crate::log_redaction::text(&e)
        );
        GeoIPDownloader::instance().retry_after()
      }
      Err(e) => {
        log::error!("Location database download task failed err=\"{e}\"");
        return false;
      }
    };
    if pause >= LOCATION_DATABASE_WAIT {
      return false;
    }
    tokio::time::sleep(pause.max(Duration::from_secs(2))).await;
  }
}

/// How long each try to learn a launch's own exit address may take. The second
/// one is for a proxy that only sets its exit up on the first connection.
const EXIT_PROBE_TIMEOUTS: [Duration; 2] = [Duration::from_secs(8), Duration::from_secs(12)];

/// Where sites will see a launch come from.
#[derive(Debug, Clone)]
pub(super) struct Exit {
  pub ip: String,
  pub place: crate::geolocation::Geolocation,
  source: Source,
}

impl Exit {
  /// The address, when this launch measured it for itself.
  pub fn measured_ip(&self) -> Option<String> {
    (self.source == Source::Measured).then(|| self.ip.clone())
  }
}

/// The exit of this launch and where it is, measured (`launch_route`) unless a
/// launch gate has measured it already.
///
/// An exit that cannot be measured is taken from the last check of the same
/// proxy, and one that is still unknown fails the launch: the browser would
/// show this computer's time zone, or the place of an earlier exit, beside the
/// proxy's address. Only a direct connection may come back unlocated.
pub(super) async fn located_exit(
  profile: &BrowserProfile,
  local_proxy: &crate::browser::ProxySettings,
) -> Result<Option<Exit>, BoxError> {
  let measured = match super::launch_route::take_measured_exit(&profile.id) {
    Some(ip) => Some((ip, Source::Measured)),
    None => match crate::fingerprint_consistency::cached_exit_ip(profile) {
      Some(ip) => Some((ip, Source::LaunchGate)),
      None => measured_exit(profile, local_proxy)
        .await
        .map(|ip| (ip, Source::Measured)),
    },
  };
  let last_check = || {
    let id = profile.proxy_id.as_deref()?;
    crate::proxy_manager::PROXY_MANAGER
      .get_cached_proxy_check(id)
      .filter(|check| check.is_valid)
      .map(|check| check.ip)
  };
  let routed = profile.proxy_id.is_some() || profile.vpn_id.is_some();
  let was_measured = measured.is_some();
  match choose_exit(measured, last_check, crate::geolocation::get_geolocation) {
    Some(exit) => {
      if exit.source == Source::LastCheck {
        log::warn!(
          "Exit taken from the proxy's last check profile={} measured={was_measured}",
          profile.id
        );
      }
      Ok(Some(exit))
    }
    None if routed => {
      log::warn!(
        "Launch refused, exit has no known place profile={} measured={was_measured}",
        profile.id
      );
      Err(crate::backend_error("EXIT_LOCATION_UNKNOWN").into())
    }
    None => {
      log::warn!("Direct connection not located profile={}", profile.id);
      Ok(None)
    }
  }
}

async fn measured_exit(
  profile: &BrowserProfile,
  local_proxy: &crate::browser::ProxySettings,
) -> Option<String> {
  for timeout in EXIT_PROBE_TIMEOUTS {
    let exit = super::launch_route::launch_exit(profile, local_proxy, timeout).await;
    if exit.is_some() {
      return exit;
    }
  }
  None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
  /// By this launch.
  Measured,
  /// By a launch gate, for this launch or one shortly before it.
  LaunchGate,
  LastCheck,
}

/// The first of the measured address and the last check's that has a place.
fn choose_exit<E>(
  measured: Option<(String, Source)>,
  last_check: impl FnOnce() -> Option<String>,
  place_of: impl Fn(&str) -> Result<crate::geolocation::Geolocation, E>,
) -> Option<Exit> {
  let located = |ip: String, source: Source| {
    let place = place_of(&ip).ok()?;
    Some(Exit { ip, place, source })
  };
  measured
    .and_then(|(ip, source)| located(ip, source))
    .or_else(|| located(last_check()?, Source::LastCheck))
}

pub(super) fn process_is_gone(pid: u32) -> bool {
  !crate::proxy_storage::is_process_running(pid)
}

/// Kill `pid` with the platform helper and report whether it is gone.
pub(super) async fn force_kill(pid: u32, profile_path: &str) -> bool {
  #[cfg(target_os = "macos")]
  let result =
    crate::platform_browser::macos::kill_browser_process_impl(pid, Some(profile_path)).await;
  #[cfg(target_os = "linux")]
  let result =
    crate::platform_browser::linux::kill_browser_process_impl(pid, Some(profile_path)).await;
  #[cfg(target_os = "windows")]
  let result = {
    let _ = profile_path;
    crate::platform_browser::windows::kill_browser_process_impl(pid).await
  };

  if let Err(e) = result {
    log::error!("Failed to force kill browser process {pid}: {e}");
    return false;
  }
  crate::proxy_storage::wait_for_exit(pid, Duration::from_millis(500)).await
}

/// Write what a launch found out onto the stored profile, and nothing else: a
/// launch takes up to minutes, and what the person or a sync changed meanwhile
/// stays. `before` is the profile the launch started from.
fn apply_launch(stored: &mut BrowserProfile, before: &BrowserProfile, launched: &BrowserProfile) {
  fn fingerprint(profile: &BrowserProfile) -> Option<&String> {
    profile.camoufox_config.as_ref()?.fingerprint.as_ref()
  }
  stored.process_id = launched.process_id;
  stored.last_launch = launched.last_launch;
  if fingerprint(launched) != fingerprint(before) && fingerprint(stored) == fingerprint(before) {
    stored.camoufox_config = launched.camoufox_config.clone();
  }
  if launched.fury_config != before.fury_config && stored.fury_config == before.fury_config {
    stored.fury_config = launched.fury_config.clone();
  }
}

impl BrowserRunner {
  /// Persist a successful launch and tell the UI the profile is running.
  /// `before` is the profile as the launch read it.
  pub(super) fn record_launch(
    &self,
    before: &BrowserProfile,
    profile: &mut BrowserProfile,
    process_id: u32,
  ) -> Result<(), BoxError> {
    profile.process_id = Some(process_id);
    profile.last_launch = Some(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs());
    let launched = profile.clone();
    *profile = self
      .profile_manager
      .update_stored(&profile.id, |stored| {
        apply_launch(stored, before, &launched);
        true
      })
      .map_err(|e| -> BoxError { e.to_string().into() })?;
    crate::profile::activity::launched(&profile.id.to_string());
    let _ = crate::tag_manager::TAG_MANAGER.lock().map(|tm| {
      let _ = tm.rebuild_from_profiles(&self.profile_manager.list_profiles().unwrap_or_default());
    });

    if let Err(e) = events::emit_empty("profiles-changed") {
      log::warn!("Warning: Failed to emit profiles-changed event: {e}");
    }
    if let Err(e) = events::emit("profile-updated", &*profile) {
      log::warn!("Warning: Failed to emit profile update event: {e}");
    }
    emit_running_changed(profile, true);
    Ok(())
  }

  /// Everything that follows a browser process actually going away: clear the
  /// stored PID, apply a pending engine update, tell the UI, and seal or drop
  /// the profile's data dir.
  pub(super) async fn finish_stop(
    &self,
    app_handle: &tauri::AppHandle,
    profile: &BrowserProfile,
  ) -> Result<(), BoxError> {
    // Saved immediately so a following version update (which re-reads the
    // profile from disk) sees the cleared PID. Only the PID changes: the
    // caller's copy is as old as the click on Stop, or as the launch.
    let mut updated_profile = self
      .profile_manager
      .update_stored(&profile.id, |stored| stored.process_id.take().is_some())
      .unwrap_or_else(|e| {
        // The browser is gone all the same, and its data still has to be
        // sealed or dropped below.
        log::error!(
          "Profile pid clear failed profile={} err=\"{e}\"",
          profile.id
        );
        BrowserProfile {
          process_id: None,
          ..profile.clone()
        }
      });

    if let Some(pending_update) = self
      .auto_updater
      .get_pending_update(&profile.browser, &profile.version)
      .ok()
      .flatten()
    {
      match self.profile_manager.update_profile_version(
        app_handle,
        &profile.id.to_string(),
        &pending_update.new_version,
      ) {
        Ok(after_update) => {
          updated_profile = after_update;
          if let Err(e) = self
            .auto_updater
            .dismiss_update_notification(&pending_update.id)
          {
            log::warn!("Warning: Failed to dismiss pending update notification: {e}");
          }
        }
        Err(e) => log::error!(
          "Pending update not applied profile={} err=\"{e}\"",
          profile.id
        ),
      }
    }
    if updated_profile.version == profile.version {
      if let Some(p) = self
        .auto_updater
        .update_profile_to_latest_installed(app_handle, &updated_profile)
      {
        updated_profile = p;
      }
    }

    if let Err(e) = events::emit("profile-updated", &updated_profile) {
      log::warn!("Warning: Failed to emit profile update event: {e}");
    }
    emit_running_changed(&updated_profile, false);

    if updated_profile.password_protected {
      crate::profile::password::complete_after_quit_and_wait(&updated_profile).await;
    }
    crate::profile::after_exit::settle(app_handle, &updated_profile).await;
    // The sync queued at launch runs once the profile is marked stopped. Every
    // stop of this engine passes here (the local APIs and Cookie Robot too),
    // not only the interface's Stop, so a shared profile's browsing reaches
    // the server right away.
    if let Some(scheduler) = crate::sync::get_global_scheduler() {
      scheduler
        .mark_profile_stopped(&profile.id.to_string())
        .await;
    }

    if let Ok(consolidated) = self
      .downloaded_browsers_registry
      .consolidate_browser_versions(app_handle)
    {
      for action in &consolidated {
        log::info!("Post-stop version consolidation: {action}");
      }
    }
    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::geolocation::{Geolocation, Locale};

  fn place(ip: &str) -> Result<Geolocation, ()> {
    let (region, timezone) = match ip {
      "203.0.113.7" => ("DE", "Europe/Berlin"),
      "198.51.100.4" => ("US", "America/New_York"),
      _ => return Err(()),
    };
    Ok(Geolocation {
      locale: Locale {
        language: "en".to_string(),
        region: Some(region.to_string()),
      },
      longitude: 0.0,
      latitude: 0.0,
      timezone: timezone.to_string(),
    })
  }

  fn choose(measured: Option<&str>, last_check: Option<&str>) -> Option<(String, Source)> {
    choose_exit(
      measured.map(|ip| (ip.to_string(), Source::Measured)),
      || last_check.map(str::to_string),
      place,
    )
    .map(|exit| (exit.place.timezone, exit.source))
  }

  #[test]
  fn a_launch_is_placed_where_its_exit_was_measured() {
    assert_eq!(
      choose(Some("203.0.113.7"), Some("198.51.100.4")),
      Some(("Europe/Berlin".to_string(), Source::Measured))
    );
  }

  #[test]
  fn an_exit_that_was_not_measured_or_has_no_place_falls_back_to_the_last_check() {
    let last = Some(("America/New_York".to_string(), Source::LastCheck));
    assert_eq!(choose(None, Some("198.51.100.4")), last);
    assert_eq!(choose(Some("192.0.2.1"), Some("198.51.100.4")), last);
  }

  #[test]
  fn only_an_address_this_launch_measured_is_its_own() {
    let own_address = |source| {
      let known = Some(("203.0.113.7".to_string(), source));
      let exit = choose_exit(known, || None, place).expect("a known place");
      exit.measured_ip()
    };
    assert_eq!(
      own_address(Source::Measured).as_deref(),
      Some("203.0.113.7")
    );
    assert_eq!(own_address(Source::LaunchGate), None);
    assert_eq!(own_address(Source::LastCheck), None);
  }

  #[test]
  fn an_exit_nobody_can_place_is_reported_not_guessed() {
    assert_eq!(choose(None, None), None);
    assert_eq!(choose(Some("192.0.2.1"), Some("192.0.2.2")), None);
  }
}

#[cfg(test)]
mod launch_record_tests {
  use super::*;
  use crate::camoufox_manager::CamoufoxConfig;

  fn camoufox(fingerprint: Option<&str>) -> BrowserProfile {
    BrowserProfile {
      id: uuid::Uuid::new_v4(),
      name: "Before".to_string(),
      browser: "camoufox".to_string(),
      camoufox_config: Some(CamoufoxConfig {
        fingerprint: fingerprint.map(str::to_string),
        ..Default::default()
      }),
      ..Default::default()
    }
  }

  #[test]
  fn what_changed_while_the_browser_started_stays() {
    let before = camoufox(None);
    let mut launched = camoufox(Some("drawn"));
    launched.process_id = Some(7);
    launched.last_launch = Some(70);
    let mut stored = before.clone();
    stored.name = "Renamed".to_string();
    stored.proxy_id = Some("other-proxy".to_string());

    apply_launch(&mut stored, &before, &launched);
    assert_eq!((stored.process_id, stored.last_launch), (Some(7), Some(70)));
    assert_eq!(stored.name, "Renamed");
    assert_eq!(stored.proxy_id.as_deref(), Some("other-proxy"));
    let fingerprint = stored.camoufox_config.unwrap().fingerprint;
    assert_eq!(fingerprint.as_deref(), Some("drawn"));
  }

  #[test]
  fn a_fingerprint_set_while_the_browser_started_is_not_replaced() {
    let before = camoufox(Some("old"));
    let launched = camoufox(Some("drawn"));
    let mut stored = camoufox(Some("set by the person"));
    apply_launch(&mut stored, &before, &launched);
    let fingerprint = stored.camoufox_config.unwrap().fingerprint;
    assert_eq!(fingerprint.as_deref(), Some("set by the person"));
  }
}
