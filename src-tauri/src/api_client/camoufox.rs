//! The Camoufox build Owl launches: one release of daijro/camoucat (the
//! project was called daijro/camoufox until its beta.45), pinned like Fury's.
//!
//! Following the project's newest release would hand every user a build nobody
//! had tried with Owl, and a release list only reaches back so far. A pinned
//! tag is the build Owl was tested with, stays downloadable, and its archives
//! are checked against the SHA-256 written here.
//!
//! Moving to another build is a change of `PINNED` alone: the version, the
//! names its files go by and the digests GitHub reports for its assets.

use super::ApiClient;
use std::path::{Path, PathBuf};

const RELEASE_URL: &str = "https://github.com/daijro/camoucat/releases/download";

/// What the files of a build are called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildNames {
  /// First part of an archive's name, `<prefix>-<version>-<os>.<arch>.zip`.
  pub archive_prefix: &'static str,
  /// The executable inside the macOS app and beside the Linux libraries;
  /// Linux also carries `<executable>-bin`, Windows `<executable>.exe`.
  pub executable: &'static str,
  /// The Firefox autoconfig file that Owl's hooks are written into.
  pub config: &'static str,
}

/// Builds up to beta.44.
pub const CAMOUFOX: BuildNames = BuildNames {
  archive_prefix: "camoufox",
  executable: "camoufox",
  config: "camoufox.cfg",
};

/// Builds from beta.45 on.
pub const CAMOUCAT: BuildNames = BuildNames {
  archive_prefix: "camoucat",
  executable: "camoucat",
  config: "camoucat.cfg",
};

/// Every name a build on disk may go by, whatever is pinned: an installed
/// build outlives a change of the pin.
pub const KNOWN_NAMES: [BuildNames; 2] = [CAMOUFOX, CAMOUCAT];

struct Release {
  version: &'static str,
  names: BuildNames,
  /// `(os, arch, archive slot, SHA-256)` per supported platform.
  archives: [(&'static str, &'static str, &'static str, &'static str); 5],
}

const PINNED: Release = Release {
  version: "v159.0-beta.44",
  names: CAMOUFOX,
  archives: [
    (
      "macos",
      "arm64",
      "mac.arm64",
      "c4a14d86df43703913247d82fe48878a1bc64e36580cdcf5f977c2badc3a4ff4",
    ),
    (
      "macos",
      "x64",
      "mac.x86_64",
      "24ca247ab1be5497327c5fdf5fc12e1a872139f2d9dc152e45d50601749ada66",
    ),
    (
      "windows",
      "x64",
      "win.x86_64",
      "2a552b3c3d9947b848b3ef84d915f9a391c24b769bf417d2962c9f551b3b5c1f",
    ),
    (
      "linux",
      "x64",
      "lin.x86_64",
      "2fb6566b9a4b6ad649d5e0dd800b83b658180ba36ff5e2bef86a28783763a727",
    ),
    (
      "linux",
      "arm64",
      "lin.arm64",
      "4e011e49359427fa9f462a60560730f562a2f87043f927bae3154310e98999ea",
    ),
  ],
};

/// The pinned build's archive for one platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CamoufoxArchive {
  pub filename: String,
  pub url: String,
  pub sha256: &'static str,
}

fn archive_of(release: &Release, os: &str, arch: &str, version: &str) -> Option<CamoufoxArchive> {
  if version != release.version {
    return None;
  }
  let (_, _, slot, sha256) = release
    .archives
    .iter()
    .find(|(for_os, for_arch, _, _)| *for_os == os && *for_arch == arch)?;
  let filename = format!(
    "{}-{}-{slot}.zip",
    release.names.archive_prefix,
    version.trim_start_matches('v')
  );
  Some(CamoufoxArchive {
    url: format!("{RELEASE_URL}/{version}/{filename}"),
    filename,
    sha256,
  })
}

