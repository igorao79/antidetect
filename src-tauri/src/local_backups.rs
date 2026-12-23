//! Local, self-contained snapshots. Restoring publishes a new, unsynced profile
//! only after all files have been copied and verified. Never read the RAM copy.
use crate::profile::{manager::run_blocking, types::SyncMode, BrowserProfile, ProfileManager};
use serde::{Deserialize, Serialize};
use std::{
  collections::BTreeSet,
  fs,
  io::{self, Read},
  path::{Path, PathBuf},
  time::Duration,
};
use uuid::Uuid;

/// Kept free on the disk whatever a copy needs, so making one never fills it.
const FREE_SPACE_RESERVE: u64 = 512 * 1024 * 1024;
/// When to try the copy of a stopped profile. The first wait lets a protected
/// profile be sealed; the later ones are for one that is still closing.
const AUTOMATIC_TRIES: [Duration; 5] = [
  Duration::from_secs(4),
  Duration::from_secs(10),
  Duration::from_secs(30),
  Duration::from_secs(60),
  Duration::from_secs(120),
];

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

/// A copy whose description cannot be read: it takes space and can only be
/// deleted.
#[derive(Serialize)]
struct Unreadable {
  id: Uuid,
  bytes: u64,
}

#[derive(Default, Serialize)]
pub struct Report {
  profiles: Vec<Usage>,
  backups: Vec<Snapshot>,
  unreadable: Vec<Unreadable>,
  /// Profiles copied by themselves after they stop.
  automatic: BTreeSet<Uuid>,
  restored: Option<String>,
}

fn failure(err: impl std::fmt::Display) -> String {
  crate::coded_failure("LOCAL_STORAGE_OPERATION_FAILED", err)
}

/// `failure` for a copy or a restore, where a full disk has its own answer.
fn copy_failure(err: io::Error) -> String {
  if matches!(
    err.kind(),
    io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
  ) {
    return crate::backend_error("LOCAL_BACKUP_NO_SPACE");
  }
  failure(err)
}

fn automatic_file() -> PathBuf {
  crate::app_dirs::data_subdir().join("automatic_backups.json")
}

fn automatic_profiles() -> io::Result<BTreeSet<Uuid>> {
  Ok(crate::app_dirs::read_json(&automatic_file())?.unwrap_or_default())
}

fn set_automatic(id: Uuid, on: bool) -> io::Result<()> {
  let mut profiles = automatic_profiles()?;
  let changed = if on {
    profiles.insert(id)
  } else {
    profiles.remove(&id)
  };
  if !changed {
    return Ok(());
  }
  fs::create_dir_all(crate::app_dirs::data_subdir())?;
  crate::app_dirs::write_owner_only(&automatic_file(), &serde_json::to_vec(&profiles)?)
}

/// Whether the disk has room. Copying within one APFS disk shares the blocks
/// and takes none; when it cannot (another disk), the copy itself runs into
/// the end of the disk and is undone.
fn has_room(free: Option<u64>, needed: u64, shares_blocks: bool) -> bool {
  let needed = if shares_blocks { 0 } else { needed };
  free.is_none_or(|free| free >= needed.saturating_add(FREE_SPACE_RESERVE))
}

