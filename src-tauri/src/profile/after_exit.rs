//! What a profile is owed once its browser has gone, for the engines
//! Antidetect adds. Wayfern does the same inline in `browser_runner.rs`.

use crate::profile::{BrowserProfile, ProfileManager};
use crate::proxy_manager::PROXY_MANAGER;

/// Clean up after `profile`'s browser, whether the app stopped it or the user
/// closed its window: drop the in-memory data of an ephemeral profile, clear
/// the browsing data of one set to clear on close, remove unpacked extension
/// code, and delete a temporary profile for good (a quick profile is announced instead).
pub(crate) async fn settle(app_handle: &tauri::AppHandle, profile: &BrowserProfile) {
  let id = profile.id.to_string();
  crate::profile::activity::stopped(&id);
  crate::protected_video::after_exit(profile).await;
  if profile.ephemeral && !profile.password_protected {
    crate::ephemeral_dirs::remove_ephemeral_dir(&id);
  }
  if profile.ephemeral {
    // The visited domains are counted on disk, outside the profile. The
    // worker writes them once more as it stops, so it goes first.
    if let Err(e) = PROXY_MANAGER
      .stop_proxy_by_profile_id(app_handle.clone(), &id)
      .await
    {
      log::warn!("Proxy worker not stopped profile={id} err=\"{e}\"");
    }
    crate::traffic_stats::delete_traffic_stats(&id);
  }
  if keeps_nothing(profile) {
    forget_browser_output(&id);
  }
  keep_crashed_session(profile);
  crate::profile::clear_on_close::clear_profile_browsing_data(profile).await;
  crate::extension_manager::ExtensionManager::cleanup_unpacked_for_profile(&id);

  if profile.temporary {
    // A quick profile stays until the person says whether to keep it.
    if crate::profile::quick::is_quick(profile) {
      crate::profile::quick::announce_stopped(profile);
      return;
    }
    match ProfileManager::instance().delete_profile_permanently(app_handle, &id) {
      Ok(()) => log::info!("Temporary profile deleted profile={id}"),
      Err(e) => log::warn!("Temporary profile not deleted profile={id} err=\"{e}\""),
    }
  }
}

/// The same for the profiles in `ids`, whose browsers ended while the app was
/// closed. A profile that is launching or running again is left to its own
/// stop, and a temporary one to the startup sweep that knows them.
pub(crate) async fn settle_exited_while_closed(app_handle: &tauri::AppHandle, ids: Vec<String>) {
  for id in ids {
    let Some(_launch) = crate::browser_runner::try_lock_profile_launch(&id).await else {
      continue;
    };
    let Ok(profile) = ProfileManager::instance().find_profile(&id) else {
      continue;
    };
    if owed_a_settling(&profile, crate::proxy_storage::is_process_running) {
      settle(app_handle, &profile).await;
    }
  }
}

fn owed_a_settling(profile: &BrowserProfile, is_running: impl Fn(u32) -> bool) -> bool {
  !profile.temporary && !profile.process_id.is_some_and(is_running)
}

/// Whether the person asked for nothing of a run to stay behind.
fn keeps_nothing(profile: &BrowserProfile) -> bool {
  profile.ephemeral || profile.temporary || profile.clear_on_close
}

/// The files the browsers of a profile print to, those of the run before
/// included.
fn browser_output(profile_id: &str) -> impl Iterator<Item = std::path::PathBuf> + '_ {
  ["camoufox", "fury"]
    .into_iter()
    .flat_map(move |engine| crate::diagnostics::browser_stderr_files(engine, profile_id))
}

/// Remove what the browsers of a profile printed.
pub(crate) fn forget_browser_output(profile_id: &str) {
  if uuid::Uuid::parse_str(profile_id).is_err() {
    return;
  }
  for log in browser_output(profile_id) {
    match std::fs::remove_file(&log) {
      Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
        log::warn!("Browser output not removed profile={profile_id} err=\"{e}\"")
      }
      _ => {}
    }
  }
}

fn keep_crashed_session(profile: &BrowserProfile) {
  if profile.browser != "camoufox" || profile.password_protected || keeps_nothing(profile) {
    return;
  }
  let path = crate::ephemeral_dirs::get_effective_profile_path(
    profile,
    &ProfileManager::instance().get_profiles_dir(),
  );
  match crate::camoufox::session_files::keep_after_crash(&path) {
    Ok(true) => log::info!("Session of a crashed browser kept profile={}", profile.id),
    Ok(false) => {}
    Err(e) => log::warn!(
      "Session of a crashed browser not kept profile={} err=\"{e}\"",
      profile.id
    ),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn browsers_that_ended_while_the_app_was_closed_are_settled_once_they_are_gone() {
    let profile = BrowserProfile {
      process_id: Some(42),
      ..Default::default()
    };
    assert!(owed_a_settling(&profile, |_| false));
    assert!(!owed_a_settling(&profile, |_| true));
    let temporary = BrowserProfile {
      temporary: true,
      ..profile
    };
    assert!(!owed_a_settling(&temporary, |_| false));
  }

  #[test]
  fn what_a_browser_printed_goes_with_its_profile() {
    let id = uuid::Uuid::new_v4().to_string();
    let logs: Vec<_> = browser_output(&id).collect();
    assert_eq!(logs.len(), 4);
    for log in &logs {
      std::fs::write(log, "https://visited.example").unwrap();
    }
    forget_browser_output(&id);
    assert!(logs.iter().all(|log| !log.exists()));
    forget_browser_output(&id);
  }
}
