use directories::BaseDirs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

static BASE_DIRS: OnceLock<BaseDirs> = OnceLock::new();
static PORTABLE_DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

fn base_dirs() -> &'static BaseDirs {
  BASE_DIRS.get_or_init(|| BaseDirs::new().expect("Failed to get base directories"))
}

/// Returns the portable base directory if a `.portable` marker exists next to the executable.
pub fn portable_dir() -> Option<&'static PathBuf> {
  PORTABLE_DIR
    .get_or_init(|| {
      std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|p| p.to_path_buf()))
        .filter(|dir| dir.join(".portable").exists())
    })
    .as_ref()
}

/// Returns true if the app is running in portable mode.
pub fn is_portable() -> bool {
  portable_dir().is_some()
}

/// A Linux app sandbox that Donut can be installed through. In either one the
/// app cannot replace its own files, and it does not see the desktop's
/// default-application settings the way a .deb or .rpm install does.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxSandbox {
  Flatpak,
  Snap,
}

/// The sandbox this process runs in, or `None` for a regular install.
#[cfg(target_os = "linux")]
pub fn linux_sandbox() -> Option<LinuxSandbox> {
  static SANDBOX: OnceLock<Option<LinuxSandbox>> = OnceLock::new();
  *SANDBOX.get_or_init(|| {
    detect_linux_sandbox(
      std::path::Path::new("/.flatpak-info").exists(),
      std::env::var_os("SNAP").map(PathBuf::from).as_deref(),
      std::env::current_exe().ok().as_deref(),
    )
  })
}

/// Flatpak writes `/.flatpak-info` into every sandbox. A snap is recognised by
/// the executable living under `$SNAP`, not by the variable alone: a snapped
/// terminal or IDE leaks `SNAP` into every program started from it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn detect_linux_sandbox(
  flatpak_info_exists: bool,
  snap_dir: Option<&std::path::Path>,
  exe: Option<&std::path::Path>,
) -> Option<LinuxSandbox> {
  if flatpak_info_exists {
    return Some(LinuxSandbox::Flatpak);
  }
  match (snap_dir, exe) {
    // An empty `SNAP` is a prefix of every path.
    (Some(snap), Some(exe)) if !snap.as_os_str().is_empty() && exe.starts_with(snap) => {
      Some(LinuxSandbox::Snap)
    }
    _ => None,
  }
}

/// Optional single-root override for all on-disk state. Set
/// `DONUTBROWSER_DATA_ROOT=/path` (e.g. a tmpfs mount) to relocate
/// data/cache/logs under `<root>/{data,cache,logs}` without touching the real
/// dev/prod directories. The more specific `DONUTBROWSER_DATA_DIR` /
/// `DONUTBROWSER_CACHE_DIR` overrides still take precedence over this.
fn data_root() -> Option<PathBuf> {
  std::env::var_os("DONUTBROWSER_DATA_ROOT")
    .filter(|v| !v.is_empty())
    .map(PathBuf::from)
}

/// Where logs go when something other than the platform default applies:
/// `<root>/logs` for `DONUTBROWSER_DATA_ROOT`, else `<exe dir>/logs` in
/// portable mode. `None` means the platform default app log dir.
///
/// Portable belongs here for the same reason `data_dir` and `cache_dir` honour
/// it: a portable install is expected to keep its state beside the executable.
/// Logs were the one thing still written to the host machine, which quietly
/// defeated that.
pub fn log_dir_override() -> Option<PathBuf> {
  log_dir_for(data_root(), portable_dir())
}

/// Split out from `log_dir_override` so the precedence is testable without a
/// real `.portable` marker sitting next to the test binary.
fn log_dir_for(root: Option<PathBuf>, portable: Option<&PathBuf>) -> Option<PathBuf> {
  if let Some(root) = root {
    return Some(root.join("logs"));
  }
  portable.map(|dir| dir.join("logs"))
}

/// File name `tauri-plugin-window-state` persists geometry under.
pub const WINDOW_STATE_FILENAME: &str = ".window-state.json";

/// True when app state has been moved off the platform default location, by
/// portable mode or by either directory override.
fn state_is_relocated() -> bool {
  std::env::var_os("DONUTBROWSER_DATA_DIR").is_some_and(|v| !v.is_empty())
    || data_root().is_some()
    || portable_dir().is_some()
}

