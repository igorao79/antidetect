//! Session cookies of a Camoufox profile (fork).
//!
//! Firefox writes only cookies with an expiry to `cookies.sqlite`. Session
//! cookies, the ones many sites keep a login in, live in the session file:
//! `sessionstore.jsonlz4` after a clean quit and
//! `sessionstore-backups/recovery.jsonlz4` while the browser runs (and at
//! every launch, where `resume_as_recovery` moves the first to the second).
//! Reading only the database left them out of every export and copy, so a
//! transferred login was gone in the other profile. Replacing a site's cookies
//! in the database alone left the old session's beside the new ones, since a
//! resumed session puts its cookies back.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Deserialize;
use serde_json::value::{to_raw_value, RawValue};

use crate::cookie_manager::UnifiedCookie;

/// `mozLz40\0`, then the decompressed size as a little-endian u32, then one
/// LZ4 block.
const MOZLZ4_MAGIC: &[u8; 8] = b"mozLz40\0";
/// A session file holds tabs, form data and storage; real ones stay well
/// below this, and a corrupt size field must not allocate gigabytes.
const MAX_SESSION_BYTES: usize = 256 * 1024 * 1024;

/// A session file's fields, each as the text Firefox wrote. Only the cookies
/// are ever parsed: the tabs may hold text that is no valid Unicode, such as a
/// title cut inside an emoji, and go back exactly as they were.
type Session = BTreeMap<String, Box<RawValue>>;

/// The session cookies of the profile whose Firefox profile directory is
/// `profile_dir`, from the newer of its two session files. No file, an
/// unreadable one or one without cookies is no session cookies.
pub fn read(profile_dir: &Path) -> Vec<UnifiedCookie> {
  read_where(profile_dir, |_| true)
}

/// Those that belong to no container and to no site's partition, which a
/// `UnifiedCookie` cannot say: written back, such a one would be sent where it
/// never was.
pub fn read_unpartitioned(profile_dir: &Path) -> Vec<UnifiedCookie> {
  read_where(profile_dir, |entry| {
    let attributes = entry.get("originAttributes").and_then(|v| v.as_object());
    attributes.is_none_or(|attributes| {
      attributes
        .values()
        .all(|value| value.as_str() == Some("") || value.as_i64() == Some(0))
    })
  })
}

fn read_where(profile_dir: &Path, wanted: fn(&serde_json::Value) -> bool) -> Vec<UnifiedCookie> {
  let Some(path) = newest_session_file(profile_dir) else {
    return Vec::new();
  };
  match std::fs::read(&path)
    .map_err(|e| e.to_string())
    .and_then(|bytes| decompress_mozlz4(&bytes))
    .and_then(|json| cookies_from_session_json(&json, wanted))
  {
    Ok(cookies) => cookies,
    Err(e) => {
      log::warn!("Session cookies unreadable err=\"{e}\"");
      Vec::new()
    }
  }
}

/// Take the cookies of `hosts` out of the saved session, those of containers
/// and partitions too, as a replace does in the database. The browser has to be
/// stopped. Returns how many the session had.
///
/// Both files are gone through, for either may be the one the next launch
/// takes, and which of them is the newer stays as it was.
pub fn remove_hosts(profile_dir: &Path, hosts: &[String]) -> std::io::Result<usize> {
  let files = session_files(profile_dir);
  let mut removed = 0;
  for (at, (modified, path)) in files.iter().enumerate() {
    let without = match without_hosts(&std::fs::read(path)?, hosts) {
      Ok(without) => without,
      Err(e) => {
        log::warn!("Session cookies not replaced, the session is unreadable err=\"{e}\"");
        continue;
      }
    };
    let Some((session, count)) = without else {
      continue;
    };
    super::write_atomically(path, session)?;
    if at + 1 == files.len() {
      removed = count;
    } else {
      std::fs::File::options()
        .write(true)
        .open(path)?
        .set_modified(*modified)?;
    }
  }
  Ok(removed)
}

