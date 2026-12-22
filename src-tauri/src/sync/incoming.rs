//! A synced profile's files on their way down (fork).
//!
//! A download used to write over the profile file by file, so one that broke
//! off left a mix of two copies, and the next sync published the mix. Files now
//! gather in `.donut-sync/incoming/files` beside the profile's own and go in
//! together once every one of them is there. What is about to change is written
//! down first (`ready.json`), so an app that ends in the middle finishes the
//! same change at its next start, and a profile opens only once it is finished
//! (`settle`).

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::manifest::ManifestFileEntry;

/// The change a complete download makes to the profile's folder.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Plan {
  install: Vec<String>,
  delete: Vec<String>,
}

fn root(profile_dir: &Path) -> PathBuf {
  profile_dir.join(".donut-sync").join("incoming")
}

fn plan_path(profile_dir: &Path) -> PathBuf {
  root(profile_dir).join("ready.json")
}

/// Where a file with this manifest path waits.
pub(super) fn staged_path(profile_dir: &Path, path: &str) -> PathBuf {
  root(profile_dir).join("files").join(path)
}

/// Whether `file` is waiting whole from an earlier attempt. The content
/// decides, so a file that changed on the server since is fetched again.
pub(super) fn holds(profile_dir: &Path, file: &ManifestFileEntry) -> bool {
  let path = staged_path(profile_dir, &file.path);
  if !fs::metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() == file.size) {
    return false;
  }
  let mut hasher = blake3::Hasher::new();
  fs::File::open(&path)
    .and_then(|mut opened| io::copy(&mut opened, &mut hasher))
    .is_ok_and(|_| hasher.finalize().to_hex().as_str() == file.hash)
}

/// Puts a downloaded file in the waiting folder. It appears there whole or
/// not at all.
pub(super) fn stage(profile_dir: &Path, path: &str, data: &[u8]) -> io::Result<()> {
  let target = staged_path(profile_dir, path);
  if let Some(parent) = target.parent() {
    fs::create_dir_all(parent)?;
  }
  let mut name = target.file_name().unwrap_or_default().to_os_string();
  name.push(".part");
  let part = target.with_file_name(name);
  {
    let mut file = fs::File::create(&part)?;
    io::Write::write_all(&mut file, data)?;
    hand_over(&file)?;
  }
  fs::rename(part, target)
}

/// Gives the file's bytes to the disk before the plan that relies on them is
/// written. The plan's own `sync_all` then empties the disk's cache, so on
/// macOS, where that is the slow part, it happens once and not per file.
fn hand_over(file: &fs::File) -> io::Result<()> {
  #[cfg(unix)]
  {
    use std::os::fd::AsRawFd;
    // SAFETY: the descriptor belongs to `file`, which outlives the call.
    if unsafe { libc::fsync(file.as_raw_fd()) } == 0 {
      Ok(())
    } else {
      Err(io::Error::last_os_error())
    }
  }
  #[cfg(not(unix))]
  {
    file.sync_data()
  }
}

/// Drops whatever waits.
pub(super) fn discard(profile_dir: &Path) {
  if let Err(e) = fs::remove_dir_all(root(profile_dir)) {
    if e.kind() != io::ErrorKind::NotFound {
      log::warn!("Downloaded files not cleared err=\"{e}\"");
    }
  }
}

/// Moves the waiting `install` files into the profile and removes `delete`
/// from it. Every file of `install` must be waiting.
pub(super) fn apply(profile_dir: &Path, install: &[String], delete: &[String]) -> io::Result<()> {
  if let Some(missing) = install
    .iter()
    .find(|path| !staged_path(profile_dir, path).is_file())
  {
    return Err(io::Error::new(
      io::ErrorKind::NotFound,
      format!("{missing} was not downloaded"),
    ));
  }
  let plan = Plan {
    install: install.to_vec(),
    delete: delete.to_vec(),
  };
  let path = plan_path(profile_dir);
  let part = path.with_extension("part");
  fs::create_dir_all(root(profile_dir))?;
  {
    let mut file = fs::File::create(&part)?;
    io::Write::write_all(&mut file, &serde_json::to_vec(&plan)?)?;
    file.sync_all()?;
  }
  fs::rename(part, path)?;
  carry_out(profile_dir, &plan)
}