fn check_room(folder: &Path, needed: u64) -> io::Result<()> {
  let free = crate::app_dirs::free_disk_space(folder);
  if has_room(free, needed, cfg!(target_os = "macos")) {
    return Ok(());
  }
  Err(io::ErrorKind::StorageFull.into())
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

fn unreadable(base: &Path, readable: &[Snapshot]) -> io::Result<Vec<Unreadable>> {
  if !directory(base)? {
    return Ok(vec![]);
  }
  Ok(
    fs::read_dir(base)?
      .flatten()
      .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
      .filter_map(|entry| Uuid::parse_str(&entry.file_name().to_string_lossy()).ok())
      .filter(|id| !readable.iter().any(|row| row.id == *id))
      .map(|id| Unreadable {
        id,
        bytes: size(&base.join(id.to_string())).unwrap_or(0),
      })
      .collect(),
  )
}

/// The settings the newest copy of a profile holds, for one whose own cannot
/// be read any more (`startup_report`).
pub fn newest_settings_of(id: Uuid) -> Option<BrowserProfile> {
  let base = root();
  snapshots(&base)
    .ok()?
    .iter()
    .filter(|row| row.source == id)
    .find_map(|row| {
      let metadata = fs::read(base.join(row.id.to_string()).join("profile.json")).ok()?;
      serde_json::from_slice::<BrowserProfile>(&metadata).ok()
    })
    .filter(|profile| profile.id == id)
}

// Deterministic traversal and length-prefixed paths let the restore check
// detect removed, renamed and truncated files as well as changed contents.
// `skip` names folders left out of a new copy; a restore takes everything the
// copy holds, or the digest of an older one would not match.
fn transfer(
  from: &Path,
  to: &Path,
  prefix: &Path,
  skip: &[PathBuf],
  hash: &mut blake3::Hasher,
) -> io::Result<u64> {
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
            | crate::profile::encryption::BASELINE_FILE_NAME
        )
      )
    {
      continue;
    }
    let kind = e.file_type()?;
    let dst = to.join(&name);
    let rel = prefix.join(&name);
    if kind.is_dir() {
      if skip.contains(&e.path()) {
        continue;
      }
      bytes += transfer(&e.path(), &dst, &rel, skip, hash)?;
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
      hand_to_disk(&file);
    }
  }
  Ok(bytes)
}

/// Hand a copied file to the disk before the description that vouches for it
/// is written; that write flushes the disk's own cache for all of them.
fn hand_to_disk(file: &fs::File) {
  #[cfg(unix)]
  {
    use std::os::fd::AsRawFd;
    // SAFETY: the descriptor is open for the whole call.
    unsafe { libc::fsync(file.as_raw_fd()) };
  }
  #[cfg(not(unix))]
  let _ = file;
}

fn snapshot(
  base: &Path,
  profiles: &Path,
  p: &BrowserProfile,
  automatic: bool,
) -> io::Result<Snapshot> {
  let root = profiles.join(p.id.to_string());
  snapshot_of(
    base,
    &p.get_profile_data_path(profiles),
    &root,
    p,
    automatic,
  )
}

/// A copy of the files in `src`, with the salts that lie in `root`.
fn snapshot_of(
  base: &Path,
  src: &Path,
  root: &Path,
  p: &BrowserProfile,
  automatic: bool,
) -> io::Result<Snapshot> {
  if p.password_protected && crate::profile::encryption::sealed_stamp(src).is_none() {
    return Err(io::ErrorKind::InvalidData.into());
  }
  fs::create_dir_all(base)?;
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(base, fs::Permissions::from_mode(0o700))?;
  }
  // A sealed profile hides what its folders are; everything is copied.
  let skip = if p.password_protected {
    vec![]
  } else {
    caches(src, &p.browser)?
  };
  let cached: u64 = skip.iter().filter_map(|dir| size(dir).ok()).sum();
  check_room(base, size(src)?.saturating_sub(cached))?;
  let stage = crate::app_dirs::staging_folder(base)?;
  let metadata = serde_json::to_vec(p)?;
  let mut hash = blake3::Hasher::new();
  hash.update(&metadata);
  let target = stage.path().join("profile");
  let bytes = if directory(src)? {
    transfer(src, &target, Path::new(""), &skip, &mut hash)?
  } else if p.last_launch.is_none() && !p.password_protected {
    fs::create_dir(target)?;
    0
  } else {
    return Err(io::ErrorKind::NotFound.into());
  };
  // Beside the copy as beside the profile. The record names the salt of a
  // sealed one, but not always the right one.
  crate::profile::seal_salt::carry(root, stage.path())?;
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
  crate::app_dirs::write_owner_only(&stage.path().join("profile.json"), &metadata)?;
  crate::app_dirs::write_owner_only(
    &stage.path().join("snapshot.json"),
    &serde_json::to_vec(&row)?,
  )?;
  fs::rename(stage.path(), base.join(row.id.to_string()))?;
  Ok(row)
}

