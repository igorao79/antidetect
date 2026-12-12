//! Where an unpacked Fury core keeps its executable and its Chromium version.
//!
//! The macOS archive unpacks to `Fury.app`; the Windows one to `Fury\`, a
//! Chromium layout whose browser is `chrome.exe` beside `chrome.dll` and a
//! `<version>.manifest`.

use super::config::CoreVersion;
use crate::browser::Browser;
use std::path::{Path, PathBuf};

pub struct FuryBrowser;

#[cfg(target_os = "macos")]
fn executable_in(install_dir: &Path) -> PathBuf {
  install_dir.join("Fury.app/Contents/MacOS/Fury")
}

#[cfg(not(target_os = "macos"))]
fn executable_in(install_dir: &Path) -> PathBuf {
  install_dir.join("Fury").join("chrome.exe")
}

/// Whether the core at `executable` is whole: on Windows a lone `.exe` without
/// its libraries cannot start.
fn is_complete(executable: &Path) -> bool {
  if !executable.is_file() {
    return false;
  }
  if cfg!(target_os = "macos") {
    return true;
  }
  executable
    .parent()
    .is_some_and(|dir| dir.join("chrome.dll").is_file())
}

impl Browser for FuryBrowser {
  fn get_executable_path(&self, install_dir: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let executable = executable_in(install_dir);
    if executable.is_file() {
      Ok(executable)
    } else {
      Err(format!("Fury core not found in {}", install_dir.display()).into())
    }
  }

  fn is_version_downloaded(&self, version: &str, binaries_dir: &Path) -> bool {
    is_complete(&executable_in(&binaries_dir.join("fury").join(version)))
  }

  fn prepare_executable(&self, _executable_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    Ok(())
  }
}

/// The first entry of `dir` whose name, less `suffix`, is a Chromium version.
fn version_named_in(dir: &Path, suffix: &str) -> Option<CoreVersion> {
  std::fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
    let name = entry.file_name();
    CoreVersion::parse(name.to_str()?.strip_suffix(suffix)?)
  })
}

/// The Chromium version of the core `executable` belongs to. The config must
/// name the version the core is, or the user agent would not match it.
pub fn core_version(executable: &Path) -> Option<CoreVersion> {
  if cfg!(target_os = "macos") {
    // Fury.app/Contents/MacOS/Fury -> Contents/Frameworks/Fury Framework.framework/Versions/<v>
    let contents = executable.parent()?.parent()?;
    version_named_in(
      &contents.join("Frameworks/Fury Framework.framework/Versions"),
      "",
    )
  } else {
    version_named_in(executable.parent()?, ".manifest")
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_version_comes_from_the_core_layout() {
    let dir = tempfile::tempdir().unwrap();
    if cfg!(target_os = "macos") {
      let exe = dir.path().join("Fury.app/Contents/MacOS/Fury");
      std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
      std::fs::write(&exe, b"").unwrap();
      let versions = dir
        .path()
        .join("Fury.app/Contents/Frameworks/Fury Framework.framework/Versions");
      std::fs::create_dir_all(versions.join("Current")).unwrap();
      std::fs::create_dir_all(versions.join("158.0.8127.89")).unwrap();
      assert_eq!(
        core_version(&exe).map(|v| v.full),
        Some("158.0.8127.89".to_string())
      );
      assert!(FuryBrowser.get_executable_path(dir.path()).is_ok());
    } else {
      let exe = dir.path().join("Fury/chrome.exe");
      std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
      std::fs::write(&exe, b"").unwrap();
      std::fs::write(dir.path().join("Fury/158.0.8127.89.manifest"), b"").unwrap();
      assert_eq!(core_version(&exe).map(|v| v.major), Some(158));
    }
  }

  #[test]
  fn an_empty_directory_is_not_a_downloaded_core() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!FuryBrowser.is_version_downloaded("0.9.1", dir.path()));
    assert!(FuryBrowser.get_executable_path(dir.path()).is_err());
  }
}
