//! Fury cores, read from the fork's pinned release of
//! furyteamtop/fury-antidetect-browser (AGPL-3.0-or-later).
//!
//! One core is offered: the release whose `fury-shared` crate builds the
//! fingerprint config (`Cargo.toml` pins the same tag). A newer core may read
//! keys an older crate does not write, so the two move together, and the
//! archives' SHA-256 are the ones GitHub reported for that release.

use super::ApiClient;

/// The Fury release this build launches. Bump together with the `fury-shared`
/// and `fury-platform` tags in `Cargo.toml` and the digests below.
pub const FURY_VERSION: &str = "0.10.7";

const RELEASE_URL: &str =
  "https://github.com/furyteamtop/fury-antidetect-browser/releases/download";

/// A core archive for one platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuryArchive {
  pub filename: String,
  pub url: String,
  pub sha256: &'static str,
}

/// Fury ships cores for Apple silicon Macs and 64-bit Windows only.
fn platform_slot(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
  match (os, arch) {
    ("macos", "arm64") => Some((
      "macos-arm64",
      "ffa3f378181db6986f177bc26b97659c59c8493e72e921533bf40161b7a195ae",
    )),
    ("windows", "x64") => Some((
      "windows-x64",
      "3928d3e9c8d844781e70b893ddd562aeb7914a8c1a686aa141b325116e31f9c1",
    )),
    _ => None,
  }
}

fn archive_for(os: &str, arch: &str, version: &str) -> Option<FuryArchive> {
  if version != FURY_VERSION {
    return None;
  }
  let (slot, sha256) = platform_slot(os, arch)?;
  let filename = format!("fury-core-{version}-{slot}.tar.xz");
  Some(FuryArchive {
    url: format!("{RELEASE_URL}/v{version}/{filename}"),
    filename,
    sha256,
  })
}

impl ApiClient {
  /// The Fury version this machine can run, if Fury has a core for it.
  pub fn fury_version() -> Option<&'static str> {
    let (os, arch) = Self::get_platform_info();
    platform_slot(&os, &arch).map(|_| FURY_VERSION)
  }

  /// The core archive of `version` for this machine.
  pub fn fury_archive(version: &str) -> Option<FuryArchive> {
    let (os, arch) = Self::get_platform_info();
    archive_for(&os, &arch, version)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn only_the_pinned_core_of_a_supported_platform_is_offered() {
    let mac = archive_for("macos", "arm64", FURY_VERSION).expect("a Mac core");
    assert_eq!(mac.filename, "fury-core-0.10.7-macos-arm64.tar.xz");
    assert_eq!(
      mac.url,
      "https://github.com/furyteamtop/fury-antidetect-browser/releases/download/v0.10.7/fury-core-0.10.7-macos-arm64.tar.xz"
    );
    assert_eq!(mac.sha256.len(), 64);
    let windows = archive_for("windows", "x64", FURY_VERSION).expect("a Windows core");
    assert!(windows.filename.ends_with("-windows-x64.tar.xz"));

    assert_eq!(archive_for("macos", "x64", FURY_VERSION), None);
    assert_eq!(archive_for("linux", "x64", FURY_VERSION), None);
    assert_eq!(archive_for("macos", "arm64", "0.9.1"), None);
  }
}
