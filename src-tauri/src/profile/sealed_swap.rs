//! Setting or removing a password replaces a profile's whole folder (fork).
//! The old folder stays beside the new one until the profile's record says
//! which of them is right, so an app that dies in between loses neither.

use super::encryption::{contents, Contents};
use super::BrowserProfile;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The new folder while it is written: sealed files, or files in the clear.
const STAGING: [&str; 2] = ["encrypting", "decrypting"];

/// Where the new folder is written.
pub(super) fn staging(dir: &Path, sealed: bool) -> PathBuf {
  dir.with_extension(STAGING[usize::from(!sealed)])
}

/// Where the old folder waits: sealed files, or files in the clear.
fn old(dir: &Path, sealed: bool) -> PathBuf {
  dir.with_extension(if sealed {
    "encrypted-backup"
  } else {
    "plaintext-backup"
  })
}

fn remove(dir: &Path) -> io::Result<()> {
  match fs::remove_dir_all(dir) {
    Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
    _ => Ok(()),
  }
}

/// A profile folder that was replaced and can still be put back.
pub(super) struct Swap<'a> {
  dir: &'a Path,
  was_sealed: bool,
}

/// Puts the written folder in place of `dir`, which holds sealed files when
/// `was_sealed`.
pub(super) fn swap(dir: &Path, was_sealed: bool) -> io::Result<Swap<'_>> {
  let old = old(dir, was_sealed);
  fs::rename(dir, &old)?;
  if let Err(e) = fs::rename(staging(dir, !was_sealed), dir) {
    fs::rename(&old, dir)?;
    return Err(e);
  }
  Ok(Swap { dir, was_sealed })
}

impl Swap<'_> {
  /// The record names the new folder: the old one goes.
  pub(super) fn keep(self) {
    let old = old(self.dir, self.was_sealed);
    if let Err(e) = remove(&old) {
      log::warn!(
        "Replaced profile folder not removed path=\"{}\" err=\"{e}\"",
        old.display()
      );
    }
  }

  /// The record still names the old folder: it comes back.
  pub(super) fn undo(self) {
    if let Err(e) = put_back(self.dir, self.was_sealed) {
      log::error!(
        "Replaced profile folder not put back path=\"{}\" err=\"{e}\"",
        self.dir.display()
      );
    }
  }
}

/// The folder in place steps aside whole and is removed last: one removed in
/// place, and only in part when the app dies, would pass for the profile.
fn put_back(dir: &Path, was_sealed: bool) -> io::Result<()> {
  let aside = staging(dir, !was_sealed);
  remove(&aside)?;
  match fs::rename(dir, &aside) {
    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
    _ => {}
  }
  fs::rename(old(dir, was_sealed), dir)?;
  remove(&aside)
}

/// Whether anything of a change is left beside the profile's folder.
pub(super) fn left_behind(dir: &Path) -> bool {
  [true, false]
    .into_iter()
    .any(|sealed| staging(dir, sealed).exists() || old(dir, sealed).exists())
}

