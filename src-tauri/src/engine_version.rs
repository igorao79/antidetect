//! Which engine build a profile may open with (fork).
//!
//! A browser writes its profile in the format of its own version, and an older
//! one does not read a newer profile properly. So a profile moves up from one
//! engine version to the next and never down: not when another computer has an
//! older engine, not through an automation client, and not when the profile's
//! own files say that a newer engine used them last.

use crate::api_client::{is_version_newer, ApiClient};
use crate::app_dirs::is_plain_path_part;
use crate::auto_updater::AutoUpdater;
use crate::downloaded_browsers_registry::is_installed;
use crate::profile::BrowserProfile;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Whether Owl offers one version of this engine, written into the app, rather
/// than whatever a server lists.
pub fn is_pinned(browser: &str) -> bool {
  matches!(browser, "camoufox" | "fury")
}

/// The version a pinned engine is offered in on this machine, if it has a
/// build here.
pub fn pinned_version(browser: &str) -> Option<&'static str> {
  match browser {
    "camoufox" => ApiClient::camoufox_version(),
    "fury" => ApiClient::fury_version(),
    _ => None,
  }
}

/// Where a version of an engine is installed. `None` when either name could
/// not be one folder: a profile's version arrives from a server or an archive.
pub fn install_dir(binaries_dir: &Path, browser: &str, version: &str) -> Option<PathBuf> {
  (is_plain_path_part(browser) && is_plain_path_part(version))
    .then(|| binaries_dir.join(browser).join(version))
}

/// Refuses profile metadata from elsewhere whose engine version is not a plain
/// name. An empty one is what a profile without an engine carries.
pub fn check_metadata(profile: &BrowserProfile) -> Result<(), String> {
  if profile.version.is_empty() || is_plain_path_part(&profile.version) {
    return Ok(());
  }
  log::warn!(
    "Profile metadata refused, its engine version is not a version profile={}",
    profile.id
  );
  Err(crate::backend_error("ENGINE_VERSION_INVALID"))
}

/// Refuses to move a profile to an older engine than the one it is on.
pub fn check_move(profile: &BrowserProfile, version: &str) -> Result<(), String> {
  if is_version_newer(&profile.version, version) {
    return Err(older_than_profile(
      &profile.browser,
      &profile.version,
      version,
    ));
  }
  Ok(())
}

fn engine_name(browser: &str) -> &str {
  match browser {
    "camoufox" => "Camoufox",
    "fury" => "Fury",
    "wayfern" => "Wayfern",
    other => other,
  }
}

/// A version as a person reads it.
fn shown(version: &str) -> &str {
  version.strip_prefix('v').unwrap_or(version)
}

fn older_than_profile(browser: &str, used: &str, offered: &str) -> String {
  serde_json::json!({
    "code": "ENGINE_OLDER_THAN_PROFILE",
    "params": {
      "engine": engine_name(browser),
      "used": shown(used),
      "offered": shown(offered),
    }
  })
  .to_string()
}

/// What a launch does about a profile's engine.
#[derive(Debug, PartialEq, Eq)]
enum EngineStep {
  /// The profile's own version is here, or its engine is not pinned.
  Launch,
  /// A newer version is installed: the profile moves to it.
  MoveToInstalled,
  /// The version Owl offers has to be downloaded first.
  Download(String),
  /// Everything Owl can offer is older than what the profile has.
  TooOld(String),
}

fn engine_step(
  wanted: &str,
  wanted_installed: bool,
  latest_installed: Option<&str>,
  offered: Option<&str>,
) -> EngineStep {
  if wanted_installed {
    return EngineStep::Launch;
  }
  if latest_installed.is_some_and(|latest| is_version_newer(latest, wanted)) {
    return EngineStep::MoveToInstalled;
  }
  match offered {
    None => EngineStep::Launch,
    Some(offered) if is_version_newer(wanted, offered) => EngineStep::TooOld(offered.to_string()),
    Some(offered) => EngineStep::Download(offered.to_string()),
  }
}

/// The version to download for a profile whose own is not installed: the
/// pinned one where Owl pins the engine, `None` when that would be older.
pub fn version_to_download(browser: &str, wanted: &str) -> Option<String> {
  // A profile whose version is no version at all is refused at launch.
  if !is_plain_path_part(wanted) {
    return None;
  }
  if !is_pinned(browser) {
    return Some(wanted.to_string());
  }
  pinned_version(browser)
    .filter(|offered| !is_version_newer(wanted, offered))
    .map(str::to_string)
}