/// Absolute path the window-state file should live at, or `None` to leave the
/// plugin on its platform default.
///
/// `tauri-plugin-window-state` resolves its file as
/// `app_config_dir().join(filename)` and exposes no way to change the
/// directory, so the only lever is the file name. Handing it an ABSOLUTE path
/// works because `Path::join` discards the base when the argument is absolute,
/// which lands the file with the rest of our relocated state instead of on the
/// host machine. If a future plugin version sanitises the name to a bare file
/// component this silently reverts to the default directory, which is why the
/// first-run probe in `lib.rs` reads this same function rather than assuming.
///
/// A relocation that resolves to a relative path is rejected: see
/// `window_state_override_for`.
pub fn window_state_path_override() -> Option<PathBuf> {
  window_state_override_for(state_is_relocated(), data_dir())
}

/// Split out from `window_state_path_override` so the absolute-path rule is
/// testable without mutating process-wide environment variables.
///
/// A relative override is worse than no override: the plugin would resolve it
/// against `app_config_dir` and write into an intermediate directory it never
/// creates, so every save fails with ENOENT and is swallowed by the plugin's
/// fire-and-forget exit handler. Falling back to the platform default at least
/// persists geometry.
fn window_state_override_for(relocated: bool, data_dir: PathBuf) -> Option<PathBuf> {
  if !relocated {
    return None;
  }
  let path = data_dir.join(WINDOW_STATE_FILENAME);
  if !path.is_absolute() {
    log::warn!(
      "Relative window-state path ignored: geometry would not persist; set DONUTBROWSER_DATA_DIR or DONUTBROWSER_DATA_ROOT to an absolute path path=\"{}\"",
      path.display()
    );
    return None;
  }
  Some(path)
}

/// Where the window-state file actually is, override or not. Used for the
/// first-run probe, which must agree with whatever the plugin was configured
/// with or portable installs re-apply the default geometry on every launch.
pub fn window_state_path<R: tauri::Runtime>(handle: &tauri::AppHandle<R>) -> Option<PathBuf> {
  if let Some(path) = window_state_path_override() {
    return Some(path);
  }
  use tauri::Manager;
  handle
    .path()
    .app_config_dir()
    .ok()
    .map(|dir| dir.join(WINDOW_STATE_FILENAME))
}

pub fn app_name() -> &'static str {
  if cfg!(debug_assertions) {
    "AntidetectDev"
  } else {
    "Antidetect"
  }
}

pub fn data_dir() -> PathBuf {
  #[cfg(test)]
  {
    if let Some(dir) = TEST_DATA_DIR.with(|cell| cell.borrow().clone()) {
      return dir;
    }
  }

  if let Ok(dir) = std::env::var("DONUTBROWSER_DATA_DIR") {
    return PathBuf::from(dir);
  }

  if let Some(root) = data_root() {
    return root.join("data");
  }

  if let Some(dir) = portable_dir() {
    return dir.join("data");
  }

  base_dirs().data_local_dir().join(app_name())
}

pub fn cache_dir() -> PathBuf {
  #[cfg(test)]
  {
    if let Some(dir) = TEST_CACHE_DIR.with(|cell| cell.borrow().clone()) {
      return dir;
    }
  }

  if let Ok(dir) = std::env::var("DONUTBROWSER_CACHE_DIR") {
    return PathBuf::from(dir);
  }

  if let Some(root) = data_root() {
    return root.join("cache");
  }

  if let Some(dir) = portable_dir() {
    return dir.join("cache");
  }

  base_dirs().cache_dir().join(app_name())
}

pub fn profiles_dir() -> PathBuf {
  data_dir().join("profiles")
}

pub fn binaries_dir() -> PathBuf {
  data_dir().join("binaries")
}

pub fn data_subdir() -> PathBuf {
  data_dir().join("data")
}

pub fn settings_dir() -> PathBuf {
  data_dir().join("settings")
}

/// Whether a name read from sync or an automation client can become one path
/// part under a data directory.
///
/// Ids and file names such as an extension's `file_name` or a proxy's `id`
/// arrive in JSON from the sync server and from the REST API. `..`, a separator
/// or an absolute path would read, write or delete outside the entity's own
/// directory: a crafted extension `file_name` wrote anywhere the user can
/// write, and an extension id of `..` led a remote tombstone to remove the
/// whole data directory.
pub fn is_plain_path_part(value: &str) -> bool {
  !value.is_empty()
    && value != "."
    && value != ".."
    && !value.contains(['/', '\\', '\0'])
    // `C:name` carries a drive prefix on Windows; elsewhere `:` is an ordinary
    // character, which a linked folder on macOS may well have.
    && !(cfg!(windows) && value.contains(':'))
}