/// Finishes or takes back what an app that died in the middle left beside the
/// profile's folder, by what the profile's record says.
pub(super) fn settle(profile: &BrowserProfile, dir: &Path) -> io::Result<()> {
  for sealed in [true, false] {
    remove(&staging(dir, sealed))?;
  }
  for (sealed, expected) in [(true, Contents::Sealed), (false, Contents::Plain)] {
    let old = old(dir, sealed);
    if !old.is_dir() {
      continue;
    }
    // The record is saved last: one that still describes the old folder means
    // the swap was not finished.
    let holds = contents(dir);
    if profile.password_protected == sealed && holds != expected {
      put_back(dir, sealed)?;
      log::warn!("Interrupted password change undone profile={}", profile.id);
    } else if holds != Contents::Nothing {
      remove(&old)?;
    }
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::profile::encryption::encrypt_profile_dir;

  struct Folder {
    _root: tempfile::TempDir,
    dir: PathBuf,
  }

  fn folder() -> Folder {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("profile");
    write_plain(&dir, "now");
    Folder { dir, _root: root }
  }

  fn is_sealed(dir: &Path) -> bool {
    contents(dir) == Contents::Sealed
  }

  fn write_plain(dir: &Path, text: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("cookies"), text).unwrap();
  }

  fn write_sealed(dir: &Path) {
    let plain = tempfile::tempdir().unwrap();
    write_plain(plain.path(), "sealed");
    encrypt_profile_dir(&[7; 32], plain.path(), dir, &[]).unwrap();
  }

  fn record(password_protected: bool) -> BrowserProfile {
    BrowserProfile {
      password_protected,
      ..BrowserProfile::default()
    }
  }

  fn text(dir: &Path) -> String {
    fs::read_to_string(dir.join("cookies")).unwrap()
  }

  fn alone(dir: &Path) -> bool {
    fs::read_dir(dir.parent().unwrap()).unwrap().count() == 1
  }

  #[test]
  fn a_password_that_was_not_recorded_leaves_the_readable_files() {
    let folder = folder();
    write_sealed(&staging(&folder.dir, true));
    let _died = swap(&folder.dir, false).unwrap();
    assert!(is_sealed(&folder.dir));

    settle(&record(false), &folder.dir).unwrap();
    assert_eq!(text(&folder.dir), "now");
    assert!(alone(&folder.dir));
  }

  #[test]
  fn a_recorded_password_leaves_no_readable_files_beside_it() {
    let folder = folder();
    write_sealed(&staging(&folder.dir, true));
    let _died = swap(&folder.dir, false).unwrap();

    settle(&record(true), &folder.dir).unwrap();
    assert!(is_sealed(&folder.dir));
    assert!(alone(&folder.dir));
  }

  #[test]
  fn an_app_that_died_between_the_two_moves_finds_the_folder_again() {
    let folder = folder();
    fs::rename(&folder.dir, old(&folder.dir, false)).unwrap();
    settle(&record(false), &folder.dir).unwrap();
    assert_eq!(text(&folder.dir), "now");
  }

  #[test]
  fn an_undo_cut_short_is_finished_at_the_next_start() {
    let folder = folder();
    write_sealed(&staging(&folder.dir, true));
    let _died = swap(&folder.dir, false).unwrap();
    // The sealed folder stepped aside, and the app died again.
    fs::rename(&folder.dir, staging(&folder.dir, true)).unwrap();

    assert!(left_behind(&folder.dir));
    settle(&record(false), &folder.dir).unwrap();
    assert_eq!(text(&folder.dir), "now");
    assert!(alone(&folder.dir) && !left_behind(&folder.dir));
  }

  #[test]
  fn sealed_files_without_their_marker_never_outrank_the_readable_copy() {
    let folder = folder();
    write_sealed(&staging(&folder.dir, true));
    let _died = swap(&folder.dir, false).unwrap();
    // As an earlier version left it, removing the folder in place.
    fs::remove_file(
      folder
        .dir
        .join(crate::profile::encryption::VERIFY_FILE_NAME),
    )
    .unwrap();

    settle(&record(false), &folder.dir).unwrap();
    assert_eq!(text(&folder.dir), "now");
  }

  #[test]
  fn a_removal_that_was_not_recorded_leaves_the_sealed_files() {
    let folder = folder();
    fs::remove_dir_all(&folder.dir).unwrap();
    write_sealed(&folder.dir);
    write_plain(&staging(&folder.dir, false), "opened");
    let _died = swap(&folder.dir, true).unwrap();
    assert_eq!(contents(&folder.dir), Contents::Plain);

    settle(&record(true), &folder.dir).unwrap();
    assert!(is_sealed(&folder.dir));
    assert!(alone(&folder.dir));
  }

  #[test]
  fn a_leftover_of_an_earlier_change_never_replaces_the_profile() {
    let folder = folder();
    write_plain(&old(&folder.dir, false), "long ago");
    write_sealed(&old(&folder.dir, true));
    write_plain(&staging(&folder.dir, false), "half");
    settle(&record(false), &folder.dir).unwrap();
    assert_eq!(text(&folder.dir), "now");
    assert!(alone(&folder.dir));
  }

  #[test]
  fn a_swap_can_be_taken_back() {
    let folder = folder();
    write_sealed(&staging(&folder.dir, true));
    swap(&folder.dir, false).unwrap().undo();
    assert_eq!(text(&folder.dir), "now");
    assert!(alone(&folder.dir));
  }
}
