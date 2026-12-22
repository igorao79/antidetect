//! Local, self-contained snapshots. Restoring publishes a new, unsynced profile
//! only after all files have been copied and verified. Never read the RAM copy.
use crate::profile::{manager::run_blocking, types::SyncMode, BrowserProfile, ProfileManager};
use serde::{Deserialize, Serialize};
use std::{
  fs,
  io::{self, Read},
  path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Serialize, Deserialize, Clone)]
struct Snapshot {
  id: Uuid,
  source: Uuid,
  name: String,
  created: u64,
  bytes: u64,
  protected: bool,
  digest: String,
  automatic: bool,
}

#[derive(Serialize)]
struct Usage {
  id: Uuid,
  name: String,
  bytes: Option<u64>,
  cache: u64,
  running: bool,
  protected: bool,
}

#[derive(Default, Serialize)]
pub struct Report {
  profiles: Vec<Usage>,
  backups: Vec<Snapshot>,
  restored: Option<String>,
}

fn failure(err: impl std::fmt::Display) -> String {
  crate::coded_failure("LOCAL_STORAGE_OPERATION_FAILED", err)
}

fn root() -> PathBuf {
  crate::app_dirs::data_dir().join("local-backups")
}

fn directory(path: &Path) -> io::Result<bool> {
  match fs::symlink_metadata(path) {
    Ok(m) if m.file_type().is_dir() => Ok(true),
    Ok(_) => Err(io::ErrorKind::InvalidData.into()),
    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
    Err(e) => Err(e),
  }
}

// Only disposable browser caches. Never include Service Worker, IndexedDB or
// other site storage. Check each ancestor before descending into Default.
fn caches(path: &Path, browser: &str) -> io::Result<Vec<PathBuf>> {
  if !directory(path)? {
    return Ok(vec![]);
  }
  let (parent, names): (_, &[&str]) = match browser {
    "camoufox" => (path.to_owned(), &["cache2", "startupCache"]),
    "fury" | "wayfern" if directory(&path.join("Default"))? => {
      (path.join("Default"), &["Cache", "Code Cache", "GPUCache"])
    }
    _ => return Ok(vec![]),
  };
  let mut dirs = vec![];
  for name in names {
    let dir = parent.join(name);
    if directory(&dir)? {
      dirs.push(dir);
    }
  }
  Ok(dirs)
}

fn size(path: &Path) -> io::Result<u64> {
  if !directory(path)? {
    return Ok(0);
  }
  let mut bytes = 0;
  for e in fs::read_dir(path)? {
    let e = e?;
    let kind = e.file_type()?;
    if kind.is_file() {
      bytes += e.metadata()?.len();
    } else if kind.is_dir() {
      bytes += size(&e.path())?;
    }
  }
  Ok(bytes)
}

fn scan(manager: &ProfileManager) -> Result<Vec<Usage>, String> {
  let mut rows = vec![];
  for p in manager.list_profiles().map_err(failure)? {
    if p.ephemeral || p.temporary {
      continue;
    }
    let path = p.get_profile_data_path(&manager.get_profiles_dir());
    let mut cache = 0;
    if let Ok(dirs) = caches(&path, &p.browser) {
      cache = if p.password_protected {
        0
      } else {
        dirs.iter().filter_map(|dir| size(dir).ok()).sum()
      };
    }
    rows.push(Usage {
      id: p.id,
      bytes: size(&path).ok(),
      cache,
      running: crate::profile::trash::is_running_locally(&p),
      protected: p.password_protected,
      name: p.name,
    });
  }
  rows.sort_by_key(|r| std::cmp::Reverse(r.bytes));
  Ok(rows)
}