/// Whether `path`, joined to a folder, stays inside that folder: a relative
/// path of plain names. For paths that come from another computer.
pub fn is_inside_path(path: &str) -> bool {
  use std::path::Component;
  let parsed = std::path::Path::new(path);
  !path.is_empty()
    && !parsed.is_absolute()
    && parsed
      .components()
      .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
}

pub fn proxies_dir() -> PathBuf {
  data_dir().join("proxies")
}

pub fn proxy_workers_dir() -> PathBuf {
  cache_dir().join("proxy_workers")
}

pub fn vpn_dir() -> PathBuf {
  data_dir().join("vpn")
}

pub fn extensions_dir() -> PathBuf {
  data_dir().join("extensions")
}

pub fn dns_blocklist_dir() -> PathBuf {
  cache_dir().join("dns_blocklists")
}

/// Resolve the directory that tauri-plugin-log writes to. Mirrors the
/// `LogDir` target used in the plugin builder so the path matches what's
/// actually on disk for this OS.
pub fn log_dir<R: tauri::Runtime>(handle: &tauri::AppHandle<R>) -> PathBuf {
  if let Some(dir) = log_dir_override() {
    return dir;
  }
  use tauri::Manager;
  handle
    .path()
    .app_log_dir()
    .unwrap_or_else(|_| std::env::temp_dir())
}

#[cfg(test)]
thread_local! {
  static TEST_DATA_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
  static TEST_CACHE_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub struct TestDirGuard {
  kind: TestDirKind,
}

#[cfg(test)]
enum TestDirKind {
  Data,
  Cache,
}

#[cfg(test)]
impl Drop for TestDirGuard {
  fn drop(&mut self) {
    match self.kind {
      TestDirKind::Data => TEST_DATA_DIR.with(|cell| *cell.borrow_mut() = None),
      TestDirKind::Cache => TEST_CACHE_DIR.with(|cell| *cell.borrow_mut() = None),
    }
  }
}

#[cfg(test)]
pub fn set_test_data_dir(dir: PathBuf) -> TestDirGuard {
  TEST_DATA_DIR.with(|cell| *cell.borrow_mut() = Some(dir));
  TestDirGuard {
    kind: TestDirKind::Data,
  }
}

#[cfg(test)]
pub fn set_test_cache_dir(dir: PathBuf) -> TestDirGuard {
  TEST_CACHE_DIR.with(|cell| *cell.borrow_mut() = Some(dir));
  TestDirGuard {
    kind: TestDirKind::Cache,
  }
}

/// Restrict a just-written file to owner-only read/write (`0600`) on Unix so
/// other local users/processes can't read secret material (tokens, E2E
/// password, encrypted vault files). Best-effort: the write already succeeded,
/// so a permission failure is logged, not propagated. On Windows the per-user
/// profile ACL already restricts access, so this is a no-op there.
pub fn restrict_to_owner(path: &std::path::Path) {
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt;
    if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
      log::warn!(
        "Owner-only permission set failed path=\"{}\" err=\"{e}\"",
        path.display()
      );
    }
  }
  #[cfg(not(unix))]
  {
    let _ = path;
  }
}

/// Write sensitive data without creating a wider-permission file first.
///
/// For a file that is written as a stream (a log). Data files go through
/// `write_owner_only`, which never leaves a cut one behind.
pub fn create_owner_only(path: &std::path::Path) -> std::io::Result<std::fs::File> {
  if path.exists() {
    restrict_to_owner(path);
  }
  let mut options = std::fs::OpenOptions::new();
  options.create(true).truncate(true).write(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
  }
  let file = options.open(path)?;
  restrict_to_owner(path);
  Ok(file)
}

/// Start of the name of the file every write goes through first. A crash can
/// leave one behind, which `remove_unfinished_writes` clears at startup.
const STAGED_PREFIX: &str = ".owl-write-";
const REPLACE_RETRY_ATTEMPTS: u32 = 25;
const REPLACE_RETRY_DELAY: Duration = Duration::from_millis(10);

