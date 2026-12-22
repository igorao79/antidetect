//! The SSH host keys of the machines Owl installs its server on (fork).
//!
//! The first connection to a machine stops before the login and hands its
//! key's fingerprint to the person; the login follows once they confirm it.
//! The confirmed fingerprint is kept, so later installs go on without asking,
//! and a machine that suddenly answers with another key is refused until the
//! person confirms the new one.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// What to do with the key a machine showed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
  Trusted,
  /// Never seen: ask the person.
  Unknown,
  /// Another key than the one confirmed before.
  Changed,
}

fn file() -> PathBuf {
  crate::app_dirs::data_dir().join("workspace-host-keys.json")
}

fn endpoint(host: &str, port: u16) -> String {
  format!("[{}]:{port}", host.to_ascii_lowercase())
}

/// The confirmed fingerprints by address. A file that cannot be read counts as
/// empty, so the person is asked again.
fn load() -> BTreeMap<String, String> {
  let path = file();
  match std::fs::read(&path) {
    Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
      log::warn!("SSH host keys unreadable err=\"{e}\"");
      BTreeMap::new()
    }),
    Err(_) => BTreeMap::new(),
  }
}

fn judge(known: Option<&str>, confirmed: Option<&str>, shown: &str) -> Verdict {
  if known == Some(shown) || confirmed == Some(shown) {
    Verdict::Trusted
  } else if known.is_some() {
    Verdict::Changed
  } else {
    Verdict::Unknown
  }
}

/// Judge the key `host` showed. `confirmed` is the fingerprint the person just
/// agreed to; it is remembered when the machine still shows it.
pub fn check(host: &str, port: u16, confirmed: Option<&str>, shown: &str) -> Verdict {
  let endpoint = endpoint(host, port);
  let known = load();
  let verdict = judge(
    known.get(&endpoint).map(String::as_str),
    confirmed.map(str::trim),
    shown,
  );
  if verdict == Verdict::Trusted && known.get(&endpoint).map(String::as_str) != Some(shown) {
    remember(known, endpoint, shown);
  }
  verdict
}

/// A failed write only means the person is asked again next time.
fn remember(known: BTreeMap<String, String>, endpoint: String, fingerprint: &str) {
  let updated: BTreeMap<String, String> = known
    .into_iter()
    .chain([(endpoint, fingerprint.to_string())])
    .collect();
  let saved = serde_json::to_vec_pretty(&updated)
    .map_err(std::io::Error::other)
    .and_then(|bytes| crate::profile::encryption::atomic_write(&file(), &bytes));
  if let Err(e) = saved {
    log::warn!("SSH host key not saved err=\"{e}\"");
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const FIRST: &str = "SHA256:first";
  const SECOND: &str = "SHA256:second";

  #[test]
  fn a_key_is_asked_about_once_and_a_new_one_needs_a_new_yes() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());

    assert_eq!(check("vps", 22, None, FIRST), Verdict::Unknown);
    assert_eq!(check("vps", 22, None, FIRST), Verdict::Unknown);
    assert_eq!(check("vps", 22, Some(FIRST), FIRST), Verdict::Trusted);
    assert_eq!(check("VPS", 22, None, FIRST), Verdict::Trusted);
    assert_eq!(check("vps", 2222, None, FIRST), Verdict::Unknown);

    assert_eq!(check("vps", 22, None, SECOND), Verdict::Changed);
    assert_eq!(check("vps", 22, Some(FIRST), SECOND), Verdict::Changed);
    assert_eq!(check("vps", 22, Some(SECOND), SECOND), Verdict::Trusted);
    assert_eq!(check("vps", 22, None, FIRST), Verdict::Changed);
  }

  #[test]
  fn a_damaged_file_asks_again() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    std::fs::write(file(), b"{").unwrap();
    assert_eq!(check("vps", 22, None, FIRST), Verdict::Unknown);
    assert_eq!(check("vps", 22, Some(FIRST), FIRST), Verdict::Trusted);
    assert_eq!(check("vps", 22, None, FIRST), Verdict::Trusted);
  }
}