/// A session file without the cookies of `hosts` and how many those were, or
/// `None` when it has none.
fn without_hosts(bytes: &[u8], hosts: &[String]) -> Result<Option<(Vec<u8>, usize)>, String> {
  let session = parse_session(&decompress_mozlz4(bytes)?)?;
  let entries = cookie_entries(&session)?;
  let kept: Vec<&RawValue> = entries
    .iter()
    .map(|entry| &**entry)
    .filter(|entry| host_of(entry).is_none_or(|host| !hosts.contains(&host)))
    .collect();
  let removed = entries.len() - kept.len();
  if removed == 0 {
    return Ok(None);
  }
  let cookies = to_raw_value(&kept).map_err(|e| e.to_string())?;
  let changed: Session = session
    .into_iter()
    .filter(|(field, _)| field != "cookies")
    .chain([("cookies".to_string(), cookies)])
    .collect();
  let json = serde_json::to_vec(&changed).map_err(|e| e.to_string())?;
  Ok(Some((compress_mozlz4(&json), removed)))
}

fn host_of(entry: &RawValue) -> Option<String> {
  #[derive(Deserialize)]
  struct Entry {
    host: String,
  }
  serde_json::from_str::<Entry>(entry.get())
    .ok()
    .map(|entry| entry.host)
}

fn parse_session(json: &[u8]) -> Result<Session, String> {
  serde_json::from_slice(json).map_err(|e| e.to_string())
}

fn cookie_entries(session: &Session) -> Result<Vec<Box<RawValue>>, String> {
  session.get("cookies").map_or(Ok(Vec::new()), |cookies| {
    serde_json::from_str(cookies.get()).map_err(|e| e.to_string())
  })
}

/// How many cookies `remove_hosts` would take out of the session in use.
pub fn count_hosts(profile_dir: &Path, hosts: &[String]) -> usize {
  read(profile_dir)
    .iter()
    .filter(|cookie| hosts.contains(&cookie.domain))
    .count()
}

fn newest_session_file(profile_dir: &Path) -> Option<PathBuf> {
  session_files(profile_dir).pop().map(|(_, path)| path)
}

/// The session files there are, the newest last.
fn session_files(profile_dir: &Path) -> Vec<(SystemTime, PathBuf)> {
  let mut files: Vec<(SystemTime, PathBuf)> = [
    profile_dir.join("sessionstore.jsonlz4"),
    profile_dir
      .join("sessionstore-backups")
      .join("recovery.jsonlz4"),
  ]
  .into_iter()
  .filter_map(|path| {
    let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
    Some((modified, path))
  })
  .collect();
  files.sort_by_key(|(modified, _)| *modified);
  files
}

fn compress_mozlz4(contents: &[u8]) -> Vec<u8> {
  let size = contents.len() as u32;
  [
    &MOZLZ4_MAGIC[..],
    &size.to_le_bytes()[..],
    &lz4_flex::block::compress(contents)[..],
  ]
  .concat()
}

fn decompress_mozlz4(bytes: &[u8]) -> Result<Vec<u8>, String> {
  let header = MOZLZ4_MAGIC.len() + 4;
  if bytes.len() < header || &bytes[..MOZLZ4_MAGIC.len()] != MOZLZ4_MAGIC {
    return Err("not a mozlz4 file".to_string());
  }
  let size_bytes: [u8; 4] = bytes[MOZLZ4_MAGIC.len()..header]
    .try_into()
    .map_err(|_| "truncated mozlz4 header".to_string())?;
  let size = u32::from_le_bytes(size_bytes) as usize;
  if size > MAX_SESSION_BYTES {
    return Err(format!("session file too large size={size}"));
  }
  lz4_flex::block::decompress(&bytes[header..], size).map_err(|e| e.to_string())
}

fn cookies_from_session_json(
  json: &[u8],
  wanted: fn(&serde_json::Value) -> bool,
) -> Result<Vec<UnifiedCookie>, String> {
  let entries = cookie_entries(&parse_session(json)?)?;
  Ok(
    entries
      .iter()
      .filter_map(|entry| serde_json::from_str::<serde_json::Value>(entry.get()).ok())
      .filter(wanted)
      .filter_map(|entry| session_cookie(&entry))
      .collect(),
  )
}

