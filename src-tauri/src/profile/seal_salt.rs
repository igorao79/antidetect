//! The salt of a profile's password, kept with the files it seals (fork).
//!
//! The profile's record names the salt too, but a record and its files sync
//! apart, each by its own newest: a rename on a device that was offline when
//! the password changed elsewhere puts the earlier salt back into the record,
//! and then no password opened the files again. So the salt lies beside the
//! sealed files and travels with them. This computer also remembers the salts
//! a profile had before: a restore point brings back files of an earlier
//! password, and a record can arrive ahead of the files it belongs to.
//!
//! A salt is no secret; the record has always carried it in the clear.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{Deserialize, Serialize};

/// In the profile's own folder, beside `profile/`: an app from before it would
/// take it for a damaged sealed file in there.
pub const FILE_NAME: &str = ".donut-pw-salt";

/// How many earlier salts are remembered. A wrong password is tried with each.
const MAX_EARLIER: usize = 4;

/// More than this is no salt file.
const MAX_FILE_BYTES: u64 = 4096;

#[derive(Serialize, Deserialize)]
struct SaltFile {
  salt: String,
  /// When the password was set, which tells two passwords over one salt apart.
  /// Left out of a file that only repeats a known salt, so that two devices
  /// write the same one.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  set_at: Option<u64>,
}

fn file(profile_root: &Path) -> PathBuf {
  profile_root.join(FILE_NAME)
}

/// Never synced: what this computer saw.
fn earlier_file(profile_root: &Path) -> PathBuf {
  profile_root.join(".donut-sync").join("earlier-salts")
}

fn is_salt(text: &str) -> bool {
  STANDARD
    .decode(text)
    .is_ok_and(|bytes| (8..=64).contains(&bytes.len()))
}

fn read_small(path: &Path) -> Option<String> {
  let metadata = fs::symlink_metadata(path).ok()?;
  if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
    return None;
  }
  fs::read_to_string(path).ok()
}

/// The salt that lies beside the files.
pub fn read(profile_root: &Path) -> Option<String> {
  let kept: SaltFile = serde_json::from_str(&read_small(&file(profile_root))?).ok()?;
  is_salt(&kept.salt).then_some(kept.salt)
}

fn write(profile_root: &Path, salt: &str, set_at: Option<u64>) -> io::Result<()> {
  let kept = SaltFile {
    salt: salt.to_string(),
    set_at,
  };
  crate::app_dirs::write_owner_only(&file(profile_root), &serde_json::to_vec(&kept)?)
}

/// Newest first.
fn earlier(profile_root: &Path) -> Vec<String> {
  read_small(&earlier_file(profile_root))
    .unwrap_or_default()
    .lines()
    .filter(|line| is_salt(line))
    .take(MAX_EARLIER)
    .map(str::to_string)
    .collect()
}

/// Notes a salt the record is about to lose.
pub fn remember(profile_root: &Path, salt: &str) {
  if !is_salt(salt) {
    return;
  }
  let known = earlier(profile_root);
  if known.first().is_some_and(|newest| newest == salt) {
    return;
  }
  let lines: Vec<&str> = std::iter::once(salt)
    .chain(
      known
        .iter()
        .map(String::as_str)
        .filter(|line| *line != salt),
    )
    .take(MAX_EARLIER)
    .collect();
  let path = earlier_file(profile_root);
  let written = path
    .parent()
    .map_or(Ok(()), fs::create_dir_all)
    .and_then(|()| crate::app_dirs::write_owner_only(&path, lines.join("\n").as_bytes()));
  if let Err(e) = written {
    log::warn!("Earlier password salt not noted err=\"{e}\"");
  }
}

/// Puts the salt of a password set now beside the files, or takes it away with
/// the password. The record has it as well, so a failure is only logged.
pub fn set(profile_root: &Path, salt: Option<&str>) {
  let done = match salt {
    Some(salt) => write(profile_root, salt, Some(crate::proxy_manager::now_secs())),
    None => match fs::remove_file(file(profile_root)) {
      Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
      _ => Ok(()),
    },
  };
  if let Err(e) = done {
    log::warn!("Password salt not kept with the files err=\"{e}\"");
  }
}

/// Every salt the files may be sealed with, the likeliest first.
pub fn candidates(profile_root: &Path, record: Option<&str>) -> Vec<String> {
  let mut salts: Vec<String> = Vec::new();
  let all = read(profile_root)
    .into_iter()
    .chain(record.map(str::to_string))
    .chain(earlier(profile_root));
  for salt in all {
    if !salts.contains(&salt) {
      salts.push(salt);
    }
  }
  salts
}

