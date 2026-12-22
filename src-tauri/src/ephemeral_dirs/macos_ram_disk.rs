//! The macOS RAM disk that holds decrypted and in-memory profiles.
//!
//! A disk image's volume ignores file ownership, so everyone on the Mac can
//! read one that is mounted in `/Volumes`, whatever its folders' permissions
//! say. This one is mounted inside a folder only its owner can enter.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Where versions before this one mounted the disk. It is still read, because
/// a profile's unsaved changes may be on one mounted by an Owl that was just
/// updated, but nothing new is written there.
const EARLIER_MOUNT: &str = "/Volumes/DonutEphemeral";

const VOLUME_NAME: &str = "OwlMemory";

/// The private folder and, in it, the mount point.
fn home() -> PathBuf {
  crate::app_dirs::cache_dir().join("memory")
}

fn mount_point_in(home: &Path) -> PathBuf {
  home.join("volume")
}

pub fn mount_point() -> PathBuf {
  mount_point_in(&home())
}

/// Whether a volume is mounted at `path`. The folder also exists without one,
/// and what is written then lands on the real disk.
pub fn is_mounted(path: &Path) -> bool {
  let device = |path: &Path| std::fs::symlink_metadata(path).map(|m| m.dev()).ok();
  match (device(path), path.parent().and_then(device)) {
    (Some(volume), Some(parent)) => volume != parent,
    _ => false,
  }
}

/// The disk an earlier version mounted, if this user is the one who did.
pub fn earlier_mount() -> Option<PathBuf> {
  let mount = PathBuf::from(EARLIER_MOUNT);
  (is_mounted(&mount) && attached_by_this_user(&mount)).then_some(mount)
}

/// The disks that are mounted: this version's first.
pub fn mounted() -> Vec<PathBuf> {
  let current = Some(mount_point()).filter(|mount| is_mounted(mount));
  current.into_iter().chain(earlier_mount()).collect()
}

fn stat_volume(path: &Path) -> Option<libc::statfs> {
  use std::os::unix::ffi::OsStrExt;
  let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
  // SAFETY: `path` is NUL-terminated and `stat` is a valid out pointer.
  let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
  (unsafe { libc::statfs(path.as_ptr(), &mut stat) } == 0).then_some(stat)
}

/// The volume itself reports every file as the reader's own, so its device is
/// asked: macOS gives that to whoever attached the image.
fn attached_by_this_user(mount: &Path) -> bool {
  let Some(stat) = stat_volume(mount) else {
    return false;
  };
  // SAFETY: the kernel NUL-terminates `f_mntfromname`; getuid cannot fail.
  let (device, user) = unsafe {
    (
      std::ffi::CStr::from_ptr(stat.f_mntfromname.as_ptr()),
      libc::getuid(),
    )
  };
  device
    .to_str()
    .ok()
    .and_then(|device| std::fs::metadata(device).ok())
    .is_some_and(|device| device.uid() == user)
}

pub fn volume_size(mount: &Path) -> Option<u64> {
  stat_volume(mount).map(|stat| stat.f_blocks * u64::from(stat.f_bsize))
}

fn run(program: &str, args: &[&str]) -> Result<String, String> {
  let output = Command::new(program)
    .args(args)
    .stdin(Stdio::null())
    .output()
    .map_err(|e| format!("{program} {}: {e}", args[0]))?;
  if !output.status.success() {
    return Err(format!(
      "{program} {}: {}",
      args.first().copied().unwrap_or_default(),
      String::from_utf8_lossy(&output.stderr).trim()
    ));
  }
  Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// The mounted disk, made with `size` bytes when there is none.
pub fn get_or_create(size: u64) -> Result<PathBuf, String> {
  create_in(&home(), size)
}

fn create_in(home: &Path, size: u64) -> Result<PathBuf, String> {
  super::create_private_dir(home)?;
  let mount = mount_point_in(home);
  if is_mounted(&mount) {
    return Ok(mount);
  }
  super::create_private_dir(&mount)?;
  let device = run(
    "/usr/bin/hdiutil",
    &["attach", "-nomount", &format!("ram://{}", size / 512)],
  )?;
  if let Err(e) = format_and_mount(&device, &mount) {
    let _ = run("/usr/bin/hdiutil", &["detach", "-force", &device]);
    return Err(e);
  }
  log::info!(
    "RAM disk mounted path={} device={device} size_mb={}",
    mount.display(),
    size >> 20
  );
  Ok(mount)
}

fn format_and_mount(device: &str, mount: &Path) -> Result<(), String> {
  let raw = device.replacen("/dev/disk", "/dev/rdisk", 1);
  run("/sbin/newfs_hfs", &["-v", VOLUME_NAME, &raw])?;
  run(
    "/usr/sbin/diskutil",
    &[
      "mount",
      "nobrowse",
      "-mountPoint",
      &mount.to_string_lossy(),
      device,
    ],
  )?;
  if is_mounted(mount) {
    Ok(())
  } else {
    Err("the RAM disk was not mounted where it was asked for".to_string())
  }
}

/// Detach the disk at `mount` and wait until it is gone.
pub fn detach(mount: &Path, reason: &str) -> bool {
  let path = mount.display();
  match run(
    "/usr/bin/hdiutil",
    &["detach", "-force", &mount.to_string_lossy()],
  ) {
    Ok(_) => {
      log::info!("RAM disk detached path={path} reason={reason}");
      true
    }
    Err(e) => {
      log::warn!("RAM disk detach failed path={path} reason={reason} err=\"{e}\"");
      false
    }
  }
}

/// Start detaching the disk at `mount` and leave it to finish by itself.
pub fn start_detach(mount: &Path) {
  let path = mount.display();
  match Command::new("/usr/bin/hdiutil")
    .args(["detach", "-force"])
    .arg(mount)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
  {
    Ok(child) => log::info!(
      "RAM disk detach started path={path} pid={} reason=unused_at_exit",
      child.id()
    ),
    Err(e) => log::warn!("RAM disk detach failed path={path} err=\"{e}\""),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::os::unix::fs::PermissionsExt;

  #[test]
  fn a_plain_folder_is_not_a_mounted_disk() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!is_mounted(dir.path()));
    assert!(!is_mounted(&dir.path().join("missing")));
    assert!(is_mounted(Path::new("/dev")));
  }

  #[test]
  fn a_volume_someone_else_mounted_is_not_ours() {
    assert!(!attached_by_this_user(Path::new("/")));
  }

  /// Attaches a real 16 MB disk, in a folder of its own:
  /// `cargo test --lib ram_disk -- --ignored`.
  #[test]
  #[ignore = "attaches a RAM disk"]
  fn the_disk_is_behind_a_folder_only_its_owner_enters() {
    let parent = tempfile::tempdir().unwrap();
    let home = parent.path().join("memory");
    let mount = create_in(&home, 16 << 20).unwrap();
    let checks = std::panic::catch_unwind(|| {
      assert!(is_mounted(&mount));
      assert!(attached_by_this_user(&mount));
      let mode = std::fs::metadata(&home).unwrap().permissions().mode();
      assert_eq!(mode & 0o777, 0o700);
      std::fs::write(mount.join("Cookies"), b"x").unwrap();
      assert_eq!(create_in(&home, 16 << 20).unwrap(), mount, "used again");
      assert!(mount.join("Cookies").exists());
      let size = volume_size(&mount).unwrap();
      assert!((12 << 20..=16 << 20).contains(&size), "{size}");
    });
    assert!(detach(&mount, "test"));
    assert!(!is_mounted(&mount));
    checks.unwrap();
  }
}