/// The folder of the local copies, made when it is not there yet.
pub(crate) fn ready_root() -> io::Result<PathBuf> {
  let base = root();
  fs::create_dir_all(&base)?;
  Ok(base)
}

/// Adds the copy of `profile` found under `profiles` to the local copies, for a
/// sync about to replace it. It stays until the person removes it.
pub(crate) async fn keep_copy(profiles: PathBuf, profile: BrowserProfile) -> Result<(), String> {
  let _serial = LOCK.lock().await;
  run_blocking(move || {
    use crate::profile::encryption::{contents, Contents};
    let sealed = contents(&profile.get_profile_data_path(&profiles)) == Contents::Sealed;
    // A password set or removed on another device can be in the record already.
    let as_it_lies = BrowserProfile {
      password_protected: sealed,
      ..profile
    };
    snapshot(&root(), &profiles, &as_it_lies, false)
  })
  .await
  .map_err(|e| e.to_string())?
  .map(|row| {
    log::info!(
      "Local copy kept before a sync profile={} copy={}",
      row.source,
      row.id
    )
  })
  .map_err(|e| e.to_string())
}

/// Adds the files in `src` to the local copies of `profile`, with the salts
/// that lie in `root`. Blocks, and waits for a copy being made.
pub(crate) fn keep_folder(src: &Path, root: &Path, profile: &BrowserProfile) -> io::Result<()> {
  let _serial = LOCK.blocking_lock();
  let row = snapshot_of(&self::root(), src, root, profile, false)?;
  log::info!(
    "Local copy kept of a decrypted copy profile={} copy={} protected={}",
    row.source,
    row.id,
    row.protected
  );
  Ok(())
}