/// Replace `path` with `content` in one step, readable by the owner only: the
/// one way data files are written. The bytes go to a file beside it and reach
/// the disk before the rename, so a full disk, a crash or a power cut leaves
/// the old file whole, and an error means nothing was changed.
pub fn write_owner_only(path: &Path, content: &[u8]) -> std::io::Result<()> {
  use std::io::Write;
  replace_file(path, true, |file| file.write_all(content))
}

/// `write_owner_only` for a file that is made again when it is lost (a check
/// result, the state of a running worker): replaced in one step too, but not
/// flushed to the disk first, so writing many of them stays quick.
pub fn write_owner_only_cache(path: &Path, content: &[u8]) -> std::io::Result<()> {
  use std::io::Write;
  replace_file(path, false, |file| file.write_all(content))
}

fn replace_file(
  path: &Path,
  flush_to_disk: bool,
  write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
  let folder = match path.parent() {
    Some(parent) if !parent.as_os_str().is_empty() => parent,
    _ => Path::new("."),
  };
  // Made owner-only from the start, and removed again when anything fails.
  let mut staged = tempfile::Builder::new()
    .prefix(STAGED_PREFIX)
    .tempfile_in(folder)?;
  write(staged.as_file_mut())?;
  if flush_to_disk {
    staged.as_file().sync_all()?;
  }
  let mut attempt = 0;
  loop {
    match staged.persist(path) {
      Ok(_) => return Ok(()),
      Err(failed) if attempt < REPLACE_RETRY_ATTEMPTS && io_error_is_transient(&failed.error) => {
        staged = failed.file;
        attempt += 1;
        std::thread::sleep(REPLACE_RETRY_DELAY);
      }
      Err(failed) => return Err(failed.error),
    }
  }
}

/// Windows refuses to replace or open a file another handle holds without
/// `FILE_SHARE_DELETE`, and virus scanners open files exactly that way. Those
/// errors pass by themselves and are worth retrying; every other one is real.
#[cfg(windows)]
pub(crate) fn io_error_is_transient(error: &std::io::Error) -> bool {
  const ERROR_ACCESS_DENIED: i32 = 5;
  const ERROR_SHARING_VIOLATION: i32 = 32;
  const ERROR_LOCK_VIOLATION: i32 = 33;
  matches!(
    error.raw_os_error(),
    Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
  )
}

#[cfg(not(windows))]
pub(crate) fn io_error_is_transient(_error: &std::io::Error) -> bool {
  false
}

/// Start of the name of a folder that is filled beside its place and then
/// renamed into it, so a half-made profile or copy is never in a list.
const STAGED_FOLDER_PREFIX: &str = ".owl-stage-";

/// A folder to fill inside `parent`, removed again unless it is renamed away.
pub fn staging_folder(parent: &Path) -> std::io::Result<tempfile::TempDir> {
  std::fs::create_dir_all(parent)?;
  tempfile::Builder::new()
    .prefix(STAGED_FOLDER_PREFIX)
    .tempdir_in(parent)
}

/// Folders an interrupted copy, restore or clone left behind. They can hold
/// gigabytes, so the caller removes them off the startup path. Asked before
/// anything of this run fills one.
pub fn unfinished_folders() -> Vec<PathBuf> {
  // Copies and restores of versions up to 0.34.7 used the crate's own name.
  let is_ours = |name: &str| {
    name.starts_with(STAGED_FOLDER_PREFIX) || (name.starts_with(".tmp") && name.len() == 10)
  };
  [data_dir(), data_dir().join("local-backups")]
    .iter()
    .flat_map(|folder| std::fs::read_dir(folder).into_iter().flatten().flatten())
    .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
    .filter(|entry| is_ours(&entry.file_name().to_string_lossy()))
    .map(|entry| entry.path())
    .collect()
}

/// Bytes free to this user on the disk that holds `path`.
#[cfg(unix)]
#[allow(clippy::unnecessary_cast)]
pub fn free_disk_space(path: &Path) -> Option<u64> {
  use std::os::unix::ffi::OsStrExt;
  let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
  // SAFETY: `path` is NUL-terminated and `stat` is a valid out pointer.
  let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
  (unsafe { libc::statvfs(path.as_ptr(), &mut stat) } == 0)
    .then(|| stat.f_bavail as u64 * stat.f_frsize as u64)
}