/// `opened` just opened the files. A file that names another salt, left by an
/// app that does not know it, is put right, and files the record names wrongly
/// get one.
pub fn confirm(profile_root: &Path, record: Option<&str>, opened: &str) {
  let kept = read(profile_root);
  let right = match &kept {
    Some(kept) => kept == opened,
    None => record == Some(opened) && !file(profile_root).exists(),
  };
  if right {
    return;
  }
  if let Err(e) = write(profile_root, opened, None) {
    log::warn!("Password salt not kept with the files err=\"{e}\"");
  }
}

/// Copies what is known of the salts along with a copy of the files.
pub fn carry(from: &Path, to: &Path) -> io::Result<()> {
  for (source, target) in [
    (file(from), file(to)),
    (earlier_file(from), earlier_file(to)),
  ] {
    let Some(text) = read_small(&source) else {
      continue;
    };
    if let Some(parent) = target.parent() {
      fs::create_dir_all(parent)?;
    }
    crate::app_dirs::write_owner_only(&target, text.as_bytes())?;
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::sync::encryption::generate_salt;

  #[test]
  fn the_salt_beside_the_files_comes_before_the_record_and_the_earlier_ones() {
    let root = tempfile::tempdir().unwrap();
    let [first, second, third] = [generate_salt(), generate_salt(), generate_salt()];
    remember(root.path(), &first);
    set(root.path(), Some(&second));

    assert_eq!(
      candidates(root.path(), Some(&third)),
      [second.clone(), third, first.clone()]
    );
    assert_eq!(candidates(root.path(), Some(&second)), [second, first]);
  }

  #[test]
  fn only_the_newest_earlier_salts_are_kept_once_each() {
    let root = tempfile::tempdir().unwrap();
    let salts: Vec<String> = (0..MAX_EARLIER + 2).map(|_| generate_salt()).collect();
    for salt in &salts {
      remember(root.path(), salt);
    }
    remember(root.path(), &salts[3]);
    remember(root.path(), "not a salt");

    let known = candidates(root.path(), None);

    assert_eq!(known.len(), MAX_EARLIER);
    assert_eq!(known[0], salts[3], "the last one noted comes first");
    assert_eq!(known.iter().filter(|salt| **salt == salts[3]).count(), 1);
    assert!(!known.contains(&salts[0]));
  }

  #[test]
  fn a_removed_password_takes_its_salt_away() {
    let root = tempfile::tempdir().unwrap();
    set(root.path(), Some(&generate_salt()));
    set(root.path(), None);
    set(root.path(), None);
    assert_eq!(read(root.path()), None);
  }

  #[test]
  fn a_file_that_holds_no_salt_is_passed_over() {
    let root = tempfile::tempdir().unwrap();
    for text in ["", "{}", "{\"salt\":\"x\"}", "{\"salt\":\"../../etc\"}"] {
      fs::write(file(root.path()), text).unwrap();
      assert_eq!(read(root.path()), None, "{text}");
    }
    fs::write(file(root.path()), vec![b' '; MAX_FILE_BYTES as usize + 1]).unwrap();
    assert_eq!(read(root.path()), None);
  }

  #[test]
  fn only_a_wrong_or_needed_file_is_written_and_alike_on_every_device() {
    let (here, there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (right, wrong) = (generate_salt(), generate_salt());

    confirm(here.path(), Some(&right), &right);
    assert!(!file(here.path()).exists(), "the record says it already");

    set(here.path(), Some(&right));
    let set_here = fs::read(file(here.path())).unwrap();
    confirm(here.path(), Some(&wrong), &right);
    assert_eq!(fs::read(file(here.path())).unwrap(), set_here);

    set(here.path(), Some(&wrong));
    confirm(here.path(), Some(&right), &right);
    confirm(there.path(), Some(&wrong), &right);
    assert_eq!(read(here.path()).as_deref(), Some(right.as_str()));
    assert_eq!(
      fs::read(file(here.path())).unwrap(),
      fs::read(file(there.path())).unwrap()
    );
  }

  #[test]
  fn a_copy_of_the_files_takes_the_salts_along() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (now, before) = (generate_salt(), generate_salt());
    carry(from.path(), to.path()).unwrap();
    assert!(candidates(to.path(), None).is_empty());

    set(from.path(), Some(&now));
    remember(from.path(), &before);
    carry(from.path(), to.path()).unwrap();

    assert_eq!(candidates(to.path(), None), [now, before]);
  }
}
