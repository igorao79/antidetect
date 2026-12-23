//! One copy of Widevine for all profiles of this Mac (fork).
//!
//! Widevine is Google's module for protected video (Netflix, Spotify). Neither
//! engine comes with it: each profile downloads its own, some 20 MB through its
//! own proxy, and a Quick profile does so at every start. A page can ask whether
//! it is there, so going without it is no way to save that.
//!
//! When a browser has stopped, the module it downloaded is kept beside the app's
//! caches, and a profile that has none gets a copy before its next start (an
//! APFS clone, which takes no room). The browser then finds it installed, and
//! still asks for a newer version as it always does. Only the module travels:
//! what a site stores through it stays in the profile.
//!
//! The kept copy is run by every profile, and a profile's folder can come from
//! another member of an Owl server. So only the module's own files are taken,
//! the library has to be signed by Google as Widevine, which macOS checks, and
//! to carry the version it is said to be. On other systems nothing is shared.

use crate::profile::{BrowserProfile, ProfileManager};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};

const CACHE_DIR: &str = "protected-video";
/// Widevine by Google LLC, as Apple signs its developer certificate.
const GOOGLE: &str = "=identifier \"libwidevinecdm\" and anchor apple generic \
  and certificate leaf[subject.OU] = \"EQHXZ8M8AV\"";
const LIBRARY: &str = "libwidevinecdm.dylib";
const MANIFEST: &str = "manifest.json";
/// Where a module has files: Firefox puts all of them in one folder, Chromium
/// keeps the libraries by architecture.
const FOLDERS: [&str; 4] = [
  "",
  "_metadata",
  "_platform_specific/mac_arm64",
  "_platform_specific/mac_x64",
];
const FILES: [&str; 7] = [
  MANIFEST,
  "manifest.fingerprint",
  "verified_contents.json",
  "LICENSE",
  "LICENSE.txt",
  LIBRARY,
  "libwidevinecdm.dylib.sig",
];

/// Where an engine keeps the module inside a profile's data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Place {
  engine: &'static str,
  folder: &'static str,
  /// Firefox writes what it installed into the preferences, and removes a
  /// module they do not mention.
  prefs: bool,
}

const PLACES: [Place; 2] = [
  Place {
    engine: "fury",
    folder: "WidevineCdm",
    prefs: false,
  },
  Place {
    engine: "camoufox",
    folder: "gmp-widevinecdm",
    prefs: true,
  },
];

/// The preferences Firefox describes an installed module with. Not the times
/// of its checks: a profile asks for a newer one at its own time.
const MODULE_PREFS: [&str; 3] = [
  "media.gmp-widevinecdm.version",
  "media.gmp-widevinecdm.abi",
  "media.gmp-widevinecdm.hashValue",
];
const MODULE_PREFS_FILE: &str = "prefs.js";

fn place_of(engine: &str) -> Option<Place> {
  PLACES
    .into_iter()
    .find(|place| cfg!(target_os = "macos") && place.engine == engine)
}

fn kept_dir(place: Place) -> PathBuf {
  crate::app_dirs::cache_dir()
    .join(CACHE_DIR)
    .join(place.engine)
}

/// One module moves at a time: a kept one is replaced by a newer, and must not
/// go while it is being copied for a profile.
static MOVING: Mutex<()> = Mutex::new(());

/// `4.10.3112.0` in the order of its numbers. Four of them, or it is no version
/// of Widevine's.
fn version_numbers(name: &str) -> Option<[u32; 4]> {
  let numbers: Option<Vec<u32>> = name.split('.').map(|part| part.parse().ok()).collect();
  numbers?.try_into().ok()
}

/// A module on disk.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Module {
  numbers: [u32; 4],
  version: String,
  path: PathBuf,
}

impl Module {
  /// Whole as far as its manifest tells: a browser makes the folder before
  /// anything has arrived for it.
  fn at(path: PathBuf) -> Option<Self> {
    let version = path.file_name()?.to_str()?.to_string();
    path.join(MANIFEST).is_file().then_some(())?;
    Some(Self {
      numbers: version_numbers(&version)?,
      version,
      path,
    })
  }

  fn newest_in(folder: &Path) -> Option<Self> {
    let versions = std::fs::read_dir(folder).ok()?;
    versions
      .filter_map(Result::ok)
      .filter_map(|entry| Self::at(entry.path()))
      .max()
  }
}

