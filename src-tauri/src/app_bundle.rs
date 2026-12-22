//! Puts an update in place of the running macOS app (fork).
//!
//! The new bundle is first laid beside the current one, on the same volume,
//! and checked there: its signature must be whole and, when the current app is
//! signed by a developer team, made by the same team for the same app. Only
//! then do the two change places, and a failure in between puts the current
//! app back.

use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const CODESIGN: &str = "/usr/bin/codesign";

/// Who signed an app, as far as an update has to match it. Both are `None` for
/// a build without a developer team, such as a local one: there is nobody to
/// compare an update with then.
#[derive(Debug, Default, PartialEq, Eq)]
struct Signer {
  team: Option<String>,
  identifier: Option<String>,
}

impl Signer {
  /// The code requirement an update has to meet.
  fn requirement(&self) -> Option<String> {
    let team = self.team.as_deref()?;
    let identifier = self.identifier.as_deref()?;
    Some(format!(
      "=anchor apple generic and certificate leaf[subject.OU] = \"{team}\" and identifier \"{identifier}\""
    ))
  }
}

/// Reads what `codesign -dv` prints about an app.
fn parse_signer(details: &str) -> Signer {
  let value = |key: &str| {
    details
      .lines()
      .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
      .map(str::trim)
      .filter(|value| {
        !value.is_empty()
          && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
      })
      .map(str::to_string)
  };
  Signer {
    // An ad-hoc signature prints `TeamIdentifier=not set`.
    team: value("TeamIdentifier"),
    identifier: value("Identifier"),
  }
}

fn codesign(args: &[&str], app: &Path) -> io::Result<Output> {
  Command::new(CODESIGN)
    .args(args)
    .arg(app)
    .stdin(Stdio::null())
    .output()
}

fn signer_of(app: &Path) -> Result<Signer, String> {
  let output = codesign(&["-dv"], app).map_err(|e| format!("codesign did not run: {e}"))?;
  let details = String::from_utf8_lossy(&output.stderr);
  if output.status.success() {
    let signer = parse_signer(&details);
    if signer.team.is_some() && signer.identifier.is_none() {
      return Err("the current app's signature names no app".to_string());
    }
    return Ok(signer);
  }
  if details.contains("not signed at all") {
    return Ok(Signer::default());
  }
  Err(format!(
    "the current app's signature is unreadable: {}",
    details.trim()
  ))
}

/// Checks that `app` is whole and comes from `signer`.
fn verify(app: &Path, signer: &Signer) -> Result<(), String> {
  let requirement = signer.requirement();
  let mut args = vec!["--verify", "--deep", "--strict"];
  if let Some(requirement) = requirement.as_deref() {
    args.extend(["-R", requirement]);
  }
  let output = codesign(&args, app).map_err(|e| format!("codesign did not run: {e}"))?;
  if output.status.success() {
    return Ok(());
  }
  Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
}

fn remove_if_present(path: &Path) -> io::Result<()> {
  match fs::remove_dir_all(path) {
    Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
    _ => Ok(()),
  }
}

/// Moves the new app next to the current one. The download is in the system's
/// temporary folder, which may be on another volume: then it is copied, since
/// a rename cannot cross volumes.
fn lay_beside(new_app: &Path, staged: &Path) -> Result<(), String> {
  remove_if_present(staged).map_err(|e| format!("an earlier update cannot be removed: {e}"))?;
  if fs::rename(new_app, staged).is_ok() {
    return Ok(());
  }
  let output = Command::new("/bin/cp")
    .arg("-RX")
    .arg(new_app)
    .arg(staged)
    .stdin(Stdio::null())
    .output()
    .map_err(|e| format!("the new app cannot be copied: {e}"))?;
  if output.status.success() {
    return Ok(());
  }
  let _ = remove_if_present(staged);
  Err(format!(
    "the new app cannot be copied: {}",
    String::from_utf8_lossy(&output.stderr).trim()
  ))
}