#[cfg(windows)]
pub fn free_disk_space(path: &Path) -> Option<u64> {
  use windows::core::HSTRING;
  use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
  let mut free = 0u64;
  // SAFETY: the path outlives the call and `free` is a valid out pointer.
  unsafe {
    GetDiskFreeSpaceExW(
      &HSTRING::from(path.as_os_str()),
      Some(&mut free),
      None,
      None,
    )
  }
  .ok()
  .map(|()| free)
}

/// Remove what a write interrupted by a crash or a power cut left in the
/// folders that hold data files. Run at startup, before anything writes.
pub fn remove_unfinished_writes() -> usize {
  let mut folders = vec![
    data_dir(),
    data_subdir(),
    settings_dir(),
    proxies_dir(),
    proxies_dir().join("history"),
    vpn_dir(),
  ];
  for parent in [profiles_dir(), extensions_dir()] {
    folders.extend(
      std::fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path()),
    );
  }
  folders
    .iter()
    .flat_map(|folder| std::fs::read_dir(folder).into_iter().flatten().flatten())
    .filter(|entry| {
      entry
        .file_name()
        .to_string_lossy()
        .starts_with(STAGED_PREFIX)
    })
    .filter(|entry| {
      let path = entry.path();
      if !path.is_dir() {
        return std::fs::remove_file(path).is_ok();
      }
      // An extension payload being swapped: the old one may be in there until
      // the new one has taken its place.
      path.with_file_name("file").exists() && std::fs::remove_dir_all(path).is_ok()
    })
    .count()
}

/// The JSON a data file holds, or `None` when there is no such file.
///
/// A file that does not parse is kept beside its place under another name and
/// then reads as missing: the next save starts a new file instead of writing
/// over the only copy, and the person is told (`startup_report`). A file that
/// cannot be read at all is an error, because it may well be whole.
pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> std::io::Result<Option<T>> {
  let content = match std::fs::read(path) {
    Ok(content) => content,
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
    Err(e) => return Err(e),
  };
  match serde_json::from_slice(&content) {
    Ok(value) => Ok(Some(value)),
    Err(e) => {
      set_aside_damaged(path, &content, &e)?;
      Ok(None)
    }
  }
}

/// Move a damaged data file out of the way, keeping it. Nothing happens when
/// the file no longer holds the `damaged` bytes: something has replaced it.
pub fn set_aside_damaged(
  path: &Path,
  damaged: &[u8],
  why: &dyn std::fmt::Display,
) -> std::io::Result<()> {
  if let Some(kept) = keep_damaged(path, damaged, why)? {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    crate::startup_report::note_damaged_file(&name, &kept);
  }
  Ok(())
}