/// The module a profile's browser uses, with what `prefs.js` says of it.
fn installed(place: Place, data: &Path) -> Option<(Module, String)> {
  let folder = data.join(place.folder);
  if !place.prefs {
    return Some((Module::newest_in(&folder)?, String::new()));
  }
  let (version, prefs) = module_prefs(data)?;
  Some((Module::at(folder.join(version))?, prefs))
}

fn signed_by_google(library: &Path) -> bool {
  Command::new("/usr/bin/codesign")
    .args(["--verify", "--strict", "-R", GOOGLE])
    .arg(library)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .status()
    .is_ok_and(|status| status.success())
}

/// How a library for this computer's processor begins (Mach-O, 64 bits).
const PROGRAM: [u8; 8] = if cfg!(target_arch = "aarch64") {
  [0xcf, 0xfa, 0xed, 0xfe, 0x0c, 0, 0, 0x01]
} else {
  [0xcf, 0xfa, 0xed, 0xfe, 0x07, 0, 0, 0x01]
};

/// Whether a module is what its folder says: its manifest has that version, and
/// so has every library, which is Google's, one of them for this computer.
fn is_googles(module: &Path, version: &str) -> bool {
  let manifest = std::fs::read(module.join(MANIFEST)).unwrap_or_default();
  let manifest: serde_json::Value = serde_json::from_slice(&manifest).unwrap_or_default();
  if manifest["version"].as_str() != Some(version) {
    return false;
  }
  // A string of its own in the library, not a part of another.
  let written = format!("\0{version}\0");
  let mut runs_here = false;
  for folder in FOLDERS {
    let library = module.join(folder).join(LIBRARY);
    if !library.exists() {
      continue;
    }
    let bytes = std::fs::read(&library).unwrap_or_default();
    let has_version = bytes
      .windows(written.len())
      .any(|part| part == written.as_bytes());
    if !has_version || !signed_by_google(&library) {
      return false;
    }
    runs_here |= bytes.starts_with(&PROGRAM);
  }
  runs_here
}

/// What a profile's `prefs.js` says of its module: its version, and the lines
/// for another one's. `None` when something is not there, or is not what Firefox
/// writes: the file may come from another computer, and must not bring other
/// preferences along.
fn module_prefs(data: &Path) -> Option<(String, String)> {
  let prefs = std::fs::read_to_string(data.join(MODULE_PREFS_FILE)).ok()?;
  let value = |key: &str| {
    let start = format!("user_pref(\"{key}\", \"");
    let value = prefs
      .lines()
      .find_map(|line| line.strip_prefix(&start)?.strip_suffix("\");"))?;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    (!value.is_empty() && value.chars().all(plain)).then_some(value)
  };
  let version = value(MODULE_PREFS[0])?.to_string();
  let lines = MODULE_PREFS
    .iter()
    .map(|key| Some(format!("user_pref(\"{key}\", \"{}\");\n", value(key)?)))
    .collect::<Option<String>>()?;
  Some((version, lines))
}

/// Copy a module's own files (APFS clones) beside `to` and rename them there
/// once `trusted` has seen the copy, so that nobody meets half of one or one
/// that was changed after the check.
fn copy_module(from: &Path, to: &Path, trusted: impl Fn(&Path) -> bool) -> std::io::Result<()> {
  let parent = to.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
  std::fs::create_dir_all(parent)?;
  let staged = tempfile::Builder::new()
    .prefix(".owl-")
    .tempdir_in(parent)?;
  let copy = staged.path().join("module");
  for folder in FOLDERS {
    for file in FILES {
      let source = from.join(folder).join(file);
      if std::fs::symlink_metadata(&source).is_ok_and(|m| m.is_file()) {
        std::fs::create_dir_all(copy.join(folder))?;
        std::fs::copy(&source, copy.join(folder).join(file))?;
      }
    }
  }
  if !trusted(&copy) {
    return Err(std::io::Error::other("not a Widevine of Google's"));
  }
  std::fs::rename(&copy, to)
}

/// The preferences kept beside a module.
fn kept_prefs(kept: &Path, version: &str) -> PathBuf {
  kept.join(format!("{version}.prefs"))
}