/// One entry of the session file's `cookies`, which Firefox writes with only
/// the fields that differ from their defaults (`SessionCookies.sys.mjs`).
fn session_cookie(entry: &serde_json::Value) -> Option<UnifiedCookie> {
  let host = entry.get("host")?.as_str()?.to_string();
  let text = |key: &str| entry.get(key).and_then(|v| v.as_str()).unwrap_or_default();
  let flag = |key: &str| entry.get(key).and_then(|v| v.as_bool()).unwrap_or(false);
  if host.is_empty() {
    return None;
  }
  let path = match text("path") {
    "" => "/".to_string(),
    path => path.to_string(),
  };
  Some(UnifiedCookie {
    name: text("name").to_string(),
    value: text("value").to_string(),
    domain: host,
    path,
    // 0 is a session cookie; the writers give it a lifetime of its own.
    expires: 0,
    is_secure: flag("secure"),
    is_http_only: flag("httponly"),
    same_site: entry
      .get("sameSite")
      .and_then(|v| v.as_i64())
      .map_or(0, crate::cookie_manager::same_site_from_firefox),
    creation_time: 0,
    last_accessed: 0,
  })
}

/// The database's cookies and the session file's, without repeating one the
/// database already holds (same host, name and path).
pub fn merge(mut stored: Vec<UnifiedCookie>, session: Vec<UnifiedCookie>) -> Vec<UnifiedCookie> {
  for cookie in session {
    let known = stored
      .iter()
      .any(|c| c.domain == cookie.domain && c.name == cookie.name && c.path == cookie.path);
    if !known {
      stored.push(cookie);
    }
  }
  stored
}

#[cfg(test)]
pub mod tests {
  use super::*;

  pub fn mozlz4(json: &str) -> Vec<u8> {
    compress_mozlz4(json.as_bytes())
  }

