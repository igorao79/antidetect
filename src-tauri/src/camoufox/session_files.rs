//! Where a Camoufox profile's last session is kept between runs (fork).
//!
//! Firefox writes `sessionstore.jsonlz4` when it quits and
//! `sessionstore-backups/recovery.jsonlz4` while it runs. Only the first one
//! is synced between devices, so each launch and each exit moves the newest
//! session to the place the next step reads.

use std::path::{Path, PathBuf};

fn clean_file(profile_path: &Path) -> PathBuf {
  profile_path.join("sessionstore.jsonlz4")
}

fn recovery_file(profile_path: &Path) -> PathBuf {
  profile_path.join("sessionstore-backups/recovery.jsonlz4")
}

/// Gets the last session ready for a launch: to be resumed, or, when the
/// profile starts without its tabs, for its cookies to outlive it.
pub fn hand_over(profile_path: &Path, restore: bool) {
  if restore {
    resume_as_recovery(profile_path);
    return;
  }
  match crate::cookie_manager::CookieManager::keep_session_cookies(profile_path) {
    Ok(0) => {}
    Ok(kept) => log::info!("Session cookies kept for a launch without the tabs cookies={kept}"),
    Err(e) => log::warn!("Session cookies not kept for a launch without the tabs err=\"{e}\""),
  }
}

/// Hand the session a clean quit saved to Firefox as the one to recover.
/// After a clean quit Firefox reopens the tabs and session cookies but drops
/// their session storage, which it only brings back when it resumes a crashed
/// session; the clean file is the newest state, so it becomes the recovery one.
fn resume_as_recovery(profile_path: &Path) {
  let clean = clean_file(profile_path);
  if !clean.exists() {
    return;
  }
  let moved = std::fs::create_dir_all(profile_path.join("sessionstore-backups"))
    .and_then(|()| std::fs::rename(&clean, recovery_file(profile_path)));
  if let Err(e) = moved {
    log::warn!("Saved session not handed to session restore err=\"{e}\"");
  }
}

/// After a browser that ended without a quit (a crash, a kill), put the
/// session it was still writing where a quit would have left it. Without this
/// the profile has no `sessionstore.jsonlz4`, sync takes that for a deletion,
/// and another device opens an older session. Nothing to do after a quit,
/// which removes the recovery file.
pub fn keep_after_crash(profile_path: &Path) -> std::io::Result<bool> {
  let recovery = recovery_file(profile_path);
  let modified = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).ok();
  let Some(written) = modified(&recovery) else {
    return Ok(false);
  };
  let clean = clean_file(profile_path);
  if modified(&clean).is_some_and(|quit| quit >= written) {
    return Ok(false);
  }
  super::write_atomically(&clean, std::fs::read(&recovery)?)?;
  Ok(true)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn profile() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("sessionstore-backups")).unwrap();
    dir
  }

  fn backdate(path: &Path) {
    let earlier = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    std::fs::File::options()
      .write(true)
      .open(path)
      .unwrap()
      .set_modified(earlier)
      .unwrap();
  }

  #[test]
  fn a_crashed_session_is_where_sync_and_the_next_launch_look() {
    let dir = profile();
    std::fs::write(clean_file(dir.path()), b"last quit").unwrap();
    resume_as_recovery(dir.path());
    assert!(!clean_file(dir.path()).exists());
    // The browser saves its tabs and then dies.
    std::fs::write(recovery_file(dir.path()), b"new tabs").unwrap();

    assert!(keep_after_crash(dir.path()).unwrap());
    assert_eq!(std::fs::read(clean_file(dir.path())).unwrap(), b"new tabs");
  }

  #[test]
  fn a_crash_in_a_run_that_did_not_resume_beats_the_older_quit() {
    let dir = profile();
    std::fs::write(clean_file(dir.path()), b"older quit").unwrap();
    backdate(&clean_file(dir.path()));
    std::fs::write(recovery_file(dir.path()), b"new tabs").unwrap();
    assert!(keep_after_crash(dir.path()).unwrap());
    assert_eq!(std::fs::read(clean_file(dir.path())).unwrap(), b"new tabs");
  }

  #[test]
  fn a_clean_quit_is_left_alone() {
    let dir = profile();
    std::fs::write(clean_file(dir.path()), b"quit").unwrap();
    assert!(!keep_after_crash(dir.path()).unwrap());

    std::fs::write(recovery_file(dir.path()), b"stale").unwrap();
    backdate(&recovery_file(dir.path()));
    assert!(!keep_after_crash(dir.path()).unwrap());
    assert_eq!(std::fs::read(clean_file(dir.path())).unwrap(), b"quit");
  }
}