impl ApiClient {
  /// The Camoufox version Owl offers, if there is a build for this machine.
  pub fn camoufox_version() -> Option<&'static str> {
    let (os, arch) = Self::get_platform_info();
    archive_of(&PINNED, &os, &arch, PINNED.version).map(|_| PINNED.version)
  }

  /// The archive of `version` for this machine; only the pinned one has one.
  pub fn camoufox_archive(version: &str) -> Option<CamoufoxArchive> {
    let (os, arch) = Self::get_platform_info();
    archive_of(&PINNED, &os, &arch, version)
  }
}

/// Whether a file or process name is the build's own executable or one of its
/// variants (`camoufox`, `camoufox-bin`, `camoucat.exe`).
pub fn is_build_executable(name: &str) -> bool {
  let name = name.to_ascii_lowercase();
  KNOWN_NAMES
    .iter()
    .any(|names| name.starts_with(names.executable))
}

/// The autoconfig file of the build whose resources are in `resources`. A
/// build without one gets the pinned build's name, so whoever reads or writes
/// it reports a path that means something.
pub fn config_file(resources: &Path) -> PathBuf {
  KNOWN_NAMES
    .iter()
    .map(|names| resources.join(names.config))
    .find(|path| path.is_file())
    .unwrap_or_else(|| resources.join(PINNED.names.config))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn only_the_pinned_build_is_offered_and_it_comes_from_its_tag() {
    let mac = archive_of(&PINNED, "macos", "arm64", "v159.0-beta.44").expect("a Mac build");
    assert_eq!(mac.filename, "camoufox-159.0-beta.44-mac.arm64.zip");
    assert_eq!(
      mac.url,
      "https://github.com/daijro/camoucat/releases/download/v159.0-beta.44/camoufox-159.0-beta.44-mac.arm64.zip"
    );
    for (os, arch, end) in [
      ("macos", "x64", "-mac.x86_64.zip"),
      ("windows", "x64", "-win.x86_64.zip"),
      ("linux", "x64", "-lin.x86_64.zip"),
      ("linux", "arm64", "-lin.arm64.zip"),
    ] {
      let archive = archive_of(&PINNED, os, arch, PINNED.version).expect("a build");
      assert!(archive.filename.ends_with(end), "{}", archive.filename);
    }
    assert_eq!(
      archive_of(&PINNED, "windows", "arm64", PINNED.version),
      None
    );
    assert_eq!(
      archive_of(&PINNED, "macos", "arm64", "v159.0-beta.52"),
      None
    );
    assert_eq!(
      archive_of(&PINNED, "macos", "arm64", "v156.0.1-beta.36"),
      None
    );
  }

  #[test]
  fn every_pinned_digest_is_a_sha256_of_its_own() {
    let digests: std::collections::HashSet<_> =
      PINNED.archives.iter().map(|(_, _, _, sha)| *sha).collect();
    assert_eq!(digests.len(), PINNED.archives.len());
    for sha in digests {
      assert_eq!(sha.len(), 64);
      assert!(sha
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    }
  }

  #[test]
  fn a_renamed_build_needs_only_another_pin() {
    let renamed = Release {
      version: "v159.0-beta.52",
      names: CAMOUCAT,
      archives: PINNED.archives,
    };
    let archive = archive_of(&renamed, "windows", "x64", "v159.0-beta.52").expect("a build");
    assert_eq!(archive.filename, "camoucat-159.0-beta.52-win.x86_64.zip");
  }

  #[test]
  fn executables_and_config_files_are_known_by_both_names() {
    for name in [
      "camoufox",
      "camoufox-bin",
      "camoufox.exe",
      "Camoucat.exe",
      "camoucat-bin",
    ] {
      assert!(is_build_executable(name), "{name}");
    }
    assert!(!is_build_executable("XUL"));
    assert!(!is_build_executable("plugin-container.exe"));

    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
      config_file(dir.path()),
      dir.path().join(PINNED.names.config)
    );
    std::fs::write(dir.path().join("camoucat.cfg"), "//\n").unwrap();
    assert_eq!(config_file(dir.path()), dir.path().join("camoucat.cfg"));
  }
}