/// `set_aside_damaged` for a caller that tells the person itself. Returns the
/// name the file has now, or `None` when there was nothing to move.
pub fn keep_damaged(
  path: &Path,
  damaged: &[u8],
  why: &dyn std::fmt::Display,
) -> std::io::Result<Option<PathBuf>> {
  match std::fs::read(path) {
    Ok(current) if current == damaged => {}
    Ok(_) => return Ok(None),
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
    Err(e) => return Err(e),
  }
  let name = path
    .file_name()
    .map(|name| name.to_string_lossy().into_owned())
    .unwrap_or_default();
  let now = crate::proxy_manager::now_secs();
  let kept = (0u32..)
    .map(|n| match n {
      0 => path.with_file_name(format!("{name}.damaged-{now}")),
      n => path.with_file_name(format!("{name}.damaged-{now}-{n}")),
    })
    .find(|candidate| !candidate.exists())
    .unwrap_or_else(|| path.with_file_name(format!("{name}.damaged")));
  std::fs::rename(path, &kept)?;
  log::error!(
    "Damaged data file set aside path=\"{}\" kept=\"{}\" bytes={} err=\"{why}\"",
    path.display(),
    kept.display(),
    damaged.len()
  );
  Ok(Some(kept))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn only_a_single_plain_name_is_a_plain_path_part() {
    for plain in [
      "6d6e21a1-4829-4d2b-bc7f-1b25707b61e4",
      "ublock.zip",
      "a b.crx",
      "..x",
    ] {
      assert!(is_plain_path_part(plain), "{plain}");
    }
    for unsafe_part in [
      "",
      ".",
      "..",
      "../x",
      "a/b",
      "a\\b",
      "/etc/passwd",
      "nul\0byte",
    ] {
      assert!(!is_plain_path_part(unsafe_part), "{unsafe_part:?}");
    }
  }

  #[test]
  fn test_app_name() {
    let name = app_name();
    assert!(
      name == "Antidetect" || name == "AntidetectDev",
      "app_name should be Antidetect or AntidetectDev, got: {name}"
    );
  }

  #[cfg(unix)]
  #[test]
  fn owner_only_writer_uses_private_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("secret.json");
    write_owner_only(&path, b"secret").unwrap();
    assert_eq!(
      std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
      0o600
    );
  }

  fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
      .unwrap()
      .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
      .collect();
    names.sort();
    names
  }

  #[test]
  fn a_write_that_breaks_off_leaves_the_old_file_whole() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("groups.json");
    write_owner_only(&path, b"the old list").unwrap();

    // What a full disk does: part of the bytes arrive, then an error.
    let result = replace_file(&path, true, |file| {
      use std::io::Write;
      file.write_all(b"half of the new")?;
      Err(std::io::Error::from(std::io::ErrorKind::StorageFull))
    });

    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::StorageFull);
    assert_eq!(std::fs::read(&path).unwrap(), b"the old list");
    assert_eq!(names_in(temp.path()), ["groups.json"]);
  }

  #[test]
  fn a_reader_never_sees_a_file_being_written() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("list.json");
    let versions = [vec![b'a'; 300_000], vec![b'b'; 200_000]];
    write_owner_only_cache(&path, &versions[0]).unwrap();
    std::thread::scope(|scope| {
      let writer = scope.spawn(|| {
        for round in 0..60 {
          write_owner_only_cache(&path, &versions[round % 2]).unwrap();
        }
      });
      while !writer.is_finished() {
        let seen = std::fs::read(&path).unwrap();
        assert!(versions.contains(&seen), "read {} bytes", seen.len());
      }
    });
  }

  #[cfg(unix)]
  #[test]
  fn a_write_makes_a_file_others_could_read_private() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("groups.json");
    std::fs::write(&path, b"old").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    write_owner_only(&path, b"new").unwrap();
    assert_eq!(
      std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
      0o600
    );
  }

  #[test]
  fn a_damaged_file_is_kept_aside_and_reads_as_missing() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("groups.json");
    assert_eq!(read_json::<Vec<u8>>(&path).unwrap(), None);
    std::fs::write(&path, b"[1, 2").unwrap();

    assert_eq!(read_json::<Vec<u8>>(&path).unwrap(), None);
    let names = names_in(temp.path());
    assert_eq!(names.len(), 1, "{names:?}");
    assert!(names[0].starts_with("groups.json.damaged-"), "{names:?}");
    assert_eq!(
      std::fs::read(temp.path().join(&names[0])).unwrap(),
      b"[1, 2"
    );

    // The next save starts a new file beside it.
    write_owner_only(&path, b"[3]").unwrap();
    assert_eq!(read_json::<Vec<u8>>(&path).unwrap(), Some(vec![3]));
    assert_eq!(names_in(temp.path()).len(), 2);
  }

  #[test]
  fn a_file_replaced_since_it_was_read_is_not_set_aside() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("groups.json");
    std::fs::write(&path, b"[7]").unwrap();
    set_aside_damaged(&path, b"[1, 2", &"cut").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"[7]");
  }

  #[test]
  fn a_file_that_cannot_be_read_is_an_error_and_stays() {
    let temp = tempfile::tempdir().unwrap();
    // A folder in the file's place makes every read fail.
    let path = temp.path().join("groups.json");
    std::fs::create_dir(&path).unwrap();
    assert!(read_json::<Vec<u8>>(&path).is_err());
    assert_eq!(names_in(temp.path()), ["groups.json"]);
  }

  #[test]
  fn startup_removes_what_interrupted_writes_left() {
    let temp = tempfile::tempdir().unwrap();
    let _data = set_test_data_dir(temp.path().to_path_buf());
    let profile = profiles_dir().join("6d6e21a1-4829-4d2b-bc7f-1b25707b61e4");
    for folder in [&data_subdir(), &profile] {
      std::fs::create_dir_all(folder).unwrap();
      std::fs::write(folder.join(".owl-write-x1"), b"half").unwrap();
      std::fs::write(folder.join("kept.json"), b"{}").unwrap();
    }
    assert_eq!(remove_unfinished_writes(), 2);
    assert_eq!(names_in(&data_subdir()), ["kept.json"]);
    assert_eq!(names_in(&profile), ["kept.json"]);
  }

  #[test]
  fn folders_of_interrupted_copies_are_found_and_nothing_else() {
    let temp = tempfile::tempdir().unwrap();
    let _data = set_test_data_dir(temp.path().to_path_buf());
    let backups = temp.path().join("local-backups");
    for name in [".tmpA1b2C3", "2f3c1f8e-6d0c-4b8c-9a44-0f3a3f6f1a11"] {
      std::fs::create_dir_all(backups.join(name)).unwrap();
    }
    for name in [".owl-stage-x", ".tmpfolder-of-mine", "profiles"] {
      std::fs::create_dir_all(temp.path().join(name)).unwrap();
    }
    let mut found = unfinished_folders();
    found.sort();
    let mut expected = vec![temp.path().join(".owl-stage-x"), backups.join(".tmpA1b2C3")];
    expected.sort();
    assert_eq!(found, expected);
  }

  #[test]
  fn the_free_space_of_a_disk_is_known() {
    let temp = tempfile::tempdir().unwrap();
    assert!(free_disk_space(temp.path()).unwrap() > 0);
    assert_eq!(free_disk_space(&temp.path().join("missing")), None);
  }

  #[test]
  fn test_data_dir_returns_path() {
    let dir = data_dir();
    // Portable mode deliberately drops the app_name segment: state lives at
    // <exe dir>/data. The assertion only holds for the platform-default path.
    if is_portable() {
      assert!(dir.ends_with("data"));
    } else {
      assert!(
        dir.to_string_lossy().contains(app_name()),
        "data_dir should contain app_name"
      );
    }
  }

  #[test]
  fn test_cache_dir_returns_path() {
    let dir = cache_dir();
    if is_portable() {
      assert!(dir.ends_with("cache"));
    } else {
      assert!(
        dir.to_string_lossy().contains(app_name()),
        "cache_dir should contain app_name"
      );
    }
  }

  #[test]
  fn log_dir_follows_portable_mode_and_data_root() {
    let root = PathBuf::from("/tmp/donut-root");
    let portable = PathBuf::from("/tmp/donut-portable");

    // Neither: the platform default app log dir is used.
    assert_eq!(log_dir_for(None, None), None);

    // Portable alone keeps logs beside the executable rather than on the host.
    assert_eq!(
      log_dir_for(None, Some(&portable)),
      Some(portable.join("logs"))
    );

    // DONUTBROWSER_DATA_ROOT wins over portable, matching data_dir/cache_dir.
    assert_eq!(
      log_dir_for(Some(root.clone()), Some(&portable)),
      Some(root.join("logs"))
    );
    assert_eq!(
      log_dir_for(Some(root.clone()), None),
      Some(root.join("logs"))
    );
  }

  #[test]
  fn absolute_filename_escapes_the_plugin_base_dir() {
    // The whole window-state redirect rests on this std behaviour: joining an
    // absolute path discards the base. tauri-plugin-window-state does
    // `app_config_dir().join(filename)`, so an absolute "filename" relocates
    // the file. If this ever stops holding, the redirect silently stops too.
    let base = PathBuf::from("/Users/someone/Library/Application Support/com.donutbrowser");
    let absolute = PathBuf::from("/Volumes/Stick/Donut/data").join(WINDOW_STATE_FILENAME);
    assert_eq!(base.join(&absolute), absolute);
    assert!(!base.join(&absolute).starts_with(&base));
  }

  #[test]
  fn window_state_stays_at_the_platform_default_for_a_normal_install() {
    // A normal install must not be relocated: moving it would drop the window
    // geometry every existing user already has.
    if !state_is_relocated() {
      assert_eq!(window_state_path_override(), None);
    }
  }

  #[test]
  fn window_state_override_rejects_a_relative_data_dir() {
    // `DONUTBROWSER_DATA_ROOT=don-state` (or a relative DATA_DIR) would hand the
    // plugin a relative filename it resolves against app_config_dir, into a
    // directory nothing creates. Falling back to the default keeps geometry.
    assert_eq!(
      window_state_override_for(true, PathBuf::from("don-state/data")),
      None
    );
    assert_eq!(window_state_override_for(true, PathBuf::from("")), None);

    // temp_dir is absolute on every platform; a hard-coded "/tmp/..." is not
    // absolute on Windows, where these tests also run.
    let relocated = std::env::temp_dir().join("donut-relocated");
    assert_eq!(
      window_state_override_for(true, relocated.clone()),
      Some(relocated.join(WINDOW_STATE_FILENAME))
    );
    assert_eq!(window_state_override_for(false, relocated), None);
  }

  #[test]
  fn window_state_follows_a_relocated_data_dir() {
    let tmp = PathBuf::from("/tmp/donut-relocated");
    let _guard = set_test_data_dir(tmp.clone());
    // data_dir is overridden, so the file tracks it rather than app_config_dir.
    assert_eq!(
      data_dir().join(WINDOW_STATE_FILENAME),
      tmp.join(".window-state.json")
    );
  }

  #[test]
  fn portable_keeps_data_cache_and_logs_under_one_root() {
    // The three state directories must agree on where portable state lives, so
    // a portable install leaves nothing behind on the host.
    let portable = PathBuf::from("/tmp/donut-portable");
    assert_eq!(
      log_dir_for(None, Some(&portable)),
      Some(portable.join("logs"))
    );
    assert!(portable.join("data").starts_with(&portable));
    assert!(portable.join("cache").starts_with(&portable));
  }

  #[test]
  fn linux_sandbox_detection() {
    let snap = PathBuf::from("/snap/donutbrowser/x1");
    let snapped_exe = snap.join("usr/bin/donutbrowser");
    let deb_exe = PathBuf::from("/usr/bin/donutbrowser");

    assert_eq!(
      detect_linux_sandbox(true, None, Some(&deb_exe)),
      Some(LinuxSandbox::Flatpak)
    );
    assert_eq!(
      detect_linux_sandbox(false, Some(&snap), Some(&snapped_exe)),
      Some(LinuxSandbox::Snap)
    );
    // A .deb install started from a snapped terminal inherits its `SNAP`.
    assert_eq!(
      detect_linux_sandbox(false, Some(&snap), Some(&deb_exe)),
      None
    );
    assert_eq!(
      detect_linux_sandbox(false, Some(&PathBuf::new()), Some(&deb_exe)),
      None
    );
    assert_eq!(detect_linux_sandbox(false, None, Some(&deb_exe)), None);
    assert_eq!(detect_linux_sandbox(false, Some(&snap), None), None);
  }

  #[test]
  fn test_subdirectory_helpers() {
    assert!(profiles_dir().ends_with("profiles"));
    assert!(binaries_dir().ends_with("binaries"));
    assert!(data_subdir().ends_with("data"));
    assert!(settings_dir().ends_with("settings"));
    assert!(proxies_dir().ends_with("proxies"));
    assert!(proxy_workers_dir().ends_with("proxy_workers"));
    assert!(vpn_dir().ends_with("vpn"));
    assert!(extensions_dir().ends_with("extensions"));
    assert!(dns_blocklist_dir().ends_with("dns_blocklists"));
  }

  #[test]
  fn test_set_test_data_dir() {
    let tmp = PathBuf::from("/tmp/test-donut-data");
    let _guard = set_test_data_dir(tmp.clone());
    assert_eq!(data_dir(), tmp);
    assert_eq!(profiles_dir(), tmp.join("profiles"));
    assert_eq!(binaries_dir(), tmp.join("binaries"));
  }

  #[test]
  fn test_set_test_cache_dir() {
    let tmp = PathBuf::from("/tmp/test-donut-cache");
    let _guard = set_test_cache_dir(tmp.clone());
    assert_eq!(cache_dir(), tmp);
  }

  #[test]
  fn test_guard_cleanup() {
    let original_data = data_dir();
    let original_cache = cache_dir();

    {
      let _guard = set_test_data_dir(PathBuf::from("/tmp/test-cleanup-data"));
      assert_eq!(data_dir(), PathBuf::from("/tmp/test-cleanup-data"));
    }
    assert_eq!(data_dir(), original_data);

    {
      let _guard = set_test_cache_dir(PathBuf::from("/tmp/test-cleanup-cache"));
      assert_eq!(cache_dir(), PathBuf::from("/tmp/test-cleanup-cache"));
    }
    assert_eq!(cache_dir(), original_cache);
  }
}