fn snapshots(base: &Path) -> io::Result<Vec<Snapshot>> {
  let mut rows = vec![];
  if !directory(base)? {
    return Ok(rows);
  }
  for entry in fs::read_dir(base)? {
    let entry = entry?;
    let Ok(id) = Uuid::parse_str(&entry.file_name().to_string_lossy()) else {
      continue;
    };
    if !entry.file_type()?.is_dir() {
      continue;
    }
    let Ok(data) = fs::read(entry.path().join("snapshot.json")) else {
      continue;
    };
    let Ok(row) = serde_json::from_slice::<Snapshot>(&data) else {
      continue;
    };
    if row.id == id {
      rows.push(row);
    }
  }
  rows.sort_by_key(|r| std::cmp::Reverse(r.created));
  Ok(rows)
}

// Deterministic traversal and length-prefixed paths let the restore check
// detect removed, renamed and truncated files as well as changed contents.
fn transfer(from: &Path, to: &Path, prefix: &Path, hash: &mut blake3::Hasher) -> io::Result<u64> {
  fs::create_dir(to)?;
  if !directory(from)? {
    return Err(io::ErrorKind::NotFound.into());
  }
  let mut entries = fs::read_dir(from)?.collect::<io::Result<Vec<_>>>()?;
  entries.sort_by_key(|e| e.file_name());
  let mut bytes = 0;
  let mut buf = [0u8; 16384];
  for e in entries {
    let name = e.file_name();
    if prefix.as_os_str().is_empty()
      && matches!(
        name.to_str(),
        Some(
          "parent.lock"
            | ".parentlock"
            | "lock"
            | "SingletonCookie"
            | "SingletonLock"
            | "SingletonSocket"
            | "DevToolsActivePort"
        )
      )
    {
      continue;
    }
    let kind = e.file_type()?;
    let dst = to.join(&name);
    let rel = prefix.join(&name);
    if kind.is_dir() {
      bytes += transfer(&e.path(), &dst, &rel, hash)?;
    } else if kind.is_file() {
      let len = fs::copy(e.path(), &dst)?;
      bytes += len;
      let key = rel.to_string_lossy();
      hash.update(&(key.len() as u64).to_le_bytes());
      hash.update(key.as_bytes());
      hash.update(&len.to_le_bytes());
      let mut file = fs::File::open(dst)?;
      loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
          break;
        }
        hash.update(&buf[..n]);
      }
    }
  }
  Ok(bytes)
}

fn snapshot(
  base: &Path,
  profiles: &Path,
  p: &BrowserProfile,
  automatic: bool,
) -> io::Result<Snapshot> {
  let src = p.get_profile_data_path(profiles);
  if p.password_protected && crate::profile::encryption::sealed_stamp(&src).is_none() {
    return Err(io::ErrorKind::InvalidData.into());
  }
  fs::create_dir_all(base)?;
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(base, fs::Permissions::from_mode(0o700))?;
  }
  let stage = tempfile::tempdir_in(base)?;
  let metadata = serde_json::to_vec(p)?;
  let mut hash = blake3::Hasher::new();
  hash.update(&metadata);
  let target = stage.path().join("profile");
  let bytes = if directory(&src)? {
    transfer(&src, &target, Path::new(""), &mut hash)?
  } else if p.last_launch.is_none() && !p.password_protected {
    fs::create_dir(target)?;
    0
  } else {
    return Err(io::ErrorKind::NotFound.into());
  };
  let row = Snapshot {
    id: Uuid::new_v4(),
    source: p.id,
    name: p.name.clone(),
    created: crate::proxy_manager::now_secs(),
    bytes,
    protected: p.password_protected,
    digest: hash.finalize().to_hex().to_string(),
    automatic,
  };
  fs::write(stage.path().join("profile.json"), metadata)?;
  fs::write(
    stage.path().join("snapshot.json"),
    serde_json::to_vec(&row)?,
  )?;
  fs::rename(stage.path(), base.join(row.id.to_string()))?;
  Ok(row)
}

