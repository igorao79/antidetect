//! The folder of a profile that is still being made (fork). A creation that
//! fails half way, such as at the fingerprint, takes its folder with it.

use std::io;
use std::path::{Path, PathBuf};

pub(super) struct ProfileFolder {
  path: Option<PathBuf>,
}

impl ProfileFolder {
  pub fn create(path: &Path) -> io::Result<Self> {
    std::fs::create_dir_all(path)?;
    Ok(Self {
      path: Some(path.to_path_buf()),
    })
  }

  /// The profile is stored: its folder stays.
  pub fn keep(mut self) {
    self.path = None;
  }
}

impl Drop for ProfileFolder {
  fn drop(&mut self) {
    let Some(path) = &self.path else {
      return;
    };
    match std::fs::remove_dir_all(path) {
      Err(e) if e.kind() != io::ErrorKind::NotFound => {
        log::warn!("Folder of an unfinished profile not removed err=\"{e}\"");
      }
      _ => {}
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_creation_that_stops_half_way_leaves_no_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("new");

    let folder = ProfileFolder::create(&path).unwrap();
    std::fs::write(path.join("half"), "made").unwrap();
    drop(folder);

    assert!(!path.exists());
  }

  #[test]
  fn the_folder_of_a_stored_profile_stays() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("new");

    ProfileFolder::create(&path).unwrap().keep();

    assert!(path.is_dir());
  }
}