/// Keep the module in `data` for the other profiles, when it is newer than the
/// kept one. Returns its version.
fn keep(place: Place, data: &Path, trusted: impl Fn(&Path, &str) -> bool) -> Option<String> {
  let _moving = MOVING.lock().unwrap_or_else(PoisonError::into_inner);
  let kept = kept_dir(place);
  let (module, prefs) = installed(place, data)?;
  let earlier = Module::newest_in(&kept);
  if earlier
    .as_ref()
    .is_some_and(|earlier| earlier.numbers >= module.numbers)
  {
    return None;
  }
  // Written first: a module counts as kept once its own folder is there.
  let written = std::fs::create_dir_all(&kept)
    .and_then(|()| std::fs::write(kept_prefs(&kept, &module.version), prefs))
    .and_then(|()| {
      copy_module(&module.path, &kept.join(&module.version), |copy| {
        trusted(copy, &module.version)
      })
    });
  if let Err(e) = written {
    let _ = std::fs::remove_file(kept_prefs(&kept, &module.version));
    log::warn!("Widevine not kept engine={} err=\"{e}\"", place.engine);
    return None;
  }
  if let Some(earlier) = earlier {
    let _ = std::fs::remove_file(kept_prefs(&kept, &earlier.version));
    let _ = std::fs::remove_dir_all(earlier.path);
  }
  Some(module.version)
}

/// Give the profile whose data is in `data` the kept module, when it has none.
/// Returns the version it got.
fn offer(place: Place, data: &Path) -> Option<String> {
  if installed(place, data).is_some() {
    return None;
  }
  let _moving = MOVING.lock().unwrap_or_else(PoisonError::into_inner);
  let kept = kept_dir(place);
  let module = Module::newest_in(&kept)?;
  let folder = data.join(place.folder);
  let given = (|| {
    // Half installed, or another version than the preferences name (they sync,
    // the module does not): the browser would not use it.
    if folder.is_dir() {
      std::fs::remove_dir_all(&folder)?;
    }
    copy_module(&module.path, &folder.join(&module.version), |_| true)?;
    if place.prefs {
      describe(
        data,
        &std::fs::read_to_string(kept_prefs(&kept, &module.version))?,
      )?;
    }
    Ok::<(), std::io::Error>(())
  })();
  match given {
    Ok(()) => Some(module.version),
    Err(e) => {
      let _ = std::fs::remove_dir_all(folder);
      log::warn!("Widevine not given engine={} err=\"{e}\"", place.engine);
      None
    }
  }
}

/// Put the module's preferences into a profile's `prefs.js`.
fn describe(data: &Path, module_prefs: &str) -> std::io::Result<()> {
  let path = data.join(MODULE_PREFS_FILE);
  let current = match std::fs::read_to_string(&path) {
    Ok(current) => current,
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
    Err(e) => return Err(e),
  };
  let others = current
    .lines()
    .filter(|line| !line.starts_with("user_pref(\"media.gmp-widevinecdm."));
  let all: Vec<&str> = others.chain(module_prefs.lines()).collect();
  crate::camoufox::write_atomically(&path, all.join("\n") + "\n")
}

/// Before a launch: the kept module for a profile without one. `data` is where
/// this launch has the profile's data.
pub async fn before_launch(profile: &BrowserProfile, data: &Path) {
  let Some(place) = place_of(&profile.browser) else {
    return;
  };
  let data = data.to_path_buf();
  let given = tokio::task::spawn_blocking(move || offer(place, &data)).await;
  if let Ok(Some(version)) = given {
    log::info!("Widevine given profile={} version={version}", profile.id);
  }
}

/// After a browser has stopped: its module for the other profiles. Not from a
/// profile under a password, whose data is sealed by now.
pub async fn after_exit(profile: &BrowserProfile) {
  let Some(place) = place_of(&profile.browser).filter(|_| !profile.password_protected) else {
    return;
  };
  let data = crate::ephemeral_dirs::get_effective_profile_path(
    profile,
    &ProfileManager::instance().get_profiles_dir(),
  );
  let kept = tokio::task::spawn_blocking(move || keep(place, &data, is_googles)).await;
  if let Ok(Some(version)) = kept {
    log::info!("Widevine kept profile={} version={version}", profile.id);
  }
}