fn restore(base: &Path, profiles: &Path, row: &Snapshot) -> io::Result<BrowserProfile> {
  let src = base.join(row.id.to_string());
  let metadata = fs::read(src.join("profile.json"))?;
  let mut p: BrowserProfile = serde_json::from_slice(&metadata)?;
  fs::create_dir_all(profiles)?;
  let stage = tempfile::tempdir_in(profiles.parent().unwrap_or(profiles))?;
  let mut hash = blake3::Hasher::new();
  hash.update(&metadata);
  let bytes = transfer(
    &src.join("profile"),
    &stage.path().join("profile"),
    Path::new(""),
    &mut hash,
  )?;
  if bytes != row.bytes
    || hash.finalize().to_hex().as_str() != row.digest
    || row.source != p.id
    || p.password_protected != row.protected
  {
    return Err(io::ErrorKind::InvalidData.into());
  }
  p.id = Uuid::new_v4();
  p.name = format!("{} · {}", p.name, &p.id.simple().to_string()[..6]);
  p.sync_mode = SyncMode::Disabled;
  p.last_sync = None;
  p.process_id = None;
  p.last_launch = None;
  p.created_by_id = None;
  p.created_by_email = None;
  p.shared_by = None;
  p.created_at = Some(crate::proxy_manager::now_secs());
  p.updated_at = p.created_at;
  // Stage outside the profile list until the final rename.
  fs::write(
    stage.path().join("metadata.json"),
    serde_json::to_vec_pretty(&p)?,
  )?;
  fs::rename(stage.path(), profiles.join(p.id.to_string()))?;
  Ok(p)
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Action {
  List,
  Scan,
  Create,
  Automatic,
  Restore,
  Delete,
  ClearCache,
}

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tauri::command]
pub async fn local_profile_storage(action: Action, id: Option<Uuid>) -> Result<Report, String> {
  let _serial = LOCK.lock().await;
  let guard = if matches!(
    action,
    Action::Create | Action::Automatic | Action::ClearCache
  ) {
    let id = id.ok_or_else(|| crate::backend_error("PROFILE_NOT_FOUND"))?;
    Some(
      crate::browser_runner::try_lock_profile_launch(&id.to_string())
        .await
        .ok_or_else(|| crate::backend_error("PROFILE_RUNNING"))?,
    )
  } else {
    None
  };
  run_blocking(move || {
    let _guard = guard;
    let manager = ProfileManager::instance();
    let profiles = manager.get_profiles_dir();
    let base = root();
    let mut report = Report::default();
    let rows = snapshots(&base).map_err(failure)?;
    match action {
      Action::List => {}
      Action::Scan => report.profiles = scan(manager)?,
      Action::Restore | Action::Delete => {
        let row = rows
          .iter()
          .find(|row| Some(row.id) == id)
          .ok_or_else(|| crate::backend_error("PROFILE_NOT_FOUND"))?;
        if action == Action::Delete {
          fs::remove_dir_all(base.join(row.id.to_string())).map_err(failure)?;
        } else {
          let p = restore(&base, &profiles, row).map_err(failure)?;
          report.restored = Some(p.name);
          let _ = crate::events::emit_empty("profiles-changed");
        }
      }
      Action::Create | Action::Automatic | Action::ClearCache => {
        let id = id.ok_or_else(|| crate::backend_error("PROFILE_NOT_FOUND"))?;
        let lock = crate::profile::password::copy_lock(&id);
        let _copy = lock.lock().unwrap_or_else(|e| e.into_inner());
        let p = manager.find_profile(&id.to_string()).map_err(failure)?;
        if p.temporary || p.ephemeral {
          return Err(crate::backend_error("PROFILE_EPHEMERAL"));
        }
        if crate::profile::trash::is_running_locally(&p) {
          return Err(crate::backend_error("PROFILE_RUNNING"));
        }
        if action == Action::ClearCache {
          if p.password_protected {
            return Err(crate::backend_error("PROFILE_LOCKED"));
          }
          for dir in caches(&p.get_profile_data_path(&profiles), &p.browser).map_err(failure)? {
            fs::remove_dir_all(dir).map_err(failure)?;
          }
        } else {
          let automatic = action == Action::Automatic;
          let previous = rows
            .iter()
            .filter(|r| r.source == id && r.automatic)
            .collect::<Vec<_>>();
          if !automatic
            || previous
              .first()
              .is_none_or(|r| crate::proxy_manager::now_secs().saturating_sub(r.created) >= 86400)
          {
            snapshot(&base, &profiles, &p, automatic).map_err(failure)?;
            if automatic {
              for old in previous.iter().skip(2) {
                fs::remove_dir_all(base.join(old.id.to_string())).map_err(failure)?;
              }
            }
          }
        }
      }
    }
    report.backups = snapshots(&base).map_err(failure)?;
    Ok(report)
  })
  .await
  .map_err(failure)?
}