/// Exchanges the current app for the staged one. When the new one cannot take
/// its place, the current one comes back.
fn swap(staged: &Path, current: &Path, backup: &Path) -> Result<(), String> {
  remove_if_present(backup).map_err(|e| format!("an earlier backup cannot be removed: {e}"))?;
  fs::rename(current, backup).map_err(|e| format!("the current app cannot be moved: {e}"))?;
  let Err(e) = fs::rename(staged, current) else {
    return Ok(());
  };
  match fs::rename(backup, current) {
    Ok(()) => Err(format!("the new app cannot take its place: {e}")),
    Err(restore) => Err(format!(
      "the new app cannot take its place: {e}; the current one is at {} and could not be put back: {restore}",
      backup.display()
    )),
  }
}

/// Replaces `current` with `new_app`. On any error `current` is what it was.
pub fn install(new_app: &Path, current: &Path) -> Result<(), String> {
  let signer = signer_of(current)?;
  let name = current
    .file_name()
    .and_then(|name| name.to_str())
    .ok_or("the current app has no name")?;
  // Hidden while it is only an update; the backup is not, so that a person can
  // find it.
  let staged = current.with_file_name(format!(".update-{name}"));
  let backup = current.with_extension("app.backup");
  lay_beside(new_app, &staged)?;
  if let Err(e) = verify(&staged, &signer) {
    let _ = remove_if_present(&staged);
    log::warn!(
      "App update refused, its signature does not match team={} err=\"{e}\"",
      signer.team.as_deref().unwrap_or("none")
    );
    return Err(crate::backend_error("UPDATE_SIGNATURE_INVALID"));
  }
  if let Err(e) = swap(&staged, current, &backup) {
    let _ = remove_if_present(&staged);
    return Err(e);
  }
  if let Err(e) = remove_if_present(&backup) {
    log::warn!(
      "Previous app version stays on disk path=\"{}\" err=\"{e}\"",
      backup.display()
    );
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  const APP_ID: &str = "com.example.owl-test";

  fn unsigned_app(path: &Path, id: &str, marker: &str) {
    let contents = path.join("Contents");
    fs::create_dir_all(contents.join("MacOS")).unwrap();
    fs::create_dir_all(contents.join("Resources")).unwrap();
    fs::write(
      contents.join("Info.plist"),
      format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{id}</string>
<key>CFBundleExecutable</key><string>owl</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>"#
      ),
    )
    .unwrap();
    fs::write(contents.join("Resources/marker"), marker).unwrap();
    fs::copy("/usr/bin/true", contents.join("MacOS/owl")).unwrap();
  }

  /// An app with an ad-hoc signature, like a local build.
  fn app(path: &Path, id: &str, marker: &str) {
    unsigned_app(path, id, marker);
    let signed = codesign(&["--force", "--sign", "-"], path).unwrap();
    assert!(
      signed.status.success(),
      "{}",
      String::from_utf8_lossy(&signed.stderr)
    );
  }

  fn marker(app: &Path) -> String {
    fs::read_to_string(app.join("Contents/Resources/marker")).unwrap()
  }

  /// Everything in the folder, so a test sees what an install leaves behind.
  fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
      .unwrap()
      .map(|entry| entry.unwrap().file_name().into_string().unwrap())
      .collect();
    names.sort();
    names
  }

  #[test]
  fn an_update_has_to_come_from_the_team_that_signed_this_app() {
    let signer = parse_signer(
      "Executable=/Applications/Owl.app/Contents/MacOS/owl\nIdentifier=com.example.owl\nFormat=app bundle with Mach-O thin (arm64)\nTeamIdentifier=ABCDE12345\nSealed Resources version=2 rules=13 files=9\n",
    );
    assert_eq!(
      signer.requirement().as_deref(),
      Some("=anchor apple generic and certificate leaf[subject.OU] = \"ABCDE12345\" and identifier \"com.example.owl\"")
    );
  }

  #[test]
  fn an_app_without_a_team_has_nobody_to_compare_with() {
    let local = parse_signer("Identifier=com.example.owl\nTeamIdentifier=not set\n");
    assert_eq!(local.team, None);
    assert_eq!(local.requirement(), None);
    assert_eq!(parse_signer(""), Signer::default());
  }

  #[test]
  fn an_update_replaces_the_app_and_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let download = tempfile::tempdir().unwrap();
    let current = dir.path().join("Owl.app");
    let new = download.path().join("Owl.app");
    app(&current, APP_ID, "old");
    app(&new, APP_ID, "new");
    // What an interrupted attempt left.
    app(&dir.path().join(".update-Owl.app"), APP_ID, "half");
    app(&dir.path().join("Owl.app.backup"), APP_ID, "older");

    install(&new, &current).unwrap();

    assert_eq!(marker(&current), "new");
    assert_eq!(names(dir.path()), ["Owl.app"]);
  }

  /// Needs a folder on another volume than the temporary one:
  /// `OWL_OTHER_VOLUME=/Volumes/x cargo test --lib app_bundle -- --ignored`
  #[test]
  #[ignore = "needs a second volume: set OWL_OTHER_VOLUME"]
  fn an_update_downloaded_to_another_volume_is_installed() {
    use std::os::unix::fs::MetadataExt;
    let other = std::env::var_os("OWL_OTHER_VOLUME").expect("set OWL_OTHER_VOLUME");
    let download = tempfile::tempdir_in(other).unwrap();
    let dir = tempfile::tempdir().unwrap();
    assert_ne!(
      fs::metadata(download.path()).unwrap().dev(),
      fs::metadata(dir.path()).unwrap().dev(),
      "both folders are on one volume"
    );
    let current = dir.path().join("Owl.app");
    let new = download.path().join("Owl.app");
    app(&current, APP_ID, "old");
    app(&new, APP_ID, "new");

    install(&new, &current).unwrap();

    assert_eq!(marker(&current), "new");
    assert_eq!(names(dir.path()), ["Owl.app"]);
  }

  #[test]
  fn a_damaged_update_is_refused_and_the_app_stays() {
    let dir = tempfile::tempdir().unwrap();
    let current = dir.path().join("Owl.app");
    let new = dir.path().join("new/Owl.app");
    app(&current, APP_ID, "old");
    app(&new, APP_ID, "new");
    fs::write(new.join("Contents/Resources/marker"), "changed").unwrap();

    let refused = install(&new, &current).unwrap_err();

    assert!(refused.contains("UPDATE_SIGNATURE_INVALID"), "{refused}");
    assert_eq!(marker(&current), "old");
    assert_eq!(names(dir.path()), ["Owl.app", "new"]);
  }

  #[test]
  fn an_unsigned_update_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let current = dir.path().join("Owl.app");
    let new = dir.path().join("new/Owl.app");
    app(&current, APP_ID, "old");
    unsigned_app(&new, APP_ID, "new");
    let _ = codesign(&["--remove-signature"], &new);

    assert!(install(&new, &current).is_err());
    assert_eq!(marker(&current), "old");
  }

  #[test]
  fn an_app_of_nobody_is_not_an_update_for_an_app_of_a_team() {
    let dir = tempfile::tempdir().unwrap();
    let new = dir.path().join("Owl.app");
    app(&new, APP_ID, "new");
    let signer = Signer {
      team: Some("ABCDE12345".to_string()),
      identifier: Some(APP_ID.to_string()),
    };
    assert!(verify(&new, &signer).is_err());
    assert_eq!(verify(&new, &Signer::default()), Ok(()));
  }

  #[test]
  fn the_current_app_comes_back_when_the_new_one_cannot_take_its_place() {
    let dir = tempfile::tempdir().unwrap();
    let current = dir.path().join("Owl.app");
    app(&current, APP_ID, "old");

    let failed = swap(
      &dir.path().join("missing.app"),
      &current,
      &dir.path().join("Owl.app.backup"),
    );

    assert!(failed.is_err());
    assert_eq!(marker(&current), "old");
    assert_eq!(names(dir.path()), ["Owl.app"]);
  }

  #[test]
  fn a_new_app_that_is_gone_leaves_the_current_one_alone() {
    let dir = tempfile::tempdir().unwrap();
    let current = dir.path().join("Owl.app");
    app(&current, APP_ID, "old");
    assert!(install(&dir.path().join("nowhere/Owl.app"), &current).is_err());
    assert_eq!(marker(&current), "old");
    assert_eq!(names(dir.path()), ["Owl.app"]);
  }
}