/// Finishes a change an earlier run wrote down and did not complete. `true`
/// when there was one.
pub(super) fn finish_interrupted(profile_dir: &Path) -> io::Result<bool> {
  let text = match fs::read(plan_path(profile_dir)) {
    Ok(text) => text,
    Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
    Err(e) => return Err(e),
  };
  let plan: Plan = match serde_json::from_slice(&text) {
    Ok(plan) => plan,
    Err(e) => {
      // It is written whole or not at all, so only a damaged disk leaves this.
      // Nothing can be finished from it, and the next sync compares the files.
      log::error!("Interrupted download unreadable, dropped err=\"{e}\"");
      discard(profile_dir);
      return Ok(false);
    }
  };
  carry_out(profile_dir, &plan)?;
  Ok(true)
}

/// Finishes what a cut-off download left half done before the profile's files
/// are opened: a browser started on a mix of two copies would keep the mix.
/// One file check when there is nothing to finish. The launch is refused when
/// it cannot be finished.
pub(crate) async fn settle(profile_id: &str) -> Result<(), String> {
  let profile_dir = crate::profile::ProfileManager::instance()
    .get_profiles_dir()
    .join(profile_id);
  if !plan_path(&profile_dir).exists() {
    return Ok(());
  }
  // A sync that is moving its files right now ends first.
  let _guard = super::engine::profile_sync_lock(profile_id)
    .lock_owned()
    .await;
  if crate::browser_runner::browser_is_running_for(profile_id) {
    return Ok(());
  }
  let finished = tokio::task::spawn_blocking(move || finish_interrupted(&profile_dir))
    .await
    .unwrap_or_else(|e| Err(io::Error::other(e)));
  match finished {
    Ok(true) => log::info!("Interrupted download finished profile={profile_id}"),
    Ok(false) => {}
    Err(e) => {
      log::error!("Interrupted download not finished profile={profile_id} err=\"{e}\"");
      return Err(crate::backend_error("PROFILE_STILL_SYNCING"));
    }
  }
  Ok(())
}

/// `settle` for every profile whose browser is not running, at startup before
/// anything syncs, so backups, clones and cookie reads find whole profiles.
pub(crate) fn settle_all() {
  let manager = crate::profile::ProfileManager::instance();
  let Ok(profiles) = manager.list_profiles() else {
    return;
  };
  for profile in profiles.iter().filter(|p| p.process_id.is_none()) {
    let profile_dir = manager.get_profiles_dir().join(profile.id.to_string());
    match finish_interrupted(&profile_dir) {
      Ok(true) => log::info!("Interrupted download finished profile={}", profile.id),
      Ok(false) => {}
      Err(e) => log::error!(
        "Interrupted download not finished profile={} err=\"{e}\"",
        profile.id
      ),
    }
  }
}

fn carry_out(profile_dir: &Path, plan: &Plan) -> io::Result<()> {
  // Deletes go first: a name that changed only in case is one file on macOS
  // and Windows, and deleting the old name last would delete the new file. A
  // change that is finished later must not do that to a file already moved in.
  let moved_in: HashSet<String> = plan
    .install
    .iter()
    .filter(|path| !staged_path(profile_dir, path).exists())
    .map(|path| path.to_lowercase())
    .collect();
  for path in &plan.delete {
    if moved_in.contains(&path.to_lowercase()) {
      continue;
    }
    match fs::remove_file(profile_dir.join(path)) {
      Ok(()) => log::debug!("Local file deleted path={path}"),
      // Gone, or a folder of its path is a file now.
      Err(e)
        if matches!(
          e.kind(),
          io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
        ) => {}
      Err(e) => return Err(e),
    }
  }
  let mut checked = HashSet::new();
  for path in &plan.install {
    let staged = staged_path(profile_dir, path);
    if !staged.exists() {
      // Moved before the interruption.
      continue;
    }
    let target = profile_dir.join(path);
    if let Some(parent) = target.parent() {
      if checked.insert(parent.to_path_buf()) {
        make_real_folders(profile_dir, Path::new(path).parent())?;
      }
    }
    if fs::symlink_metadata(&target).is_ok_and(|meta| meta.is_dir()) {
      fs::remove_dir_all(&target)?;
    }
    fs::rename(&staged, &target)?;
  }
  fs::remove_dir_all(root(profile_dir))
}