/// What two profiles of an engine go through: the first has stopped, the second
/// is about to start. For the live tests, with real modules.
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn hand_on(engine: &str, first: &Path, second: &Path) -> Option<String> {
  let place = place_of(engine)?;
  keep(place, first, is_googles)?;
  offer(place, second)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
  use super::*;

  const FURY: Place = PLACES[0];
  const CAMOUFOX: Place = PLACES[1];

  fn cache() -> (tempfile::TempDir, crate::app_dirs::TestDirGuard) {
    let dir = tempfile::tempdir().unwrap();
    let guard = crate::app_dirs::set_test_cache_dir(dir.path().to_path_buf());
    (dir, guard)
  }

  /// A profile's data with a module of this version in it.
  fn data_with(place: Place, version: &str) -> tempfile::TempDir {
    let data = tempfile::tempdir().unwrap();
    let module = data.path().join(place.folder).join(version);
    let library = module.join("_platform_specific/mac_arm64").join(LIBRARY);
    std::fs::create_dir_all(library.parent().unwrap()).unwrap();
    std::fs::write(library, version).unwrap();
    std::fs::write(module.join("manifest.json"), "{}").unwrap();
    if place.prefs {
      let prefs = format!(
        "user_pref(\"browser.startup.page\", 3);\n\
         user_pref(\"media.gmp-widevinecdm.abi\", \"aarch64-gcc3\");\n\
         user_pref(\"media.gmp-widevinecdm.hashValue\", \"abc\");\n\
         user_pref(\"media.gmp-widevinecdm.lastUpdate\", 1797000000);\n\
         user_pref(\"media.gmp-widevinecdm.version\", \"{version}\");\n"
      );
      std::fs::write(data.path().join(MODULE_PREFS_FILE), prefs).unwrap();
    }
    data
  }

  fn version_in(place: Place, data: &Path) -> Option<String> {
    Some(installed(place, data)?.0.version)
  }

  #[test]
  fn a_profile_without_the_module_gets_the_newest_kept_one() {
    let _cache = cache();
    let new = tempfile::tempdir().unwrap();
    assert_eq!(offer(FURY, new.path()), None, "nothing is kept yet");

    for version in ["4.10.2934.0", "4.10.3112.0", "4.9.9999.0"] {
      keep(FURY, data_with(FURY, version).path(), |_, _| true);
    }
    assert_eq!(offer(FURY, new.path()).as_deref(), Some("4.10.3112.0"));
    assert_eq!(version_in(FURY, new.path()).as_deref(), Some("4.10.3112.0"));
    let kept = std::fs::read_dir(kept_dir(FURY)).unwrap().count();
    assert_eq!(kept, 2, "one module and its preferences, no older ones");
  }

  #[test]
  fn only_a_whole_version_counts() {
    assert_eq!(version_numbers("4.10.3112.0"), Some([4, 10, 3112, 0]));
    for name in [
      "9",
      "4.10.3112",
      "4.10.3112.0.1",
      "4.10.x.0",
      ".owl-abc",
      "",
    ] {
      assert_eq!(version_numbers(name), None, "{name}");
    }
  }

  #[test]
  fn a_profile_keeps_the_module_it_has() {
    let _cache = cache();
    keep(FURY, data_with(FURY, "4.10.3112.0").path(), |_, _| true);
    let own = data_with(FURY, "4.10.2934.0");
    assert_eq!(offer(FURY, own.path()), None);
    assert_eq!(version_in(FURY, own.path()).as_deref(), Some("4.10.2934.0"));
  }

  #[test]
  fn firefox_is_told_of_the_module_in_its_preferences() {
    let _cache = cache();
    keep(
      CAMOUFOX,
      data_with(CAMOUFOX, "4.10.3112.0").path(),
      |_, _| true,
    );
    let new = tempfile::tempdir().unwrap();
    std::fs::write(new.path().join("prefs.js"), "user_pref(\"a.b\", true);\n").unwrap();

    assert_eq!(offer(CAMOUFOX, new.path()).as_deref(), Some("4.10.3112.0"));

    let prefs = std::fs::read_to_string(new.path().join("prefs.js")).unwrap();
    assert!(prefs.contains("user_pref(\"a.b\", true);"), "{prefs}");
    assert!(prefs.contains("user_pref(\"media.gmp-widevinecdm.version\", \"4.10.3112.0\");"));
    assert!(prefs.contains("widevinecdm.abi") && prefs.contains("widevinecdm.hashValue"));
    assert!(
      !prefs.contains("lastUpdate") && !prefs.contains("startup.page"),
      "{prefs}"
    );
  }

  #[test]
  fn a_module_the_preferences_do_not_mention_is_replaced() {
    let _cache = cache();
    keep(
      CAMOUFOX,
      data_with(CAMOUFOX, "4.10.3112.0").path(),
      |_, _| true,
    );
    let data = data_with(CAMOUFOX, "4.10.2934.0");
    assert_eq!(offer(CAMOUFOX, data.path()), None, "it has its own");

    std::fs::remove_file(data.path().join("prefs.js")).unwrap();
    assert_eq!(offer(CAMOUFOX, data.path()).as_deref(), Some("4.10.3112.0"));
    let versions = std::fs::read_dir(data.path().join("gmp-widevinecdm")).unwrap();
    assert_eq!(versions.count(), 1);
    assert_eq!(
      version_in(CAMOUFOX, data.path()).as_deref(),
      Some("4.10.3112.0")
    );
  }

  #[test]
  fn preferences_that_came_from_another_computer_do_not_hide_a_missing_module() {
    let _cache = cache();
    let newer = data_with(CAMOUFOX, "4.10.3112.0");
    keep(CAMOUFOX, newer.path(), |_, _| true);
    let data = data_with(CAMOUFOX, "4.10.2934.0");
    std::fs::copy(newer.path().join("prefs.js"), data.path().join("prefs.js")).unwrap();
    assert_eq!(offer(CAMOUFOX, data.path()).as_deref(), Some("4.10.3112.0"));
  }

  #[test]
  fn only_the_modules_own_files_are_copied() {
    let _cache = cache();
    let data = data_with(FURY, "4.10.3112.0");
    let module = data.path().join("WidevineCdm/4.10.3112.0");
    std::fs::write(module.join("else.dylib"), "x").unwrap();
    std::os::unix::fs::symlink("/bin/ls", module.join(LIBRARY)).unwrap();
    keep(FURY, data.path(), |_, _| true);
    let kept = kept_dir(FURY).join("4.10.3112.0");
    assert!(kept
      .join("_platform_specific/mac_arm64")
      .join(LIBRARY)
      .is_file());
    assert!(!kept.join("else.dylib").exists());
    assert!(std::fs::symlink_metadata(kept.join(LIBRARY)).is_err());
  }

  #[test]
  fn a_module_firefox_has_not_finished_installing_is_not_kept() {
    let _cache = cache();
    let data = data_with(CAMOUFOX, "4.10.3112.0");
    std::fs::remove_file(data.path().join("prefs.js")).unwrap();
    assert_eq!(keep(CAMOUFOX, data.path(), |_, _| true), None);
    assert_eq!(offer(CAMOUFOX, tempfile::tempdir().unwrap().path()), None);
  }

  #[test]
  fn preferences_of_another_kind_do_not_travel_with_the_module() {
    let _cache = cache();
    let data = data_with(CAMOUFOX, "4.10.3112.0");
    let prefs = std::fs::read_to_string(data.path().join("prefs.js")).unwrap();
    let smuggled = prefs.replace(
      "\"abc\");",
      "\"abc\"); user_pref(\"network.proxy.type\", 0);",
    );
    assert_ne!(prefs, smuggled);
    std::fs::write(data.path().join("prefs.js"), smuggled).unwrap();
    assert_eq!(keep(CAMOUFOX, data.path(), |_, _| true), None);
  }

  #[test]
  fn a_module_google_has_not_signed_reaches_no_other_profile() {
    let _cache = cache();
    let data = data_with(FURY, "4.10.3112.0");
    assert_eq!(keep(FURY, data.path(), is_googles), None);
    // Signed, but another program by somebody else.
    let library = data
      .path()
      .join("WidevineCdm/4.10.3112.0/_platform_specific/mac_arm64")
      .join(LIBRARY);
    std::fs::copy("/bin/ls", library).unwrap();
    assert_eq!(keep(FURY, data.path(), is_googles), None);
    assert_eq!(offer(FURY, tempfile::tempdir().unwrap().path()), None);
    assert_eq!(std::fs::read_dir(kept_dir(FURY)).unwrap().count(), 0);
  }

  /// Opt-in, with a real module: `OWL_WIDEVINE=<a WidevineCdm folder>`.
  #[test]
  fn a_real_module_is_kept_under_its_own_version_only() {
    let Some(real) = std::env::var_os("OWL_WIDEVINE") else {
      return;
    };
    let manifest = std::fs::read(Path::new(&real).join(MANIFEST)).unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
    let version = manifest["version"].as_str().unwrap();
    assert!(is_googles(Path::new(&real), version));
    assert!(!is_googles(Path::new(&real), "9999.10.3112.0"));

    // The same library under a version of the profile's own making.
    let data = tempfile::tempdir().unwrap();
    let module = data.path().join("WidevineCdm/0.3112.0.0");
    copy_module(Path::new(&real), &module, |_| true).unwrap();
    std::fs::write(module.join(MANIFEST), r#"{"version":"0.3112.0.0"}"#).unwrap();
    assert!(!is_googles(&module, "0.3112.0.0"));
  }
}
