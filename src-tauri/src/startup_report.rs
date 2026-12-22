//! What went wrong where nobody was looking (fork): data files that had to be
//! set aside, profiles whose metadata cannot be read, a previous run that did
//! not end by itself, and Quick profiles left without an answer. The window
//! asks for it once it is open (`use-startup-report.ts`) and shows one notice.

use crate::profile::{BrowserProfile, ProfileManager};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use uuid::Uuid;

const RUN_MARKER_FILE: &str = "running.json";

/// A data file that could not be read and was put aside, not deleted.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DamagedFile {
  pub name: String,
  pub kept_as: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DamagedProfile {
  pub id: Uuid,
  /// The name a local copy remembers.
  pub name: Option<String>,
  /// Whether a local copy holds settings to put back.
  pub repairable: bool,
}

/// Left by a run in the data folder and removed when it ends by itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunMarker {
  pub pid: u32,
  #[serde(default)]
  pub pid_start_time: Option<u64>,
  pub version: String,
  pub started_at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WaitingQuickProfile {
  pub id: Uuid,
  pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StartupReport {
  pub crashed_run: Option<RunMarker>,
  pub damaged_files: Vec<DamagedFile>,
  pub damaged_profiles: Vec<DamagedProfile>,
  pub quick_profiles: Vec<WaitingQuickProfile>,
}

#[derive(Default)]
struct Noted {
  crashed_run: Option<RunMarker>,
  damaged_files: Vec<DamagedFile>,
}

static NOTED: Mutex<Noted> = Mutex::new(Noted {
  crashed_run: None,
  damaged_files: Vec::new(),
});

fn noted() -> std::sync::MutexGuard<'static, Noted> {
  NOTED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Called by `app_dirs::set_aside_damaged`.
pub fn note_damaged_file(name: &str, kept: &Path) {
  noted().damaged_files.push(DamagedFile {
    name: name.to_string(),
    kept_as: kept.display().to_string(),
  });
  // A file can turn out damaged long after the window asked.
  if let Err(e) = crate::events::emit_empty("startup-report-changed") {
    log::debug!("Event emit failed event=startup-report-changed err=\"{e}\"");
  }
}

fn run_marker_path() -> PathBuf {
  crate::app_dirs::data_dir().join(RUN_MARKER_FILE)
}

/// Mark this run as started, and remember the one before when its mark is
/// still there although its process is gone.
pub fn begin_run(version: &str) {
  let previous = std::fs::read(run_marker_path())
    .ok()
    .and_then(|bytes| serde_json::from_slice::<RunMarker>(&bytes).ok())
    .filter(|run| !crate::proxy_storage::process_identity_matches(run.pid, run.pid_start_time));
  if let Some(run) = previous {
    log::warn!(
      "Previous run did not end by itself version={} pid={} started_at={}",
      run.version,
      run.pid,
      run.started_at
    );
    noted().crashed_run = Some(run);
  }
  let pid = std::process::id();
  let marker = RunMarker {
    pid,
    pid_start_time: crate::proxy_storage::resolve_process_start_time(pid),
    version: version.to_string(),
    started_at: crate::proxy_manager::now_secs(),
  };
  let path = run_marker_path();
  let written = path
    .parent()
    .map_or(Ok(()), std::fs::create_dir_all)
    .and_then(|()| serde_json::to_vec(&marker).map_err(std::io::Error::from))
    .and_then(|json| crate::app_dirs::write_owner_only_cache(&path, &json));
  if let Err(e) = written {
    log::warn!("Run marker write failed err=\"{e}\"");
  }
}

/// The run ends by itself: nothing to tell at the next start.
pub fn end_run() {
  let _ = std::fs::remove_file(run_marker_path());
}

/// Every panic of the app goes to its log: started from the Finder or a menu
/// nobody sees stderr, and a panicked background task just stops, with the
/// window looking as if all was well.
pub fn log_panics() {
  let default_hook = std::panic::take_hook();
  std::panic::set_hook(Box::new(move |info| {
    log::error!("{}", panic_line(info));
    default_hook(info);
  }));
}

fn panic_line(info: &std::panic::PanicHookInfo<'_>) -> String {
  let message = info
    .payload()
    .downcast_ref::<&str>()
    .map(|text| (*text).to_string())
    .or_else(|| info.payload().downcast_ref::<String>().cloned())
    .unwrap_or_else(|| "unknown".to_string());
  let location = info
    .location()
    .map(|at| format!("{}:{}:{}", at.file(), at.line(), at.column()))
    .unwrap_or_else(|| "unknown".to_string());
  let thread = std::thread::current();
  // One line: the backtrace of a release names addresses only, which the
  // symbols kept beside the release resolve.
  let backtrace = std::backtrace::Backtrace::force_capture()
    .to_string()
    .lines()
    .map(str::trim)
    .collect::<Vec<_>>()
    .join(" | ");
  format!(
    "Panicked thread=\"{}\" at={location} err=\"{}\" backtrace=\"{backtrace}\"",
    thread.name().unwrap_or("unnamed"),
    message.replace('\n', " ")
  )
}

fn quick_profiles_waiting(
  profiles: Vec<BrowserProfile>,
  is_running: impl Fn(&BrowserProfile) -> bool,
) -> Vec<WaitingQuickProfile> {
  profiles
    .into_iter()
    .filter(|profile| crate::profile::quick::is_quick(profile) && !is_running(profile))
    .map(|profile| WaitingQuickProfile {
      id: profile.id,
      name: profile.name,
    })
    .collect()
}

fn damaged_profiles(manager: &ProfileManager) -> Vec<DamagedProfile> {
  manager
    .damaged_profile_ids()
    .into_iter()
    .map(|id| {
      let copy = crate::local_backups::newest_settings_of(id);
      DamagedProfile {
        id,
        repairable: copy.is_some(),
        name: copy.map(|profile| profile.name),
      }
    })
    .collect()
}

#[tauri::command]
pub async fn get_startup_report() -> Result<StartupReport, String> {
  crate::STARTUP_SCAN_DONE.wait().await;
  crate::profile::manager::run_blocking(|| {
    let manager = ProfileManager::instance();
    // Listing first: reading a store is what finds it damaged.
    let profiles = manager.list_profiles().unwrap_or_default();
    let damaged_profiles = damaged_profiles(manager);
    let quick_profiles =
      quick_profiles_waiting(profiles, crate::profile::trash::is_running_locally);
    let noted = noted();
    StartupReport {
      crashed_run: noted.crashed_run.clone(),
      damaged_files: noted.damaged_files.clone(),
      damaged_profiles,
      quick_profiles,
    }
  })
  .await
  .map_err(|e| crate::coded_failure("INTERNAL_ERROR", e))
}

/// The person has read the notice. Damaged profiles are found again as long as
/// they are there; only what happened once is forgotten.
#[tauri::command]
pub fn dismiss_startup_report() {
  let mut noted = noted();
  noted.crashed_run = None;
  noted.damaged_files.clear();
}

fn damaged_profile_folder(profile_id: &str) -> Result<(Uuid, PathBuf), String> {
  let id = Uuid::parse_str(profile_id).map_err(|_| crate::backend_error("INVALID_PROFILE_ID"))?;
  let manager = ProfileManager::instance();
  if !manager.damaged_profile_ids().contains(&id) {
    return Err(crate::backend_error("PROFILE_NOT_FOUND"));
  }
  Ok((id, manager.get_profiles_dir().join(id.to_string())))
}

#[tauri::command]
pub async fn show_damaged_profile_folder(profile_id: String) -> Result<(), String> {
  let (_, folder) = damaged_profile_folder(&profile_id)?;
  tauri_plugin_opener::reveal_item_in_dir(folder)
    .map_err(|e| crate::coded_failure("INTERNAL_ERROR", e))
}

/// Put the settings its newest local copy remembers back into a damaged
/// profile. Its browser data is not touched, and the damaged file stays beside
/// the new one.
#[tauri::command]
pub async fn repair_damaged_profile(profile_id: String) -> Result<BrowserProfile, String> {
  let _launch = crate::browser_runner::lock_profile_launch(&profile_id).await;
  crate::profile::manager::run_blocking(move || repair(&profile_id))
    .await
    .map_err(|e| crate::coded_failure("INTERNAL_ERROR", e))?
}

fn repair(profile_id: &str) -> Result<BrowserProfile, String> {
  let (id, folder) = damaged_profile_folder(profile_id)?;
  let failed = |e: &dyn std::fmt::Display| {
    crate::backend_error_with_detail("PROFILE_REPAIR_FAILED", e.to_string())
  };
  let mut profile = crate::local_backups::newest_settings_of(id)
    .ok_or_else(|| crate::backend_error("PROFILE_REPAIR_NO_COPY"))?;
  profile.process_id = None;
  let metadata = folder.join("metadata.json");
  let damaged = std::fs::read(&metadata).map_err(|e| failed(&e))?;
  crate::app_dirs::keep_damaged(&metadata, &damaged, &"repaired from a local copy")
    .map_err(|e| failed(&e))?;
  let manager = ProfileManager::instance();
  manager.save_profile(&profile).map_err(|e| failed(&e))?;
  log::info!("Damaged profile repaired from a local copy profile={id}");
  if let Err(e) = crate::events::emit_empty("profiles-changed") {
    log::warn!("Event emit failed event=profiles-changed err=\"{e}\"");
  }
  Ok(profile)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_run_that_did_not_end_by_itself_is_noticed_once() {
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(temp.path().to_path_buf());

    // A run that ends by itself leaves no mark.
    begin_run("v1");
    assert!(run_marker_path().exists());
    end_run();
    assert!(!run_marker_path().exists());

    // One that was killed leaves its mark, naming a process that is gone.
    let killed = RunMarker {
      pid: u32::MAX - 1,
      pid_start_time: Some(1),
      version: "v1".to_string(),
      started_at: 7,
    };
    std::fs::write(run_marker_path(), serde_json::to_vec(&killed).unwrap()).unwrap();
    begin_run("v2");
    assert_eq!(noted().crashed_run, Some(killed));
    dismiss_startup_report();
    assert_eq!(noted().crashed_run, None);
    let own: RunMarker =
      serde_json::from_slice(&std::fs::read(run_marker_path()).unwrap()).unwrap();
    assert_eq!((own.pid, own.version.as_str()), (std::process::id(), "v2"));
  }

  #[test]
  fn a_panic_becomes_one_line_with_its_place_and_thread() {
    let line = std::sync::Arc::new(Mutex::new(String::new()));
    let seen = line.clone();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
      if std::thread::current().name() == Some("status-loop") {
        *seen.lock().unwrap() = panic_line(info);
      }
    }));
    let _ = std::thread::Builder::new()
      .name("status-loop".to_string())
      .spawn(|| panic!("no such\nprofile"))
      .unwrap()
      .join();
    std::panic::set_hook(previous);
    let line = line.lock().unwrap().clone();
    assert!(line.contains("thread=\"status-loop\""), "{line}");
    assert!(line.contains("startup_report.rs:"), "{line}");
    assert!(line.contains("err=\"no such profile\""), "{line}");
    assert_eq!(line.lines().count(), 1, "{line}");
  }

  #[test]
  fn a_quick_profile_left_by_an_earlier_run_waits_for_an_answer() {
    let quick = BrowserProfile {
      id: Uuid::new_v4(),
      name: "Quick 1".to_string(),
      temporary: true,
      ..Default::default()
    };
    let one_time = BrowserProfile {
      ephemeral: true,
      id: Uuid::new_v4(),
      ..quick.clone()
    };
    let regular = BrowserProfile {
      temporary: false,
      id: Uuid::new_v4(),
      ..quick.clone()
    };
    let all = vec![quick.clone(), one_time, regular];
    let waiting = quick_profiles_waiting(all.clone(), |_| false);
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].id, quick.id);
    assert!(quick_profiles_waiting(all, |_| true).is_empty());
  }

  #[test]
  fn a_damaged_profile_gets_its_settings_back_and_keeps_its_data() {
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(temp.path().to_path_buf());
    let manager = ProfileManager::instance();
    let profile = BrowserProfile {
      id: Uuid::new_v4(),
      name: "Shop".to_string(),
      browser: "camoufox".to_string(),
      ..Default::default()
    };
    manager.save_profile(&profile).unwrap();
    let folder = manager.get_profiles_dir().join(profile.id.to_string());
    std::fs::create_dir_all(folder.join("profile")).unwrap();
    std::fs::write(folder.join("profile/cookies.sqlite"), "logins").unwrap();
    assert!(manager.damaged_profile_ids().is_empty());

    crate::local_backups::snapshot_for_test(&profile);
    std::fs::write(folder.join("metadata.json"), "{\"id\":").unwrap();
    let found = damaged_profiles(manager);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, profile.id);
    assert_eq!(found[0].name.as_deref(), Some("Shop"));
    assert!(found[0].repairable);

    let repaired = repair(&profile.id.to_string()).unwrap();
    assert_eq!(repaired.name, "Shop");
    assert!(manager.damaged_profile_ids().is_empty());
    assert_eq!(
      manager.find_profile(&profile.id.to_string()).unwrap().name,
      "Shop"
    );
    assert_eq!(
      std::fs::read_to_string(folder.join("profile/cookies.sqlite")).unwrap(),
      "logins"
    );
    // The damaged file is kept, and asking again is refused.
    assert!(std::fs::read_dir(&folder).unwrap().any(|entry| entry
      .unwrap()
      .file_name()
      .to_string_lossy()
      .starts_with("metadata.json.damaged-")));
    assert!(repair(&profile.id.to_string())
      .unwrap_err()
      .contains("PROFILE_NOT_FOUND"));
  }
}
