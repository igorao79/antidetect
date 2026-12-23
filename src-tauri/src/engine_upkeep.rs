//! What Owl does to an installed Camoufox before a profile needs it (fork).
//!
//! Its hooks are written and the fonts this Mac does not need are deleted
//! (`camoufox::patch_build`), which every launch checks too. Done here, an
//! update of Owl frees the room at once and the first launch does not wait.

use crate::browser::{create_browser, BrowserType};
use crate::downloaded_browsers_registry::{is_installed, DownloadedBrowsersRegistry};
use std::path::PathBuf;

const CAMOUFOX: &str = "camoufox";

fn camoufox_executable(version: &str) -> Option<PathBuf> {
  let binaries = crate::app_dirs::binaries_dir();
  if !is_installed(&binaries, CAMOUFOX, version) {
    return None;
  }
  let dir = crate::engine_version::install_dir(&binaries, CAMOUFOX, version)?;
  create_browser(BrowserType::Camoufox)
    .get_executable_path(&dir)
    .ok()
}

async fn look_after(version: &str) {
  let Some(executable) = camoufox_executable(version) else {
    return;
  };
  let build = executable.clone();
  let patched = tokio::task::spawn_blocking(move || {
    crate::camoufox::profile_app::with_build_lock(|| crate::camoufox::patch_build(&build));
  })
  .await;
  if let Err(e) = patched {
    log::warn!("Camoufox upkeep failed err=\"{e}\"");
    return;
  }
  #[cfg(target_os = "macos")]
  match crate::camoufox::bundled_fonts::restore_missing(&executable).await {
    Ok(0) => {}
    Ok(count) => log::info!("Camoufox fonts restored count={count}"),
    Err(e) => log::warn!("Camoufox fonts not restored, tried again at the next start err=\"{e}\""),
  }
}

/// A build that has just been installed.
pub async fn after_install(browser: &str, version: &str) {
  if browser == CAMOUFOX {
    look_after(version).await;
  }
}

/// The builds that are there when Owl starts: this Owl may do more to them
/// than the last one, and macOS may have been updated in between.
pub async fn at_startup() {
  for version in DownloadedBrowsersRegistry::instance().get_downloaded_versions(CAMOUFOX) {
    look_after(&version).await;
  }
}