/// The profile on an engine that is installed here, checked before a browser
/// starts. A missing engine starts downloading, and the launch says so instead
/// of failing on a path.
pub fn on_installed_engine(
  app_handle: &tauri::AppHandle,
  profile: &BrowserProfile,
) -> Result<BrowserProfile, String> {
  if !is_pinned(&profile.browser) {
    return Ok(profile.clone());
  }
  check_metadata(profile)?;
  let updater = AutoUpdater::instance();
  let step = engine_step(
    &profile.version,
    is_installed(
      &crate::app_dirs::binaries_dir(),
      &profile.browser,
      &profile.version,
    ),
    updater
      .get_latest_installed_version(&profile.browser)
      .as_deref(),
    pinned_version(&profile.browser),
  );
  match step {
    EngineStep::Launch => Ok(profile.clone()),
    EngineStep::MoveToInstalled => updater
      .update_profile_to_latest_installed(app_handle, profile)
      .ok_or_else(|| {
        crate::backend_error_with_detail(
          "BROWSER_UPDATE_FAILED",
          "the profile could not move to the installed version",
        )
      }),
    EngineStep::TooOld(offered) => Err(older_than_profile(
      &profile.browser,
      &profile.version,
      &offered,
    )),
    EngineStep::Download(version) => {
      let error = serde_json::json!({
        "code": "ENGINE_DOWNLOADING",
        "params": { "engine": engine_name(&profile.browser), "version": shown(&version) }
      })
      .to_string();
      if !crate::downloader::is_downloading(&profile.browser, &version) {
        log::info!(
          "Launch waits for its engine profile={} browser={} version={version}",
          profile.id,
          profile.browser
        );
        // Its failure is logged and shown by the download itself.
        tauri::async_runtime::spawn(crate::downloader::download_browser(
          app_handle.clone(),
          profile.browser.clone(),
          version,
        ));
      }
      Err(error)
    }
  }
}

/// Whether an unpacked engine has the files Owl works with besides the
/// executable. Without Camoufox's autoconfig file the browser would start
/// without Owl's settings and hooks, and nothing would say so.
pub fn is_complete(browser: &str, install_dir: &Path) -> bool {
  if browser != "camoufox" {
    return true;
  }
  let Some(resources) = camoufox_resources(install_dir) else {
    return false;
  };
  crate::api_client::camoufox::config_file(&resources).is_file()
}

/// The folder with the resources of the Camoufox build in `install_dir`.
fn camoufox_resources(install_dir: &Path) -> Option<PathBuf> {
  if !cfg!(target_os = "macos") {
    return Some(install_dir.to_path_buf());
  }
  std::fs::read_dir(install_dir)
    .ok()?
    .flatten()
    .map(|entry| entry.path())
    .find(|path| path.extension().is_some_and(|ext| ext == "app"))
    .map(|app| app.join("Contents/Resources"))
}

/// `Version=` of a Camoufox build, e.g. `159.0-beta.44`.
fn camoufox_build_version(executable: &Path) -> Option<String> {
  let ini = crate::camoufox::resources_dir(executable)?.join("application.ini");
  value_in_ini(&std::fs::read_to_string(ini).ok()?, "Version")
}

fn value_in_ini(text: &str, key: &str) -> Option<String> {
  text.lines().find_map(|line| {
    let (name, value) = line.split_once('=')?;
    (name.trim() == key && !value.trim().is_empty()).then(|| value.trim().to_string())
  })
}

/// The engine version that last wrote this profile, as the browser recorded it.
fn last_used_version(browser: &str, profile_dir: &Path) -> Option<String> {
  match browser {
    // `LastVersion=159.0-beta.44_20261204081949/20261204081949`
    "camoufox" => {
      let text = std::fs::read_to_string(profile_dir.join("compatibility.ini")).ok()?;
      let recorded = value_in_ini(&text, "LastVersion")?;
      recorded.split('_').next().map(str::to_string)
    }
    // Chromium keeps the bare version in `Last Version`.
    "fury" => std::fs::read_to_string(profile_dir.join("Last Version"))
      .ok()
      .map(|text| text.trim().to_string())
      .filter(|version| !version.is_empty()),
    _ => None,
  }
}

/// Refuses a profile whose files a newer engine wrote. The stored version can
/// be behind them: the profile came from a backup, an archive or another
/// computer, or an earlier Owl moved it down.
pub fn check_profile_files(
  browser: &str,
  engine_version: &str,
  profile_dir: &Path,
) -> Result<(), String> {
  match last_used_version(browser, profile_dir) {
    Some(used) if is_version_newer(&used, engine_version) => {
      log::warn!("Launch refused, a newer engine used the profile browser={browser} used={used} engine={engine_version}");
      Err(older_than_profile(browser, &used, engine_version))
    }
    _ => Ok(()),
  }
}