/// Makes the folders of a file inside the profile. A link or a file standing
/// where a folder belongs is replaced, so nothing is written outside the
/// profile.
fn make_real_folders(profile_dir: &Path, relative: Option<&Path>) -> io::Result<()> {
  let mut folder = profile_dir.to_path_buf();
  for part in relative.into_iter().flat_map(Path::components) {
    let Component::Normal(name) = part else {
      continue;
    };
    folder.push(name);
    match fs::symlink_metadata(&folder) {
      Ok(meta) if meta.is_dir() => continue,
      Ok(_) => fs::remove_file(&folder)?,
      Err(e) if e.kind() == io::ErrorKind::NotFound => {}
      Err(e) => return Err(e),
    }
    fs::create_dir(&folder)?;
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  fn entry(path: &str, data: &[u8]) -> ManifestFileEntry {
    ManifestFileEntry {
      path: path.to_string(),
      size: data.len() as u64,
      mtime: 0,
      hash: blake3::hash(data).to_hex().to_string(),
    }
  }

  fn profile(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    for (path, text) in files {
      let path = dir.path().join(path);
      fs::create_dir_all(path.parent().unwrap()).unwrap();
      fs::write(path, text).unwrap();
    }
    dir
  }

  fn read(dir: &tempfile::TempDir, path: &str) -> Option<String> {
    fs::read_to_string(dir.path().join(path)).ok()
  }

  #[test]
  fn waiting_files_leave_the_profile_as_it_was_until_they_go_in() {
    let dir = profile(&[("profile/cookies.sqlite", "old"), ("profile/gone", "x")]);
    stage(dir.path(), "profile/cookies.sqlite", b"new").unwrap();
    stage(dir.path(), "profile/storage/default/site/ls", b"s").unwrap();
    assert_eq!(read(&dir, "profile/cookies.sqlite").unwrap(), "old");

    apply(
      dir.path(),
      &[
        "profile/cookies.sqlite".to_string(),
        "profile/storage/default/site/ls".to_string(),
      ],
      &["profile/gone".to_string()],
    )
    .unwrap();

    assert_eq!(read(&dir, "profile/cookies.sqlite").unwrap(), "new");
    assert_eq!(read(&dir, "profile/storage/default/site/ls").unwrap(), "s");
    assert_eq!(read(&dir, "profile/gone"), None);
    assert!(!root(dir.path()).exists());
  }

  #[test]
  fn nothing_goes_in_while_a_file_is_missing() {
    let dir = profile(&[("profile/cookies.sqlite", "old"), ("profile/gone", "x")]);
    stage(dir.path(), "profile/cookies.sqlite", b"new").unwrap();
    let refused = apply(
      dir.path(),
      &[
        "profile/cookies.sqlite".to_string(),
        "profile/key4.db".to_string(),
      ],
      &["profile/gone".to_string()],
    );
    assert!(refused.is_err());
    assert_eq!(read(&dir, "profile/cookies.sqlite").unwrap(), "old");
    assert_eq!(read(&dir, "profile/gone").unwrap(), "x");
    assert!(
      !finish_interrupted(dir.path()).unwrap(),
      "no change was written down"
    );
  }

  #[test]
  fn a_change_that_was_cut_off_is_finished_later() {
    let dir = profile(&[
      ("profile/a", "old a"),
      ("profile/b", "old b"),
      ("profile/c", "c"),
    ]);
    stage(dir.path(), "profile/b", b"new b").unwrap();
    // As the app left it: `a` had already moved, `b` and the delete had not.
    fs::write(dir.path().join("profile/a"), "new a").unwrap();
    let plan = Plan {
      install: vec!["profile/a".to_string(), "profile/b".to_string()],
      delete: vec!["profile/c".to_string()],
    };
    fs::write(plan_path(dir.path()), serde_json::to_vec(&plan).unwrap()).unwrap();

    assert!(finish_interrupted(dir.path()).unwrap());
    assert_eq!(read(&dir, "profile/a").unwrap(), "new a");
    assert_eq!(read(&dir, "profile/b").unwrap(), "new b");
    assert_eq!(read(&dir, "profile/c"), None);
    assert!(!finish_interrupted(dir.path()).unwrap());
  }

  #[test]
  fn a_name_that_changed_only_in_case_keeps_the_new_file() {
    let dir = profile(&[("profile/Storage", "old")]);
    stage(dir.path(), "profile/storage", b"new").unwrap();
    let install = vec!["profile/storage".to_string()];
    let delete = vec!["profile/Storage".to_string()];
    apply(dir.path(), &install, &delete).unwrap();
    assert_eq!(read(&dir, "profile/storage").unwrap(), "new");

    // Cut off after the file went in: finishing it later keeps the file too.
    fs::create_dir_all(root(dir.path())).unwrap();
    let plan = Plan { install, delete };
    fs::write(plan_path(dir.path()), serde_json::to_vec(&plan).unwrap()).unwrap();
    assert!(finish_interrupted(dir.path()).unwrap());
    assert_eq!(read(&dir, "profile/storage").unwrap(), "new");
  }

  #[test]
  fn a_file_that_takes_the_place_of_a_folder_goes_in() {
    let dir = profile(&[("profile/data/one", "1")]);
    stage(dir.path(), "profile/data", b"file").unwrap();
    let install = vec!["profile/data".to_string()];
    let delete = vec!["profile/data/one".to_string()];
    apply(dir.path(), &install, &delete).unwrap();
    assert_eq!(read(&dir, "profile/data").unwrap(), "file");

    fs::create_dir_all(root(dir.path())).unwrap();
    let plan = Plan { install, delete };
    fs::write(plan_path(dir.path()), serde_json::to_vec(&plan).unwrap()).unwrap();
    assert!(finish_interrupted(dir.path()).unwrap());
    assert_eq!(read(&dir, "profile/data").unwrap(), "file");
  }

  #[test]
  fn an_unreadable_plan_does_not_lock_the_profile_for_good() {
    let dir = profile(&[("profile/a", "a")]);
    stage(dir.path(), "profile/a", b"b").unwrap();
    fs::write(plan_path(dir.path()), "{").unwrap();
    assert!(!finish_interrupted(dir.path()).unwrap());
    assert_eq!(read(&dir, "profile/a").unwrap(), "a");
    assert!(!root(dir.path()).exists());
  }

  #[test]
  fn only_a_waiting_file_with_the_same_content_counts_as_downloaded() {
    let dir = profile(&[]);
    stage(dir.path(), "profile/key4.db", b"one").unwrap();
    assert!(holds(dir.path(), &entry("profile/key4.db", b"one")));
    assert!(!holds(dir.path(), &entry("profile/key4.db", b"two")));
    assert!(!holds(dir.path(), &entry("profile/cert9.db", b"one")));
  }

  #[cfg(unix)]
  #[test]
  fn a_link_inside_the_profile_never_leads_a_download_out_of_it() {
    let dir = profile(&[]);
    let outside = tempfile::TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join("profile")).unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("profile/storage")).unwrap();
    stage(dir.path(), "profile/storage/file", b"data").unwrap();

    apply(dir.path(), &["profile/storage/file".to_string()], &[]).unwrap();

    assert!(!outside.path().join("file").exists());
    assert_eq!(read(&dir, "profile/storage/file").unwrap(), "data");
  }
}