  const SESSION: &str = r#"{"windows":[],"cookies":[
    {"host":"httpbin.org","value":"moved-by-owl-42","name":"owl_session","path":"/","originAttributes":{}},
    {"host":".github.com","value":"abc","name":"_gh_sess","secure":true,"httponly":true,"sameSite":1}
  ]}"#;

  #[test]
  fn session_cookies_come_out_of_a_mozlz4_session_file() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("sessionstore.jsonlz4"), mozlz4(SESSION)).unwrap();

    let cookies = read(tmp.path());
    assert_eq!(cookies.len(), 2);
    assert_eq!(cookies[0].name, "owl_session");
    assert_eq!(cookies[0].value, "moved-by-owl-42");
    assert_eq!(cookies[0].expires, 0, "a session cookie");
    let gh = &cookies[1];
    assert!(gh.is_secure && gh.is_http_only);
    assert_eq!((gh.same_site, gh.path.as_str()), (1, "/"));
  }

  #[test]
  fn the_running_browsers_recovery_file_is_read_when_it_is_newer() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
      tmp.path().join("sessionstore.jsonlz4"),
      mozlz4(r#"{"cookies":[{"host":"old.example","name":"a","value":"1"}]}"#),
    )
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::create_dir_all(tmp.path().join("sessionstore-backups")).unwrap();
    std::fs::write(
      tmp.path().join("sessionstore-backups/recovery.jsonlz4"),
      mozlz4(r#"{"cookies":[{"host":"new.example","name":"b","value":"2"}]}"#),
    )
    .unwrap();
    let cookies = read(tmp.path());
    assert_eq!(cookies.len(), 1);
    assert_eq!(cookies[0].domain, "new.example");
  }

  #[test]
  fn no_session_file_or_a_broken_one_is_no_cookies() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(read(tmp.path()).is_empty());
    std::fs::write(tmp.path().join("sessionstore.jsonlz4"), b"garbage").unwrap();
    assert!(read(tmp.path()).is_empty());
    let mut huge = MOZLZ4_MAGIC.to_vec();
    huge.extend_from_slice(&u32::MAX.to_le_bytes());
    assert!(decompress_mozlz4(&huge).unwrap_err().contains("too large"));
  }

  /// Tabs as Firefox may write them: a number no float keeps and a title cut
  /// inside an emoji.
  const TABS: &str = r#"[{"tabs":[{"title":"half \ud83d","id":12345678901234567890123}]}]"#;

  fn session_of(cookies: &str) -> Vec<u8> {
    mozlz4(&format!(r#"{{"windows":{TABS},"cookies":[{cookies}]}}"#))
  }

  fn hosts(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_string()).collect()
  }

  fn left_in(path: &Path) -> Vec<String> {
    let json = decompress_mozlz4(&std::fs::read(path).unwrap()).unwrap();
    let session = parse_session(&json).unwrap();
    assert_eq!(session["windows"].get(), TABS, "the tabs stay as they were");
    let entries = cookie_entries(&session).unwrap();
    entries.iter().filter_map(|entry| host_of(entry)).collect()
  }

  #[test]
  fn a_replaced_site_leaves_the_session_and_the_rest_of_it_stays() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sessionstore.jsonlz4");
    std::fs::write(
      &path,
      session_of(
        r#"{"host":".shop.test","name":"sid","value":"old"},
           {"host":"shop.test","name":"boxed","value":"old","originAttributes":{"userContextId":2}},
           {"host":"pay.shop.test","name":"sid","value":"kept"},
           {"host":"bank.test","name":"sid","value":"kept \ud83d"}"#,
      ),
    )
    .unwrap();
    assert_eq!(read(tmp.path()).len(), 3, "one value is no valid text");

    let shop = hosts(&[".shop.test", "shop.test"]);
    assert_eq!(remove_hosts(tmp.path(), &shop).unwrap(), 2);
    assert_eq!(left_in(&path), ["pay.shop.test", "bank.test"]);

    let written = std::fs::read(&path).unwrap();
    assert_eq!(remove_hosts(tmp.path(), &shop).unwrap(), 0);
    assert_eq!(std::fs::read(&path).unwrap(), written, "nothing to do");
  }

  #[test]
  fn both_session_files_lose_the_site_and_the_newer_stays_the_newer() {
    let tmp = tempfile::tempdir().unwrap();
    let clean = tmp.path().join("sessionstore.jsonlz4");
    let recovery = tmp.path().join("sessionstore-backups/recovery.jsonlz4");
    std::fs::create_dir_all(recovery.parent().unwrap()).unwrap();
    let shop = r#"{"host":"shop.test","name":"sid","value":"old"}"#;
    std::fs::write(&clean, session_of(shop)).unwrap();
    std::fs::write(
      &recovery,
      session_of(r#"{"host":"bank.test","name":"sid","value":"new"}"#),
    )
    .unwrap();
    let earlier = SystemTime::now() - std::time::Duration::from_secs(60);
    std::fs::File::options()
      .write(true)
      .open(&clean)
      .unwrap()
      .set_modified(earlier)
      .unwrap();

    let removed = remove_hosts(tmp.path(), &hosts(&["shop.test"])).unwrap();
    assert_eq!(removed, 0, "the session in use had none");
    assert!(left_in(&clean).is_empty());
    assert_eq!(left_in(&recovery), ["bank.test"]);
    assert_eq!(newest_session_file(tmp.path()), Some(recovery));
  }

  #[test]
  fn a_missing_or_broken_session_does_not_stop_a_replace() {
    let tmp = tempfile::tempdir().unwrap();
    let shop = hosts(&["shop.test"]);
    assert_eq!(remove_hosts(tmp.path(), &shop).unwrap(), 0);
    let path = tmp.path().join("sessionstore.jsonlz4");
    std::fs::write(&path, b"garbage").unwrap();
    assert_eq!(remove_hosts(tmp.path(), &shop).unwrap(), 0);
    assert_eq!(std::fs::read(&path).unwrap(), b"garbage");
  }

  #[test]
  fn a_cookie_the_database_holds_is_not_repeated() {
    let stored = vec![UnifiedCookie {
      name: "_gh_sess".to_string(),
      value: "db".to_string(),
      domain: ".github.com".to_string(),
      path: "/".to_string(),
      expires: 1,
      is_secure: true,
      is_http_only: true,
      same_site: 1,
      creation_time: 0,
      last_accessed: 0,
    }];
    let session = cookies_from_session_json(SESSION.as_bytes(), |_| true).unwrap();
    let merged = merge(stored, session);
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0].value, "db");
    assert_eq!(merged[1].name, "owl_session");
  }
}