/// The last step before Camoufox starts with a stored fingerprint: the profile
/// is not newer than the build, and the fingerprint names the build's own
/// Firefox version. The version was written when the profile was made, and a
/// page finds out by asking for a feature the named version did not have.
pub fn prepare_camoufox(
  fingerprint: &mut HashMap<String, serde_json::Value>,
  executable: &Path,
  profile_dir: &Path,
) -> Result<(), String> {
  if let Some(version) = camoufox_build_version(executable) {
    check_profile_files("camoufox", &version, profile_dir)?;
  }
  if let Some(major) = crate::camoufox::config::get_firefox_version(executable) {
    name_firefox_version(fingerprint, major);
  }
  Ok(())
}

fn name_firefox_version(fingerprint: &mut HashMap<String, serde_json::Value>, major: u32) {
  for value in fingerprint.values_mut() {
    let Some(text) = value.as_str() else {
      continue;
    };
    let named = crate::camoufox::config::replace_ff_version(text, major);
    if named != text {
      *value = serde_json::Value::String(named);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn profile(browser: &str, version: &str) -> BrowserProfile {
    BrowserProfile {
      id: uuid::Uuid::new_v4(),
      browser: browser.to_string(),
      version: version.to_string(),
      ..BrowserProfile::default()
    }
  }

  fn code(error: &str) -> String {
    serde_json::from_str::<serde_json::Value>(error).unwrap()["code"]
      .as_str()
      .unwrap()
      .to_string()
  }

  #[test]
  fn an_engine_folder_is_named_by_a_plain_version_only() {
    let root = Path::new("/binaries");
    assert_eq!(
      install_dir(root, "camoufox", "v159.0-beta.44"),
      Some(root.join("camoufox/v159.0-beta.44"))
    );
    for version in ["", "..", "../../profiles/x", "/tmp/x", "a\\b"] {
      assert_eq!(install_dir(root, "camoufox", version), None, "{version:?}");
    }
    assert_eq!(install_dir(root, "../x", "1"), None);
  }

  #[test]
  fn metadata_with_a_path_for_a_version_is_refused() {
    assert_eq!(check_metadata(&profile("fury", "0.9.1")), Ok(()));
    assert_eq!(check_metadata(&profile("fury", "")), Ok(()));
    let refused = check_metadata(&profile("fury", "../../profiles/x")).unwrap_err();
    assert_eq!(code(&refused), "ENGINE_VERSION_INVALID");
  }

  #[test]
  fn a_profile_is_never_moved_to_an_older_engine() {
    let stored = profile("camoufox", "v159.0-beta.44");
    assert_eq!(check_move(&stored, "v159.0-beta.44"), Ok(()));
    assert_eq!(check_move(&stored, "v159.0-beta.52"), Ok(()));
    let refused = check_move(&stored, "v156.0.1-beta.36").unwrap_err();
    assert_eq!(code(&refused), "ENGINE_OLDER_THAN_PROFILE");
    assert!(refused.contains("\"used\":\"159.0-beta.44\""), "{refused}");
  }

  #[test]
  fn a_launch_goes_up_downloads_or_says_the_engine_is_too_old() {
    use EngineStep::*;
    let pin = Some("v159.0-beta.44");
    assert_eq!(
      engine_step("v156.0.1-beta.36", true, None, pin),
      Launch,
      "an installed version runs even when a newer one is offered"
    );
    assert_eq!(
      engine_step("v156.0.1-beta.36", false, Some("v159.0-beta.44"), pin),
      MoveToInstalled
    );
    assert_eq!(
      engine_step("v156.0.1-beta.36", false, Some("v150.0-beta.40"), pin),
      Download("v159.0-beta.44".into())
    );
    assert_eq!(
      engine_step("v159.0-beta.44", false, None, pin),
      Download("v159.0-beta.44".into())
    );
    assert_eq!(
      engine_step("v159.0-beta.52", false, Some("v159.0-beta.44"), pin),
      TooOld("v159.0-beta.44".into())
    );
    assert_eq!(engine_step("1.0", false, None, None), Launch);
  }

  #[test]
  fn a_missing_pinned_engine_is_replaced_by_the_offered_version() {
    let Some(pin) = pinned_version("camoufox") else {
      return;
    };
    assert_eq!(
      version_to_download("camoufox", "v135.0.1-beta.24").as_deref(),
      Some(pin)
    );
    assert_eq!(version_to_download("camoufox", pin).as_deref(), Some(pin));
    assert_eq!(version_to_download("camoufox", "v999.0-beta.1"), None);
    assert_eq!(
      version_to_download("wayfern", "155.0.1.2").as_deref(),
      Some("155.0.1.2")
    );
    assert_eq!(version_to_download("wayfern", "../x"), None);
    assert_eq!(version_to_download("camoufox", "../x"), None);
  }

  #[test]
  fn files_a_newer_engine_wrote_are_not_opened() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
      check_profile_files("camoufox", "159.0-beta.44", dir.path()),
      Ok(())
    );
    let compatibility = |version: &str| {
      std::fs::write(
        dir.path().join("compatibility.ini"),
        format!("[Compatibility]\nLastVersion={version}_20261204081949/20261204081949\nLastOSABI=Darwin_aarch64-gcc3\n"),
      )
      .unwrap();
    };
    for older_or_same in ["156.0.1-beta.36", "159.0-beta.9", "159.0-beta.44"] {
      compatibility(older_or_same);
      assert_eq!(
        check_profile_files("camoufox", "159.0-beta.44", dir.path()),
        Ok(()),
        "{older_or_same}"
      );
    }
    for newer in ["159.0-beta.52", "162.0.2-beta.1"] {
      compatibility(newer);
      let refused = check_profile_files("camoufox", "159.0-beta.44", dir.path()).unwrap_err();
      assert_eq!(code(&refused), "ENGINE_OLDER_THAN_PROFILE", "{newer}");
    }

    std::fs::write(dir.path().join("Last Version"), "159.0.8154.59").unwrap();
    assert_eq!(
      check_profile_files("fury", "159.0.8154.59", dir.path()),
      Ok(())
    );
    assert!(check_profile_files("fury", "158.0.8127.89", dir.path()).is_err());
  }

  /// A build laid out as on this platform, with `files` in its resources.
  fn build(dir: &Path, files: &[(&str, &str)]) -> PathBuf {
    let (executable, resources) = if cfg!(target_os = "macos") {
      (
        dir.join("Camoufox.app/Contents/MacOS/camoufox"),
        dir.join("Camoufox.app/Contents/Resources"),
      )
    } else {
      (dir.join("camoufox"), dir.to_path_buf())
    };
    std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&resources).unwrap();
    std::fs::write(&executable, b"").unwrap();
    for (name, text) in files {
      std::fs::write(resources.join(name), text).unwrap();
    }
    executable
  }

  #[test]
  fn a_build_without_its_config_file_is_not_complete() {
    let bare = tempfile::tempdir().unwrap();
    build(bare.path(), &[]);
    assert!(!is_complete("camoufox", bare.path()));
    for config in ["camoufox.cfg", "camoucat.cfg"] {
      let dir = tempfile::tempdir().unwrap();
      build(dir.path(), &[(config, "//\n")]);
      assert!(is_complete("camoufox", dir.path()), "{config}");
    }
    assert!(is_complete("fury", bare.path()));
  }

  #[test]
  fn a_stored_fingerprint_names_the_firefox_that_runs() {
    let dir = tempfile::tempdir().unwrap();
    let executable = build(
      dir.path(),
      &[("application.ini", "[App]\nVersion=159.0-beta.44\n")],
    );
    let old = "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:156.0) Gecko/20100101 Firefox/156.0";
    let mut fingerprint = HashMap::from([
      ("navigator.userAgent".to_string(), serde_json::json!(old)),
      ("headers.User-Agent".to_string(), serde_json::json!(old)),
      (
        "navigator.appVersion".to_string(),
        serde_json::json!("5.0 (Windows)"),
      ),
      ("screen.width".to_string(), serde_json::json!(1560)),
      ("canvas:seed".to_string(), serde_json::json!(156_156)),
    ]);
    let before = fingerprint.clone();

    prepare_camoufox(&mut fingerprint, &executable, dir.path()).unwrap();

    let new = "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:159.0) Gecko/20100101 Firefox/159.0";
    assert_eq!(fingerprint["navigator.userAgent"], new);
    assert_eq!(fingerprint["headers.User-Agent"], new);
    for untouched in ["navigator.appVersion", "screen.width", "canvas:seed"] {
      assert_eq!(fingerprint[untouched], before[untouched], "{untouched}");
    }
  }
}