#[cfg(test)]
mod tests {
  use super::*;
  #[test]
  fn independent_restore_and_corruption_check() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("snapshots");
    let profiles = dir.path().join("profiles");
    let p = BrowserProfile {
      id: Uuid::new_v4(),
      name: "Example".into(),
      sync_mode: SyncMode::Regular,
      ..Default::default()
    };
    let path = p.get_profile_data_path(&profiles);
    fs::create_dir_all(path.join("Default")).unwrap();
    fs::write(path.join("Default/preferences"), "original").unwrap();
    let row = snapshot(&base, &profiles, &p, false).unwrap();
    fs::write(path.join("Default/preferences"), "changed").unwrap();
    let copy = restore(&base, &profiles, &row).unwrap();
    assert_ne!(copy.id, p.id);
    assert_eq!(copy.sync_mode, SyncMode::Disabled);
    assert_eq!(
      fs::read_to_string(
        copy
          .get_profile_data_path(&profiles)
          .join("Default/preferences")
      )
      .unwrap(),
      "original"
    );
    fs::write(
      base
        .join(row.id.to_string())
        .join("profile/Default/preferences"),
      "tampered",
    )
    .unwrap();
    assert!(restore(&base, &profiles, &row).is_err());
    assert_eq!(
      fs::read_to_string(path.join("Default/preferences")).unwrap(),
      "changed"
    );
  }
  #[test]
  fn protected_backup_is_still_sealed_after_the_source_is_gone() {
    use crate::profile::encryption::{decrypt_profile_dir, encrypt_profile_dir};
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("snapshots");
    let profiles = dir.path().join("profiles");
    let p = BrowserProfile {
      id: Uuid::new_v4(),
      password_protected: true,
      encryption_salt: Some("test-salt".into()),
      ..Default::default()
    };
    let store = p.get_profile_data_path(&profiles);
    let plain = dir.path().join("plain");
    fs::create_dir_all(&plain).unwrap();
    fs::write(plain.join("prefs.js"), "fixture").unwrap();
    assert!(snapshot(&base, &profiles, &p, false).is_err());
    encrypt_profile_dir(&[9; 32], &plain, &store, &[]).unwrap();
    let row = snapshot(&base, &profiles, &p, false).unwrap();
    fs::remove_dir_all(&profiles).unwrap();
    let copy = restore(&base, &profiles, &row).unwrap();
    assert!(copy.password_protected);
    assert_eq!(copy.encryption_salt, p.encryption_salt);
    let path = copy.get_profile_data_path(&profiles);
    assert!(!path.join("prefs.js").exists());
    let opened = dir.path().join("opened");
    decrypt_profile_dir(&[9; 32], &path, &opened).unwrap();
    assert_eq!(
      fs::read_to_string(opened.join("prefs.js")).unwrap(),
      "fixture"
    );
  }

  #[test]
  fn cache_scope_excludes_site_storage() {
    let d = tempfile::tempdir().unwrap();
    for path in [
      "Default/Cache",
      "Default/Service Worker/CacheStorage",
      "Default/IndexedDB",
      "cache2",
    ] {
      fs::create_dir_all(d.path().join(path)).unwrap();
    }
    assert_eq!(
      caches(d.path(), "fury").unwrap(),
      vec![d.path().join("Default/Cache")]
    );
    assert_eq!(
      caches(d.path(), "camoufox").unwrap(),
      vec![d.path().join("cache2")]
    );
  }
}