fn restore(base: &Path, profiles: &Path, row: &Snapshot) -> io::Result<BrowserProfile> {
  let src = base.join(row.id.to_string());
  let metadata = fs::read(src.join("profile.json"))?;
  let mut p: BrowserProfile = serde_json::from_slice(&metadata)?;
  fs::create_dir_all(profiles)?;
  let parent = profiles.parent().unwrap_or(profiles);
  check_room(parent, row.bytes)?;
  let stage = crate::app_dirs::staging_folder(parent)?;
  let mut hash = blake3::Hasher::new();
  hash.update(&metadata);
  let bytes = transfer(
    &src.join("profile"),
    &stage.path().join("profile"),
    Path::new(""),
    &[],
    &mut hash,
  )?;
  if bytes != row.bytes
    || hash.finalize().to_hex().as_str() != row.digest
    || row.source != p.id
    || p.password_protected != row.protected
  {
    return Err(io::ErrorKind::InvalidData.into());
  }
  crate::profile::seal_salt::carry(&src, stage.path())?;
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
  crate::app_dirs::write_owner_only(
    &stage.path().join("metadata.json"),
    &serde_json::to_vec_pretty(&p)?,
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
  AutomaticOn,
  AutomaticOff,
}

/// Held while the copies change. Taken last, after a profile's sync lock, its
/// launch lock and its copy lock: a sync that keeps a copy holds those.
static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// One action after another. Taken before any lock of a profile, so those that
/// wait their turn hold up neither its launch nor its sync.
static ACTIONS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A profile has stopped: copy it when it is due and the person asked for
/// that. Runs in the backend, so it does not depend on what the window shows.
pub fn after_stop(profile_id: &str) {
  let Ok(id) = Uuid::parse_str(profile_id) else {
    return;
  };
  match automatic_profiles() {
    Ok(profiles) if profiles.contains(&id) => {}
    Ok(_) => return,
    Err(e) => return log::warn!("Automatic backup list unreadable err=\"{e}\""),
  }
  tauri::async_runtime::spawn(async move {
    for wait in AUTOMATIC_TRIES {
      tokio::time::sleep(wait).await;
      match local_profile_storage(Action::Automatic, Some(id)).await {
        Ok(_) => {
          let _ = crate::events::emit("local-backups-changed", id);
          return;
        }
        // Still closing, or opened again: the next stop asks again.
        Err(e) if e.contains("\"PROFILE_RUNNING\"") => {}
        Err(e) => {
          log::error!("Automatic backup failed profile={id} err={e:?}");
          let _ = crate::events::emit(
            "local-backup-failed",
            serde_json::json!({ "profile_id": id, "error": e }),
          );
          return;
        }
      }
    }
    log::info!("Automatic backup put off, the profile is running profile={id}");
  });
}

#[tauri::command]
pub async fn local_profile_storage(action: Action, id: Option<Uuid>) -> Result<Report, String> {
  // Reading the list waits for nobody: a copy being made is not in it yet.
  let _turn = match action {
    Action::List => None,
    _ => Some(ACTIONS.lock().await),
  };
  let of_profile = match action {
    Action::Create | Action::Automatic | Action::ClearCache => {
      Some(id.ok_or_else(|| crate::backend_error("PROFILE_NOT_FOUND"))?)
    }
    _ => None,
  };
  let guards = if let Some(id) = of_profile {
    let id = id.to_string();
    // A sync replaces the profile's files one by one; a copy taken meanwhile
    // would hold files of two versions. Its lock comes first: a launch pressed
    // during that wait must not find the profile taken by a copy.
    let syncing = crate::sync::profile_sync_lock(&id).lock_owned().await;
    let launch = crate::browser_runner::try_lock_profile_launch(&id)
      .await
      .ok_or_else(|| crate::backend_error("PROFILE_RUNNING"))?;
    Some((syncing, launch))
  } else {
    None
  };
  run_blocking(move || {
    let _guards = guards;
    let copy = of_profile.map(|id| crate::profile::password::copy_lock(&id));
    let _copy = copy
      .as_ref()
      .map(|lock| lock.lock().unwrap_or_else(|e| e.into_inner()));
    let _serial = (action != Action::List).then(|| LOCK.blocking_lock());
    let manager = ProfileManager::instance();
    let profiles = manager.get_profiles_dir();
    let base = root();
    let mut report = Report::default();
    let rows = snapshots(&base).map_err(failure)?;
    match action {
      Action::List => {}
      Action::Scan => report.profiles = scan(manager)?,
      Action::AutomaticOn | Action::AutomaticOff => {
        let id = id.ok_or_else(|| crate::backend_error("PROFILE_NOT_FOUND"))?;
        set_automatic(id, action == Action::AutomaticOn).map_err(failure)?;
      }
      Action::Delete => {
        // An unreadable copy can be deleted too; its name is all it needs.
        let copy = id
          .map(|id| base.join(id.to_string()))
          .filter(|path| path.is_dir())
          .ok_or_else(|| crate::backend_error("PROFILE_NOT_FOUND"))?;
        fs::remove_dir_all(copy).map_err(failure)?;
      }
      Action::Restore => {
        let row = rows
          .iter()
          .find(|row| Some(row.id) == id)
          .ok_or_else(|| crate::backend_error("PROFILE_NOT_FOUND"))?;
        let p = restore(&base, &profiles, row).map_err(copy_failure)?;
        report.restored = Some(p.name);
        let _ = crate::events::emit_empty("profiles-changed");
      }
      Action::Create | Action::Automatic | Action::ClearCache => {
        let id = id.ok_or_else(|| crate::backend_error("PROFILE_NOT_FOUND"))?;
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
            snapshot(&base, &profiles, &p, automatic).map_err(copy_failure)?;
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
    report.unreadable = unreadable(&base, &report.backups).map_err(failure)?;
    report.automatic = automatic_profiles().map_err(failure)?;
    Ok(report)
  })
  .await
  .map_err(failure)?
}

/// A copy of a stored profile in the test's own data folder.
#[cfg(test)]
pub fn snapshot_for_test(profile: &BrowserProfile) {
  let profiles = ProfileManager::instance().get_profiles_dir();
  snapshot(&root(), &profiles, profile, false).unwrap();
}

/// Every copy in the test's own data folder, brought back as a profile.
#[cfg(test)]
pub fn brought_back_for_test() -> Vec<BrowserProfile> {
  let profiles = ProfileManager::instance().get_profiles_dir();
  let rows = snapshots(&root()).unwrap();
  rows
    .iter()
    .map(|row| restore(&root(), &profiles, row).unwrap())
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_copy_leaves_the_browser_caches_out_and_still_restores() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("snapshots");
    let profiles = dir.path().join("profiles");
    let p = BrowserProfile {
      id: Uuid::new_v4(),
      browser: "camoufox".into(),
      ..Default::default()
    };
    let path = p.get_profile_data_path(&profiles);
    fs::create_dir_all(path.join("cache2/entries")).unwrap();
    fs::create_dir_all(path.join("storage/default/cache2")).unwrap();
    fs::write(path.join("cache2/entries/1"), vec![0u8; 5000]).unwrap();
    fs::write(path.join("storage/default/cache2/site"), "kept").unwrap();
    fs::write(path.join("cookies.sqlite"), "logins").unwrap();

    let row = snapshot(&base, &profiles, &p, false).unwrap();
    assert_eq!(row.bytes, 10);
    let copy = restore(&base, &profiles, &row).unwrap();
    let restored = copy.get_profile_data_path(&profiles);
    assert!(!restored.join("cache2").exists());
    assert!(restored.join("storage/default/cache2/site").exists());
    assert!(restored.join("cookies.sqlite").exists());
  }

  #[test]
  fn a_copy_made_with_its_caches_before_still_restores() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("snapshots");
    let profiles = dir.path().join("profiles");
    // What an earlier version wrote: the folder names of a browser it did not
    // know the caches of are copied whole, and so were everyone's.
    let mut p = BrowserProfile {
      id: Uuid::new_v4(),
      browser: "unknown".into(),
      ..Default::default()
    };
    let path = p.get_profile_data_path(&profiles);
    fs::create_dir_all(path.join("cache2")).unwrap();
    fs::write(path.join("cache2/1"), "cached").unwrap();
    let row = snapshot(&base, &profiles, &p, false).unwrap();
    p = restore(&base, &profiles, &row).unwrap();
    assert!(p.get_profile_data_path(&profiles).join("cache2/1").exists());
  }

  #[test]
  fn a_copy_needs_room_on_the_disk() {
    let mb = 1024 * 1024;
    assert!(has_room(Some(2000 * mb), 1000 * mb, false));
    assert!(!has_room(Some(1200 * mb), 1000 * mb, false));
    // Shared blocks take no space, but the reserve stays.
    assert!(has_room(Some(1200 * mb), 9000 * mb, true));
    assert!(!has_room(Some(100 * mb), 9000 * mb, true));
    assert!(has_room(None, u64::MAX, false));
    assert!(copy_failure(io::ErrorKind::StorageFull.into()).contains("LOCAL_BACKUP_NO_SPACE"));
  }

  #[test]
  fn a_copy_that_cannot_be_read_is_still_listed_to_be_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let broken = Uuid::new_v4();
    let folder = dir.path().join(broken.to_string());
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("snapshot.json"), "{").unwrap();
    fs::create_dir_all(dir.path().join(".owl-stage-1")).unwrap();
    let rows = snapshots(dir.path()).unwrap();
    assert!(rows.is_empty());
    let listed = unreadable(dir.path(), &rows).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!((listed[0].id, listed[0].bytes), (broken, 1));
  }

  #[tokio::test]
  async fn the_automatic_choice_is_kept_on_disk_and_copies_once_a_day() {
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(temp.path().to_path_buf());
    let manager = ProfileManager::instance();
    let p = BrowserProfile {
      id: Uuid::new_v4(),
      name: "Daily".into(),
      ..Default::default()
    };
    manager.save_profile(&p).unwrap();

    let report = local_profile_storage(Action::AutomaticOn, Some(p.id))
      .await
      .unwrap();
    assert_eq!(report.automatic.iter().collect::<Vec<_>>(), [&p.id]);
    for _ in 0..2 {
      let report = local_profile_storage(Action::Automatic, Some(p.id))
        .await
        .unwrap();
      assert_eq!(report.backups.len(), 1);
    }
    let report = local_profile_storage(Action::AutomaticOff, Some(p.id))
      .await
      .unwrap();
    assert!(report.automatic.is_empty());
  }

  #[tokio::test]
  async fn a_copy_waits_for_the_sync_of_its_profile() {
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(temp.path().to_path_buf());
    let p = BrowserProfile {
      id: Uuid::new_v4(),
      ..Default::default()
    };
    ProfileManager::instance().save_profile(&p).unwrap();
    let syncing = crate::sync::profile_sync_lock(&p.id.to_string())
      .lock_owned()
      .await;
    let copy = local_profile_storage(Action::Create, Some(p.id));
    tokio::pin!(copy);
    assert!(tokio::time::timeout(Duration::from_millis(200), &mut copy)
      .await
      .is_err());
    drop(syncing);
    assert_eq!(copy.await.unwrap().backups.len(), 1);
  }

  #[tokio::test]
  async fn a_sync_keeps_its_copy_while_another_waits_for_that_sync() {
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(temp.path().to_path_buf());
    let p = BrowserProfile {
      id: Uuid::new_v4(),
      ..Default::default()
    };
    ProfileManager::instance().save_profile(&p).unwrap();
    let syncing = crate::sync::profile_sync_lock(&p.id.to_string())
      .lock_owned()
      .await;
    let copy = local_profile_storage(Action::Create, Some(p.id));
    tokio::pin!(copy);
    assert!(tokio::time::timeout(Duration::from_millis(200), &mut copy)
      .await
      .is_err());

    // The sync found an earlier version and puts this computer's copy away.
    let profiles = ProfileManager::instance().get_profiles_dir();
    tokio::time::timeout(Duration::from_secs(20), keep_copy(profiles, p))
      .await
      .expect("the two wait for each other")
      .unwrap();
    drop(syncing);
    assert_eq!(copy.await.unwrap().backups.len(), 2);
  }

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
  fn a_sealed_copy_takes_along_the_salts_that_may_open_it() {
    use crate::profile::{encryption::encrypt_profile_dir, seal_salt};
    use crate::sync::encryption::generate_salt;
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("snapshots");
    let profiles = dir.path().join("profiles");
    let (sealed_with, before) = (generate_salt(), generate_salt());
    // The record already names the salt of the password set elsewhere.
    let p = BrowserProfile {
      id: Uuid::new_v4(),
      password_protected: true,
      encryption_salt: Some(generate_salt()),
      ..Default::default()
    };
    let plain = dir.path().join("plain");
    fs::create_dir_all(&plain).unwrap();
    fs::write(plain.join("prefs.js"), "fixture").unwrap();
    encrypt_profile_dir(&[9; 32], &plain, &p.get_profile_data_path(&profiles), &[]).unwrap();
    let root = profiles.join(p.id.to_string());
    seal_salt::set(&root, Some(&sealed_with));
    seal_salt::remember(&root, &before);

    let row = snapshot(&base, &profiles, &p, false).unwrap();
    let copy = restore(&base, &profiles, &row).unwrap();

    let root = profiles.join(copy.id.to_string());
    let record = copy.encryption_salt.as_deref();
    assert_eq!(
      seal_salt::candidates(&root, record),
      [sealed_with, p.encryption_salt.unwrap(), before]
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
