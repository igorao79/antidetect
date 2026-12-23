use crate::profile::manager::ProfileManager;
use crate::profile::BrowserProfile;
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use tauri::AppHandle;

/// An expiry this large can only be milliseconds: as seconds it would be
/// the year 5138.
const MILLISECOND_EXPIRY_FLOOR: i64 = 100_000_000_000;

/// Firefox stores a cookie that set no SameSite as 256, which is -1 in a
/// `UnifiedCookie`. Taken as it is, every such cookie became a strict one in
/// the profile it was copied to, and exported logins stopped being sent.
pub fn same_site_from_firefox(stored: i64) -> i32 {
  match stored {
    0..=2 => stored as i32,
    _ => -1,
  }
}

/// Session cookies are written with a lifetime, or they would not outlive the
/// next launch.
const SESSION_COOKIE_LIFETIME_SECS: i64 = 30 * 86400;

fn firefox_expiry_scale_for(largest_stored: Option<i64>, schema_version: i64) -> i64 {
  let in_ms = match largest_stored {
    Some(expiry) if expiry > 0 => expiry >= MILLISECOND_EXPIRY_FLOOR,
    _ => schema_version == 0 || schema_version >= 17,
  };
  if in_ms {
    1000
  } else {
    1
  }
}

/// `moz_cookies` columns past the essential ones (name, value, host, path,
/// expiry) that the writer fills when the table has them, with the definition
/// an Owl-made table gets them with. Older Firefox schemas lack some of them.
const FIREFOX_OPTIONAL_COLUMNS: [(&str, &str); 10] = [
  ("originAttributes", "TEXT NOT NULL DEFAULT ''"),
  ("lastAccessed", "INTEGER"),
  ("creationTime", "INTEGER"),
  ("isSecure", "INTEGER"),
  ("isHttpOnly", "INTEGER"),
  ("sameSite", "INTEGER DEFAULT 0"),
  ("rawSameSite", "INTEGER DEFAULT 0"),
  ("schemeMap", "INTEGER DEFAULT 0"),
  ("isPartitionedAttributeSet", "INTEGER DEFAULT 0"),
  ("updateTime", "INTEGER"),
];

/// Chromium cookie decryption support for reading existing encrypted cookies.
/// Writes always go through the plaintext `value` column (see `write_chrome_cookies`),
/// so no encryption path is needed here — Chromium reads plaintext when
/// `encrypted_value` is empty, regardless of what other cookies store.
pub mod chrome_decrypt {
  use crate::profile_import::os_crypt;
  use sha2::{Digest, Sha256};
  use std::path::Path;

  const HOST_HASH_LEN: usize = 32; // SHA-256 output length

  /// The exact contents of a profile's `os_crypt_key` file.
  ///
  /// Which cipher opens a record depends on the file's format and the record's
  /// tag, never on the OS reading it, so a profile written on any OS decrypts
  /// on every OS (see `os_crypt::key_for_tag`).
  pub struct EncryptionKey {
    contents: Vec<u8>,
  }

  impl EncryptionKey {
    pub fn from_contents(contents: Vec<u8>) -> Option<Self> {
      (!contents.is_empty()).then_some(Self { contents })
    }
  }

  pub fn get_encryption_key(profile_data_path: &Path) -> Option<EncryptionKey> {
    // Read as raw bytes and do NOT trim — Chromium's `ReadFileToString`
    // passes the exact file contents to `Pbkdf2(file_contents)`. Any
    // normalisation we do here would produce a different derived key.
    let contents = std::fs::read(profile_data_path.join(os_crypt::KEY_FILE_NAME)).ok()?;
    EncryptionKey::from_contents(contents)
  }

  /// Decrypt a Chrome encrypted cookie value.
  ///
  /// Chromium prefixes encrypted values with "v10" / "v11" and, since ~M100,
  /// prepends `SHA-256(host_key)` to the plaintext before encryption as an
  /// integrity check. After decryption we verify and strip those 32 bytes
  /// when present. Passing `host_key` is required to do that verification —
  /// without it we'd return 32 bytes of hash noise plus the actual value,
  /// which is not valid UTF-8 and gets thrown away.
  ///
  /// An AES-128-CBC record that does not open under the key file's key is
  /// retried with Chromium's fixed fallback keys; the first key whose output
  /// is a valid value wins.
  pub fn decrypt(encrypted: &[u8], host_key: &str, key: &EncryptionKey) -> Option<String> {
    if encrypted.len() < 3 {
      return None;
    }
    let (tag, ciphertext) = encrypted.split_at(3);
    let primary = os_crypt::key_for_tag(&key.contents, tag)?;
    if ciphertext.is_empty() {
      return Some(String::new());
    }
    primary
      .with_fallbacks()
      .iter()
      .filter_map(|candidate| candidate.decrypt(ciphertext))
      .find_map(|plaintext| cookie_value(&plaintext, host_key))
  }

  /// Whether `key` opens the record to a value that is not text, told apart
  /// from a wrong key by the host hash in front of the value.
  pub fn holds_bytes(encrypted: &[u8], host_key: &str, key: &EncryptionKey) -> bool {
    let Some((tag, ciphertext)) = encrypted.split_at_checked(3) else {
      return false;
    };
    let Some(primary) = os_crypt::key_for_tag(&key.contents, tag) else {
      return false;
    };
    let expected: [u8; HOST_HASH_LEN] = Sha256::digest(host_key.as_bytes()).into();
    primary
      .with_fallbacks()
      .iter()
      .filter_map(|candidate| candidate.decrypt(ciphertext))
      .any(|plaintext| plaintext.starts_with(&expected))
  }

  /// Strip the SHA-256(host_key) integrity prefix if present. Older cookies
  /// (pre-M100) didn't have this prefix, so we fall back to the raw bytes
  /// when the first 32 bytes don't match the expected hash.
  fn cookie_value(decrypted: &[u8], host_key: &str) -> Option<String> {
    if decrypted.len() >= HOST_HASH_LEN {
      let expected: [u8; HOST_HASH_LEN] = Sha256::digest(host_key.as_bytes()).into();
      if decrypted[..HOST_HASH_LEN] == expected {
        return String::from_utf8(decrypted[HOST_HASH_LEN..].to_vec()).ok();
      }
    }
    String::from_utf8(decrypted.to_vec()).ok()
  }
}

/// Unified cookie representation that works across both browser types
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnifiedCookie {
  pub name: String,
  pub value: String,
  pub domain: String,
  pub path: String,
  pub expires: i64,
  pub is_secure: bool,
  pub is_http_only: bool,
  pub same_site: i32,
  pub creation_time: i64,
  pub last_accessed: i64,
}

/// Cookies grouped by domain for UI display
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomainCookies {
  pub domain: String,
  pub cookies: Vec<UnifiedCookie>,
  pub cookie_count: usize,
}

/// Result of reading cookies from a profile
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CookieReadResult {
  pub profile_id: String,
  pub browser_type: String,
  pub domains: Vec<DomainCookies>,
  pub total_count: usize,
}

/// Lightweight cookie metadata for the profile-info dialog. Computed without
/// decrypting any cookie values, so it stays cheap even for multi-MB Chromium
/// cookie stores and never blocks the runtime for noticeable time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CookieStats {
  pub profile_id: String,
  pub browser_type: String,
  pub total_count: usize,
  /// Every domain the profile has cookies for, sorted by cookie count desc.
  pub domains: Vec<DomainCount>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomainCount {
  pub domain: String,
  pub count: usize,
}

/// Request to copy specific cookies
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CookieCopyRequest {
  pub source_profile_id: String,
  pub target_profile_ids: Vec<String>,
  pub selected_cookies: Vec<SelectedCookie>,
}

/// Identifies a specific cookie to copy
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelectedCookie {
  pub domain: String,
  pub name: String,
  #[serde(default)]
  pub path: Option<String>,
}

/// Result of a copy operation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CookieCopyResult {
  pub target_profile_id: String,
  pub cookies_copied: usize,
  pub cookies_replaced: usize,
  pub errors: Vec<String>,
}

/// Result of a cookie import operation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CookieImportResult {
  pub cookies_imported: usize,
  pub cookies_replaced: usize,
  pub errors: Vec<String>,
}

/// What a write does to cookies the profile already has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CookieWriteMode {
  /// Update the rows the incoming cookies match, insert the rest, delete
  /// nothing.
  #[default]
  Merge,
  /// Clear every cookie the profile holds for the sites named in this write
  /// before applying it, so the result is exactly what was pasted. Subdomains
  /// and every other site are left alone.
  ReplaceMatchingSites,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CookieWriteCounts {
  pub added: usize,
  pub overwritten: usize,
  pub deleted: usize,
}

/// One accepted cookie, as the paste preview shows it.
///
/// Deliberately has no `value`: the value IS the credential, and a preview that
/// carries it puts every pasted session token into the frontend's state, its
/// logs and any screenshot of the dialog.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PastedCookiePreview {
  pub name: String,
  pub domain: String,
  pub path: String,
  pub expires: i64,
  pub is_secure: bool,
  pub is_http_only: bool,
  pub same_site: i32,
}

impl From<&UnifiedCookie> for PastedCookiePreview {
  fn from(cookie: &UnifiedCookie) -> Self {
    Self {
      name: cookie.name.clone(),
      domain: cookie.domain.clone(),
      path: cookie.path.clone(),
      expires: cookie.expires,
      is_secure: cookie.is_secure,
      is_http_only: cookie.is_http_only,
      same_site: cookie.same_site,
    }
  }
}

/// Everything the paste dialog needs to describe a paste before writing it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CookiePasteAnalysis {
  pub format: Option<crate::cookie_paste::PasteFormat>,
  pub cookies: Vec<PastedCookiePreview>,
  pub issues: Vec<crate::cookie_paste::CookieIssue>,
  pub site_required: bool,
  pub expired_count: usize,
  /// How many stored rows [`CookieWriteMode::ReplaceMatchingSites`] would
  /// delete for the sites this paste names. `None` when the store cannot be
  /// read — a profile that has never launched, a locked database, a browser
  /// with no supported cookie store.
  pub replace_delete_count: Option<usize>,
  /// The profile wipes its browsing data when the browser exits, so an import
  /// here lives exactly one session. Not an error, but silently losing a pasted
  /// login is the worst thing this feature can do.
  pub clears_on_close: bool,
  /// The `{"code":…}` string explaining why an import would be refused right
  /// now, ready for `translateBackendError`. `None` when the import can run.
  pub blocked_by: Option<String>,
}

/// Result of writing a paste into a profile.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CookiePasteImportResult {
  pub added: usize,
  pub overwritten: usize,
  pub deleted: usize,
  /// Cookies that parsed cleanly but were not written, i.e. expired ones the
  /// caller chose to leave out.
  pub skipped: usize,
  pub issues: Vec<crate::cookie_paste::CookieIssue>,
}

pub struct CookieManager;

impl CookieManager {
  /// Windows epoch offset: seconds between 1601-01-01 and 1970-01-01
  const WINDOWS_EPOCH_DIFF: i64 = 11644473600;

  fn get_chrome_encryption_key(
    profile: &BrowserProfile,
    profiles_dir: &Path,
  ) -> Option<chrome_decrypt::EncryptionKey> {
    // Fury keeps no `os_crypt_key`: on macOS it seals with the mock keychain.
    if cfg!(target_os = "macos") && profile.browser == "fury" {
      let password = crate::fury::process::MOCK_KEYCHAIN_PASSWORD.to_vec();
      return chrome_decrypt::EncryptionKey::from_contents(password);
    }
    let profile_data_path = profile.get_profile_data_path(profiles_dir);
    chrome_decrypt::get_encryption_key(&profile_data_path)
  }

  /// The cookie database Chromium uses for this profile directory. A profile
  /// written on another OS resolves to the file the browser reads here, not to
  /// this host's default location.
  ///
  /// Chromium on Windows moves network data from `Default/` into
  /// `Default/Network/` and leaves the `NetworkDataMigrated` checkpoint there.
  /// Once that checkpoint exists, Chromium on every OS keeps using `Network/`;
  /// without it, other OSes use `Default/`, and Windows migrates a
  /// `Default/Cookies` it finds on the next launch.
  pub(crate) fn wayfern_cookie_path(profile_data_path: &Path) -> PathBuf {
    let default_dir = profile_data_path.join("Default");
    let network_dir = default_dir.join("Network");
    let migrated = network_dir.join("Cookies");
    let unmigrated = default_dir.join("Cookies");
    if network_dir.join("NetworkDataMigrated").exists()
      || (cfg!(target_os = "windows") && !unmigrated.exists())
    {
      migrated
    } else {
      unmigrated
    }
  }

  /// Get the cookie database path for a profile (read-side: errors if missing).
  fn get_cookie_db_path(profile: &BrowserProfile, profiles_dir: &Path) -> Result<PathBuf, String> {
    let profile_data_path = profile.get_profile_data_path(profiles_dir);

    match profile.browser.as_str() {
      "wayfern" | "fury" => {
        let path = Self::wayfern_cookie_path(&profile_data_path);
        if path.exists() {
          Ok(path)
        } else {
          Err(format!("Cookie database not found at: {}", path.display()))
        }
      }
      "camoufox" => {
        let path = profile_data_path.join("cookies.sqlite");
        if path.exists() {
          Ok(path)
        } else {
          Err(format!("Cookie database not found at: {}", path.display()))
        }
      }
      _ => Err(format!(
        "Unsupported browser type for cookie operations: {}",
        profile.browser
      )),
    }
  }

  /// Every cookie of a Camoufox profile: the database's and the session
  /// cookies Firefox keeps only in its session file. A profile that has never
  /// run has neither, which is no cookies rather than a failure.
  fn read_camoufox_cookies(
    profile: &BrowserProfile,
    profiles_dir: &Path,
  ) -> Result<Vec<UnifiedCookie>, String> {
    let profile_data_path = profile.get_profile_data_path(profiles_dir);
    let db_path = profile_data_path.join("cookies.sqlite");
    let stored = if db_path.exists() {
      Self::read_firefox_cookies(&db_path)?
    } else {
      Vec::new()
    };
    Ok(crate::camoufox::session_cookies::merge(
      stored,
      crate::camoufox::session_cookies::read(&profile_data_path),
    ))
  }

  /// Get the cookie database path for a profile, creating an empty
  /// browser-compatible database if it doesn't exist yet. Use this for write
  /// paths (copy / import) so we can populate the cookie store of a profile
  /// that has never been launched.
  fn ensure_cookie_db_path(
    profile: &BrowserProfile,
    profiles_dir: &Path,
  ) -> Result<PathBuf, String> {
    let profile_data_path = profile.get_profile_data_path(profiles_dir);

    match profile.browser.as_str() {
      "wayfern" | "fury" => {
        let path = Self::wayfern_cookie_path(&profile_data_path);
        if !path.exists() {
          Self::create_empty_chrome_cookies_db(&path)?;
        }
        Ok(path)
      }
      "camoufox" => {
        let path = profile_data_path.join("cookies.sqlite");
        if !path.exists() {
          Self::create_empty_firefox_cookies_db(&path)?;
        }
        Ok(path)
      }
      _ => Err(format!(
        "Unsupported browser type for cookie operations: {}",
        profile.browser
      )),
    }
  }

  /// Create an empty Chromium-format Cookies SQLite database at `path`.
  ///
  /// Schema matches what recent Chromium versions write on first launch:
  /// the `cookies` table, the `meta` table with version info, and the
  /// `host_key/top_frame_site_key/name/path` unique index. Chromium's cookie
  /// store migration code will upgrade this forward when Wayfern first
  /// launches the profile.
  pub(crate) fn create_empty_chrome_cookies_db(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
      std::fs::create_dir_all(parent)
        .map_err(|e| format!("Failed to create cookie directory: {e}"))?;
    }
    let conn =
      Connection::open(path).map_err(|e| format!("Failed to create cookie database: {e}"))?;
    conn
      .execute_batch(
        "CREATE TABLE cookies(
          creation_utc INTEGER NOT NULL,
          host_key TEXT NOT NULL,
          top_frame_site_key TEXT NOT NULL,
          name TEXT NOT NULL,
          value TEXT NOT NULL,
          encrypted_value BLOB NOT NULL DEFAULT '',
          path TEXT NOT NULL,
          expires_utc INTEGER NOT NULL,
          is_secure INTEGER NOT NULL,
          is_httponly INTEGER NOT NULL,
          last_access_utc INTEGER NOT NULL,
          has_expires INTEGER NOT NULL DEFAULT 1,
          is_persistent INTEGER NOT NULL DEFAULT 1,
          priority INTEGER NOT NULL DEFAULT 1,
          samesite INTEGER NOT NULL DEFAULT -1,
          source_scheme INTEGER NOT NULL DEFAULT 0,
          source_port INTEGER NOT NULL DEFAULT -1,
          last_update_utc INTEGER NOT NULL DEFAULT 0,
          source_type INTEGER NOT NULL DEFAULT 0,
          has_cross_site_ancestor INTEGER NOT NULL DEFAULT 0
        );
        CREATE UNIQUE INDEX cookies_unique_index
          ON cookies(host_key, top_frame_site_key, name, path);
        CREATE TABLE meta(
          key LONGVARCHAR NOT NULL UNIQUE PRIMARY KEY,
          value LONGVARCHAR
        );
        INSERT INTO meta VALUES('version', '23');
        INSERT INTO meta VALUES('last_compatible_version', '23');",
      )
      .map_err(|e| format!("Failed to initialize cookie database schema: {e}"))?;
    Ok(())
  }

  /// Create an empty Firefox-format cookies.sqlite database at `path`.
  fn create_empty_firefox_cookies_db(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
      std::fs::create_dir_all(parent)
        .map_err(|e| format!("Failed to create cookie directory: {e}"))?;
    }
    let conn =
      Connection::open(path).map_err(|e| format!("Failed to create cookie database: {e}"))?;
    conn
      .execute_batch(
        "CREATE TABLE moz_cookies (
          id INTEGER PRIMARY KEY,
          originAttributes TEXT NOT NULL DEFAULT '',
          name TEXT,
          value TEXT,
          host TEXT,
          path TEXT,
          expiry INTEGER,
          lastAccessed INTEGER,
          creationTime INTEGER,
          isSecure INTEGER,
          isHttpOnly INTEGER,
          inBrowserElement INTEGER DEFAULT 0,
          sameSite INTEGER DEFAULT 0,
          schemeMap INTEGER DEFAULT 0,
          isPartitionedAttributeSet INTEGER DEFAULT 0,
          updateTime INTEGER,
          CONSTRAINT moz_uniqueid UNIQUE (name, host, path, originAttributes)
        );",
      )
      .map_err(|e| format!("Failed to initialize cookie database schema: {e}"))?;
    Ok(())
  }

  /// Convert Chrome timestamp (Windows epoch, microseconds) to Unix timestamp (seconds)
  fn chrome_time_to_unix(chrome_time: i64) -> i64 {
    if chrome_time == 0 {
      return 0;
    }
    (chrome_time / 1_000_000) - Self::WINDOWS_EPOCH_DIFF
  }

  /// Convert Unix timestamp (seconds) to Chrome timestamp (Windows epoch, microseconds)
  fn unix_to_chrome_time(unix_time: i64) -> i64 {
    if unix_time == 0 {
      return 0;
    }
    (unix_time + Self::WINDOWS_EPOCH_DIFF) * 1_000_000
  }

  /// Read cookies from a Firefox/Camoufox profile
  fn read_firefox_cookies(db_path: &Path) -> Result<Vec<UnifiedCookie>, String> {
    let conn = Connection::open(db_path).map_err(|e| format!("Failed to open database: {e}"))?;
    let expiry_scale = Self::firefox_expiry_scale(&conn)?;

    let mut stmt = conn
      .prepare(
        "SELECT name, value, host, path, expiry, isSecure, isHttpOnly,
                        sameSite, creationTime, lastAccessed
                 FROM moz_cookies",
      )
      .map_err(|e| format!("Failed to prepare statement: {e}"))?;

    let cookies = stmt
      .query_map([], |row| {
        Ok(UnifiedCookie {
          name: row.get(0)?,
          value: row.get(1)?,
          domain: row.get(2)?,
          path: row.get(3)?,
          expires: row.get::<_, i64>(4)? / expiry_scale,
          is_secure: row.get::<_, i32>(5)? != 0,
          is_http_only: row.get::<_, i32>(6)? != 0,
          same_site: same_site_from_firefox(row.get(7)?),
          creation_time: row.get::<_, i64>(8)? / 1_000_000,
          last_accessed: row.get::<_, i64>(9)? / 1_000_000,
        })
      })
      .map_err(|e| format!("Failed to query cookies: {e}"))?
      .collect::<Result<Vec<_>, _>>()
      .map_err(|e| format!("Failed to collect cookies: {e}"))?;

    Ok(cookies)
  }

  /// Read cookies from a Chrome/Wayfern profile.
  /// Handles encrypted cookies by decrypting encrypted_value using the profile's encryption key.
  fn read_chrome_cookies(
    db_path: &Path,
    encryption_key: Option<&chrome_decrypt::EncryptionKey>,
  ) -> Result<Vec<UnifiedCookie>, String> {
    let conn = Connection::open(db_path).map_err(|e| format!("Failed to open database: {e}"))?;

    let mut stmt = conn
      .prepare(
        "SELECT name, value, host_key, path, expires_utc, is_secure,
                is_httponly, samesite, creation_utc, last_access_utc, encrypted_value
         FROM cookies",
      )
      .map_err(|e| format!("Failed to prepare statement: {e}"))?;

    // `None` is a row whose value no key here opens. A value that opens but
    // is not text has no place in a `UnifiedCookie` and is left out.
    let mut not_text = 0;
    let rows = stmt
      .query_map([], |row| {
        let name: String = row.get(0)?;
        let plaintext_value: String = row.get(1)?;
        let domain: String = row.get(2)?;
        let path: String = row.get(3)?;
        let expires_utc: i64 = row.get(4)?;
        let is_secure: i32 = row.get(5)?;
        let is_httponly: i32 = row.get(6)?;
        let samesite: i32 = row.get(7)?;
        let creation_utc: i64 = row.get(8)?;
        let last_access_utc: i64 = row.get(9)?;
        // TEXT in a row Chromium's version 24 migration sealed, else BLOB.
        let encrypted_value = row.get_ref(10)?.as_bytes()?;

        // Use plaintext value if available, otherwise decrypt encrypted_value.
        // Decryption needs the host_key (domain) to verify and strip the
        // SHA-256 integrity prefix Chromium prepends before encryption.
        let value = if !plaintext_value.is_empty() || encrypted_value.is_empty() {
          Some(plaintext_value)
        } else {
          encryption_key.and_then(|key| chrome_decrypt::decrypt(encrypted_value, &domain, key))
        };

        if value.is_none()
          && encryption_key
            .is_some_and(|key| chrome_decrypt::holds_bytes(encrypted_value, &domain, key))
        {
          not_text += 1;
        }

        Ok(value.map(|value| UnifiedCookie {
          name,
          value,
          domain,
          path,
          expires: Self::chrome_time_to_unix(expires_utc),
          is_secure: is_secure != 0,
          is_http_only: is_httponly != 0,
          same_site: samesite,
          creation_time: Self::chrome_time_to_unix(creation_utc),
          last_accessed: Self::chrome_time_to_unix(last_access_utc),
        }))
      })
      .map_err(|e| format!("Failed to query cookies: {e}"))?
      .collect::<Result<Vec<_>, _>>()
      .map_err(|e| format!("Failed to collect cookies: {e}"))?;

    // An empty value in its place would be exported and written over a login.
    let total = rows.len();
    let cookies: Vec<UnifiedCookie> = rows.into_iter().flatten().collect();
    let sealed = total - cookies.len() - not_text;
    if sealed > 0 {
      return Err(
        serde_json::json!({
          "code": "COOKIE_DECRYPT_FAILED",
          "params": { "count": sealed.to_string() }
        })
        .to_string(),
      );
    }
    if not_text > 0 {
      log::warn!("Cookies left out, value is not text count={not_text}");
    }

    Ok(cookies)
  }

  /// Write cookies to a Firefox/Camoufox profile.
  ///
  /// Firefox's `moz_cookies.expiry` is milliseconds since the Unix epoch in
  /// schema 17 and seconds before it (`firefox_expiry_scale`), so `expiry = 0`
  /// is interpreted as 1970-01-01 and purged on read. To let imported session
  /// cookies survive browser restart, we rewrite them to a far-future expiry.
  ///
  /// `schemeMap` is a bitfield (1 = HTTP, 2 = HTTPS, 3 = both). Setting it based
  /// on `is_secure` preserves Firefox's scheme-bound cookie enforcement.
  fn write_firefox_cookies(
    conn: &Connection,
    cookies: &[UnifiedCookie],
    expiry_scale: i64,
  ) -> Result<(usize, usize), String> {
    let columns = Self::moz_cookie_columns(conn)?;

    let mut copied = 0;
    let mut replaced = 0;

    let now = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .unwrap()
      .as_secs() as i64;
    // Session cookies get 30 days of persistence so they survive restart.
    let session_cookie_expiry = now + SESSION_COOKIE_LIFETIME_SECS;

    for cookie in cookies {
      let expiry = if cookie.expires > 0 {
        cookie.expires
      } else {
        session_cookie_expiry
      } * expiry_scale;
      // schemeMap bitfield: 1 = HTTP, 2 = HTTPS
      let scheme_map: i32 = if cookie.is_secure { 2 } else { 1 };

      let existing: Option<i64> = conn
        .query_row(
          "SELECT id FROM moz_cookies WHERE host = ?1 AND name = ?2 AND path = ?3",
          params![&cookie.domain, &cookie.name, &cookie.path],
          |row| row.get(0),
        )
        .ok();

      let optional = Self::firefox_optional_values(cookie, scheme_map);
      let present: Vec<&(&str, SqlValue)> = optional
        .iter()
        .filter(|(column, _)| columns.contains(*column))
        .collect();

      if existing.is_some() {
        // Only what a re-import may change; the row keeps its identity
        // (originAttributes) and its creationTime.
        let updated: Vec<&&(&str, SqlValue)> = present
          .iter()
          .filter(|(column, _)| *column != "originAttributes" && *column != "creationTime")
          .collect();
        let mut sql = String::from("UPDATE moz_cookies SET value = ?, expiry = ?");
        let mut values: Vec<SqlValue> = vec![
          SqlValue::Text(cookie.value.clone()),
          SqlValue::Integer(expiry),
        ];
        for (column, value) in &updated {
          sql.push_str(&format!(", {column} = ?"));
          values.push(value.clone());
        }
        sql.push_str(" WHERE host = ? AND name = ? AND path = ?");
        values.extend([
          SqlValue::Text(cookie.domain.clone()),
          SqlValue::Text(cookie.name.clone()),
          SqlValue::Text(cookie.path.clone()),
        ]);
        conn
          .execute(&sql, rusqlite::params_from_iter(values))
          .map_err(|e| format!("Failed to update cookie: {e}"))?;
        replaced += 1;
      } else {
        Self::insert_firefox_cookie(conn, cookie, expiry, &present)?;
        copied += 1;
      }
    }

    Ok((copied, replaced))
  }

  fn insert_firefox_cookie(
    conn: &Connection,
    cookie: &UnifiedCookie,
    expiry: i64,
    present: &[&(&str, SqlValue)],
  ) -> Result<(), String> {
    let mut names = vec!["name", "value", "host", "path", "expiry"];
    let mut values: Vec<SqlValue> = vec![
      SqlValue::Text(cookie.name.clone()),
      SqlValue::Text(cookie.value.clone()),
      SqlValue::Text(cookie.domain.clone()),
      SqlValue::Text(cookie.path.clone()),
      SqlValue::Integer(expiry),
    ];
    for (column, value) in present {
      names.push(column);
      values.push(value.clone());
    }
    let sql = format!(
      "INSERT INTO moz_cookies ({}) VALUES ({})",
      names.join(", "),
      vec!["?"; names.len()].join(", ")
    );
    conn
      .execute(&sql, rusqlite::params_from_iter(values))
      .map(|_| ())
      .map_err(|e| format!("Failed to insert cookie: {e}"))
  }

  /// Keeps the cookies of a Camoufox profile's last session for a launch that
  /// does not take the session up again: Firefox forgets them then, and with
  /// them the logins of many sites. They get the lifetime an imported session
  /// cookie gets. One the database has is newer than the session file.
  pub fn keep_session_cookies(profile_dir: &Path) -> Result<usize, String> {
    let session = crate::camoufox::session_cookies::read_unpartitioned(profile_dir);
    if session.is_empty() {
      return Ok(0);
    }
    let db_path = profile_dir.join("cookies.sqlite");
    if !db_path.exists() {
      Self::create_empty_firefox_cookies_db(&db_path)?;
    }
    Self::ensure_firefox_cookie_schema(&db_path)?;
    let conn = Connection::open(&db_path).map_err(|e| format!("Failed to open database: {e}"))?;
    let columns = Self::moz_cookie_columns(&conn)?;
    let now = crate::proxy_manager::now_secs() as i64;
    let expiry = (now + SESSION_COOKIE_LIFETIME_SECS) * Self::firefox_expiry_scale(&conn)?;

    let mut kept = 0;
    for cookie in session {
      let known = conn
        .query_row(
          "SELECT 1 FROM moz_cookies
           WHERE host = ?1 AND name = ?2 AND path = ?3 AND originAttributes = ''",
          params![&cookie.domain, &cookie.name, &cookie.path],
          |_| Ok(()),
        )
        .optional()
        .map_err(|e| format!("Failed to look a cookie up: {e}"))?;
      if known.is_some() {
        continue;
      }
      let cookie = UnifiedCookie {
        creation_time: now,
        last_accessed: now,
        ..cookie
      };
      let optional = Self::firefox_optional_values(&cookie, if cookie.is_secure { 2 } else { 1 });
      let present: Vec<&(&str, SqlValue)> = optional
        .iter()
        .filter(|(column, _)| columns.contains(*column))
        .collect();
      Self::insert_firefox_cookie(&conn, &cookie, expiry, &present)?;
      kept += 1;
    }
    Ok(kept)
  }

  /// Write cookies to a Camoufox profile with the same modes and counts as
  /// `write_chrome_cookies`, so paste and copy treat both engines alike.
  fn write_firefox_cookies_with_mode(
    db_path: &Path,
    cookies: &[UnifiedCookie],
    mode: CookieWriteMode,
  ) -> Result<CookieWriteCounts, String> {
    let clear = Self::hosts_to_clear(cookies, mode, &BTreeSet::new());
    Self::write_firefox_cookies_clearing(db_path, cookies, &clear)
  }

  /// Deletes what the `clear` hosts hold, then writes, in one transaction: a
  /// write that fails halfway leaves the old cookies, and the logins in them,
  /// where they were. The hosts' session cookies, which Firefox keeps in its
  /// session file, go with the others.
  fn write_firefox_cookies_clearing(
    db_path: &Path,
    cookies: &[UnifiedCookie],
    clear: &[String],
  ) -> Result<CookieWriteCounts, String> {
    Self::ensure_firefox_cookie_schema(db_path)?;
    let mut conn =
      Connection::open(db_path).map_err(|e| format!("Failed to open database: {e}"))?;
    let tx = conn
      .transaction()
      .map_err(|e| format!("Failed to start cookie transaction: {e}"))?;
    // Read before the delete: the stored rows tell the unit.
    let expiry_scale = Self::firefox_expiry_scale(&tx)?;
    let mut deleted = 0;
    for host in clear {
      deleted += tx
        .execute("DELETE FROM moz_cookies WHERE host = ?1", params![host])
        .map_err(|e| format!("Failed to clear existing cookies: {e}"))?;
    }
    let (added, overwritten) = Self::write_firefox_cookies(&tx, cookies, expiry_scale)?;
    // Last before the commit, so a write that failed has not touched it.
    if let Some(profile_dir) = db_path.parent().filter(|_| !clear.is_empty()) {
      deleted += crate::camoufox::session_cookies::remove_hosts(profile_dir, clear)
        .map_err(|e| format!("Failed to clear session cookies: {e}"))?;
    }
    tx.commit()
      .map_err(|e| format!("Failed to commit cookies: {e}"))?;
    Ok(CookieWriteCounts {
      added,
      overwritten,
      deleted,
    })
  }

  /// A `cookies.sqlite` can exist without the Firefox schema: an interrupted
  /// import or a zero-byte file left by an older build. Creating only when the
  /// path is absent would then fail every INSERT with "no such table". Add the
  /// table if it is missing; a real Firefox database already has it.
  /// What `moz_cookies.expiry` counts in: 1 for seconds, 1000 for
  /// milliseconds. Firefox's cookie schema 17 (Camoufox 156 and 158) keeps
  /// milliseconds, older schemas seconds, so a cookie written in seconds reads
  /// as January 1970 and Firefox drops it as expired. Stored rows tell for
  /// sure; an empty table goes by its schema version, where 0 is a table Owl
  /// made, which the current Firefox adopts.
  fn firefox_expiry_scale(conn: &Connection) -> Result<i64, String> {
    let largest: Option<i64> = conn
      .query_row("SELECT MAX(expiry) FROM moz_cookies", [], |row| row.get(0))
      .map_err(|e| format!("Failed to inspect cookie expiry: {e}"))?;
    let version: i64 = conn
      .query_row("PRAGMA user_version", [], |row| row.get(0))
      .map_err(|e| format!("Failed to inspect cookie database: {e}"))?;
    Ok(firefox_expiry_scale_for(largest, version))
  }

  fn moz_cookie_columns(conn: &Connection) -> Result<HashSet<String>, String> {
    let mut statement = conn
      .prepare("PRAGMA table_info(moz_cookies)")
      .map_err(|e| format!("Failed to inspect cookie columns: {e}"))?;
    let rows = statement
      .query_map([], |row| row.get::<_, String>(1))
      .map_err(|e| format!("Failed to inspect cookie columns: {e}"))?;
    rows
      .collect::<Result<HashSet<_>, _>>()
      .map_err(|e| format!("Failed to read cookie columns: {e}"))
  }

  /// The values of `FIREFOX_OPTIONAL_COLUMNS` for one cookie, in that order.
  fn firefox_optional_values(
    cookie: &UnifiedCookie,
    scheme_map: i32,
  ) -> [(&'static str, SqlValue); FIREFOX_OPTIONAL_COLUMNS.len()] {
    // Firefox knows none (0), lax (1) and strict (2); a pasted cookie with no
    // SameSite comes as Chromium's -1 and is stored as none, which Firefox
    // sends in the same places as a cookie that set no SameSite.
    let same_site = i64::from(cookie.same_site.clamp(0, 2));
    [
      ("originAttributes", SqlValue::Text(String::new())),
      (
        "lastAccessed",
        SqlValue::Integer(cookie.last_accessed * 1_000_000),
      ),
      (
        "creationTime",
        SqlValue::Integer(cookie.creation_time * 1_000_000),
      ),
      ("isSecure", SqlValue::Integer(i64::from(cookie.is_secure))),
      (
        "isHttpOnly",
        SqlValue::Integer(i64::from(cookie.is_http_only)),
      ),
      ("sameSite", SqlValue::Integer(same_site)),
      ("rawSameSite", SqlValue::Integer(same_site)),
      ("schemeMap", SqlValue::Integer(i64::from(scheme_map))),
      ("isPartitionedAttributeSet", SqlValue::Integer(0)),
      (
        "updateTime",
        SqlValue::Integer(cookie.creation_time * 1_000_000),
      ),
    ]
  }

  fn ensure_firefox_cookie_schema(db_path: &Path) -> Result<(), String> {
    let conn = Connection::open(db_path).map_err(|e| format!("Failed to open database: {e}"))?;
    let table: i64 = conn
      .query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'moz_cookies'",
        [],
        |row| row.get(0),
      )
      .map_err(|e| format!("Failed to inspect cookie database: {e}"))?;
    if table == 0 {
      drop(conn);
      Self::create_empty_firefox_cookies_db(db_path)?;
      return Ok(());
    }

    // A table Owl created has no schema version; Firefox adopts it at its
    // first launch after checking it has every column, so add what an older
    // Owl left out. A table Firefox made (version > 0) is never altered:
    // Firefox migrates it itself, and a column added behind its back fails
    // that migration, which makes Firefox recreate the database empty. The
    // writer then fills only the columns the table has.
    let version: i64 = conn
      .query_row("PRAGMA user_version", [], |row| row.get(0))
      .map_err(|e| format!("Failed to inspect cookie database: {e}"))?;
    if version != 0 {
      return Ok(());
    }
    let columns = Self::moz_cookie_columns(&conn)?;
    // An older Owl wrote seconds into its own tables, which Firefox adopts
    // as milliseconds.
    conn
      .execute(
        "UPDATE moz_cookies SET expiry = expiry * 1000 WHERE expiry > 0 AND expiry < ?1",
        params![MILLISECOND_EXPIRY_FLOOR],
      )
      .map_err(|e| format!("Failed to convert cookie expiry: {e}"))?;
    for (name, definition) in FIREFOX_OPTIONAL_COLUMNS {
      if !columns.contains(name) {
        conn
          .execute(
            &format!("ALTER TABLE moz_cookies ADD COLUMN {name} {definition}"),
            [],
          )
          .map_err(|e| format!("Failed to extend cookie database with {name}: {e}"))?;
      }
    }
    Ok(())
  }

  /// Write cookies to a Chrome/Wayfern profile.
  ///
  /// Always writes values as plaintext in the `value` column with an empty
  /// `encrypted_value`. Chromium reads plaintext on a per-row basis when
  /// `encrypted_value` is empty, so this mixes cleanly with any pre-existing
  /// encrypted cookies in the database. We avoid encrypting on write because
  /// the os_crypt key derivation between Wayfern's runtime and an external
  /// writer is not guaranteed to match, and a ciphertext Chromium can't
  /// decrypt silently produces an empty cookie value at runtime.
  ///
  /// The whole write runs in one transaction, so a row that fails cannot leave
  /// half a paste applied — the half that would matter is the half holding the
  /// login.
  pub(crate) fn write_chrome_cookies(
    db_path: &Path,
    cookies: &[UnifiedCookie],
    mode: CookieWriteMode,
  ) -> Result<CookieWriteCounts, String> {
    let clear = Self::hosts_to_clear(cookies, mode, &BTreeSet::new());
    Self::write_chrome_cookies_clearing(db_path, cookies, &clear)
  }

  fn write_chrome_cookies_clearing(
    db_path: &Path,
    cookies: &[UnifiedCookie],
    clear: &[String],
  ) -> Result<CookieWriteCounts, String> {
    let mut conn =
      Connection::open(db_path).map_err(|e| format!("Failed to open database: {e}"))?;
    let tx = conn
      .transaction()
      .map_err(|e| format!("Failed to start cookie transaction: {e}"))?;

    let mut counts = CookieWriteCounts::default();

    for host in clear {
      counts.deleted += tx
        .execute("DELETE FROM cookies WHERE host_key = ?1", params![host])
        .map_err(|e| format!("Failed to clear existing cookies: {e}"))?;
    }

    let now = Self::now_secs();
    // Session cookies get 30 days of persistence so they survive restart.
    // routinely exported as a session cookie; writing it as memory-only
    // (is_persistent = 0) makes Chromium drop it on the next flush, so the
    // imported account silently signs out on relaunch. Persisting it with a real
    // expiry keeps it alive (expires_utc=0 would otherwise mean 1601-01-01).
    let session_cookie_expiry = now + SESSION_COOKIE_LIFETIME_SECS;

    for cookie in cookies {
      let expires = if cookie.expires > 0 {
        cookie.expires
      } else {
        session_cookie_expiry
      };
      let has_expires = 1;
      let is_persistent = 1;
      // HTTPS cookies use 443, HTTP uses 80. source_port participates in
      // Chromium's scheme-bound cookie enforcement.
      let source_port: i32 = if cookie.is_secure { 443 } else { 80 };
      let source_scheme: i32 = if cookie.is_secure { 2 } else { 1 };

      // Four columns, matching the store's own unique index. A three-column
      // probe collapses every top-frame partition of one host/name/path into a
      // single arbitrary row: the rest keep their old values and the write
      // still reports one replacement.
      let existing: Option<i64> = tx
        .query_row(
          "SELECT rowid FROM cookies
           WHERE host_key = ?1 AND top_frame_site_key = '' AND name = ?2 AND path = ?3",
          params![&cookie.domain, &cookie.name, &cookie.path],
          |row| row.get(0),
        )
        .ok();

      if let Some(rowid) = existing {
        // creation_utc is deliberately not written: Chromium evicts by it, so
        // refreshing a cookie must not make it look brand new.
        tx.execute(
          "UPDATE cookies SET value = ?1, encrypted_value = x'', expires_utc = ?2, is_secure = ?3,
                     is_httponly = ?4, samesite = ?5, last_access_utc = ?6, last_update_utc = ?7,
                     has_expires = ?8, is_persistent = ?9, source_scheme = ?10, source_port = ?11
                     WHERE rowid = ?12",
          params![
            &cookie.value,
            Self::unix_to_chrome_time(expires),
            cookie.is_secure as i32,
            cookie.is_http_only as i32,
            cookie.same_site,
            Self::unix_to_chrome_time(cookie.last_accessed),
            Self::unix_to_chrome_time(now),
            has_expires,
            is_persistent,
            source_scheme,
            source_port,
            rowid,
          ],
        )
        .map_err(|e| format!("Failed to update cookie: {e}"))?;
        counts.overwritten += 1;
      } else {
        tx.execute(
            "INSERT INTO cookies
                     (creation_utc, host_key, top_frame_site_key, name, value, encrypted_value,
                      path, expires_utc, is_secure, is_httponly, last_access_utc, has_expires,
                      is_persistent, priority, samesite, source_scheme, source_port, source_type,
                      has_cross_site_ancestor, last_update_utc)
                     VALUES (?1, ?2, '', ?3, ?4, x'', ?5, ?6, ?7, ?8, ?9, ?10, ?11, 1, ?12, ?13, ?14, 0, 0, ?15)",
            params![
              Self::unix_to_chrome_time(cookie.creation_time),
              &cookie.domain,
              &cookie.name,
              &cookie.value,
              &cookie.path,
              Self::unix_to_chrome_time(expires),
              cookie.is_secure as i32,
              cookie.is_http_only as i32,
              Self::unix_to_chrome_time(cookie.last_accessed),
              has_expires,
              is_persistent,
              cookie.same_site,
              source_scheme,
              source_port,
              Self::unix_to_chrome_time(now),
            ],
          )
          .map_err(|e| format!("Failed to insert cookie: {e}"))?;
        counts.added += 1;
      }
    }

    tx.commit()
      .map_err(|e| format!("Failed to commit cookies: {e}"))?;

    Ok(counts)
  }

  /// Which `host_key` values a replace-mode write clears out first.
  ///
  /// `.example.com` and `example.com` are one site to the person pasting and
  /// two distinct host keys to Chromium, so replacing one without the other
  /// leaves the stale half of the login behind. Subdomains stay untouched:
  /// nothing in the paste says anything about them.
  fn replace_host_keys(cookies: &[UnifiedCookie]) -> Vec<String> {
    let mut hosts = std::collections::BTreeSet::new();
    for cookie in cookies {
      let bare = cookie.domain.trim_start_matches('.');
      if bare.is_empty() {
        continue;
      }
      hosts.insert(bare.to_string());
      hosts.insert(format!(".{bare}"));
    }
    hosts.into_iter().collect()
  }

  /// The hosts a write clears first: none when it merges. `cleared` are those
  /// an earlier file for the same profile already cleared; what they hold now
  /// came with that file, and this one is written over it.
  fn hosts_to_clear(
    cookies: &[UnifiedCookie],
    mode: CookieWriteMode,
    cleared: &BTreeSet<String>,
  ) -> Vec<String> {
    if mode == CookieWriteMode::Merge {
      return Vec::new();
    }
    Self::replace_host_keys(cookies)
      .into_iter()
      .filter(|host| !cleared.contains(host))
      .collect()
  }

  /// How many stored cookies a replace-mode write of `cookies` would delete,
  /// a Camoufox profile's session cookies among them.
  ///
  /// Reads the snapshot view so a running browser's lock does not turn the
  /// preview into an error.
  fn count_replaceable_rows(db_path: &Path, cookies: &[UnifiedCookie]) -> Result<usize, String> {
    let conn = Self::open_cookie_db_readonly(db_path)?;
    // Camoufox (Firefox) keeps cookies in `moz_cookies` keyed by `host`.
    let is_firefox_db = conn
      .query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'moz_cookies'",
        [],
        |_| Ok(()),
      )
      .is_ok();
    let count_sql = if is_firefox_db {
      "SELECT COUNT(*) FROM moz_cookies WHERE host = ?1"
    } else {
      "SELECT COUNT(*) FROM cookies WHERE host_key = ?1"
    };
    let hosts = Self::replace_host_keys(cookies);
    let mut total = match db_path.parent() {
      Some(profile_dir) if is_firefox_db => {
        crate::camoufox::session_cookies::count_hosts(profile_dir, &hosts)
      }
      _ => 0,
    };
    for host in hosts {
      let count: i64 = conn
        .query_row(count_sql, params![host], |row| row.get(0))
        .map_err(|e| crate::backend_error_with_detail("COOKIE_DB_UNAVAILABLE", e))?;
      total += count as usize;
    }
    Ok(total)
  }

  /// Cookies per host, most first, then by host: the order the stats query
  /// gives for a database.
  fn domain_counts(cookies: &[UnifiedCookie]) -> Vec<DomainCount> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for cookie in cookies {
      *counts.entry(cookie.domain.as_str()).or_default() += 1;
    }
    let mut domains: Vec<DomainCount> = counts
      .into_iter()
      .map(|(domain, count)| DomainCount {
        domain: domain.to_string(),
        count,
      })
      .collect();
    domains.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.domain.cmp(&b.domain)));
    domains
  }

  /// Public API: Read cookies from a profile
  pub fn read_cookies(profile_id: &str) -> Result<CookieReadResult, String> {
    let profile_manager = ProfileManager::instance();
    let profiles_dir = profile_manager.get_profiles_dir();
    let profiles = profile_manager
      .list_profiles()
      .map_err(|e| format!("Failed to list profiles: {e}"))?;

    let profile = profiles
      .iter()
      .find(|p| p.id.to_string() == profile_id)
      .ok_or_else(|| format!("Profile not found: {profile_id}"))?;

    let cookies = match profile.browser.as_str() {
      "camoufox" => Self::read_camoufox_cookies(profile, &profiles_dir)?,
      "wayfern" | "fury" => {
        match Self::get_cookie_db_path(profile, &profiles_dir) {
          Ok(db_path) => {
            let key = Self::get_chrome_encryption_key(profile, &profiles_dir);
            Self::read_chrome_cookies(&db_path, key.as_ref())?
          }
          // Its browser makes the store at the first launch, which a profile of
          // another system had on another computer.
          Err(_)
            if profile.last_launch.is_none()
              && !profile.password_protected
              && !profile.is_cross_os() =>
          {
            Vec::new()
          }
          Err(e) => return Err(e),
        }
      }
      _ => return Err(format!("Unsupported browser type: {}", profile.browser)),
    };

    let mut domain_map: HashMap<String, Vec<UnifiedCookie>> = HashMap::new();

    for cookie in cookies {
      domain_map
        .entry(cookie.domain.clone())
        .or_default()
        .push(cookie);
    }

    let mut domains: Vec<DomainCookies> = domain_map
      .into_iter()
      .map(|(domain, cookies)| DomainCookies {
        domain,
        cookie_count: cookies.len(),
        cookies,
      })
      .collect();

    domains.sort_by(|a, b| a.domain.cmp(&b.domain));

    let total_count = domains.iter().map(|d| d.cookie_count).sum();

    Ok(CookieReadResult {
      profile_id: profile_id.to_string(),
      browser_type: profile.browser.clone(),
      domains,
      total_count,
    })
  }

  /// Open the cookie SQLite database read-only without acquiring any lock.
  ///
  /// `immutable=1` tells SQLite the file will not change during the read,
  /// which causes it to skip all locking. That lets us read metadata even
  /// while the browser holds an exclusive lock on the cookies database —
  /// the trade-off is that we may see a slightly stale snapshot, which is
  /// acceptable for the badge/preview use cases this powers.
  fn open_cookie_db_readonly(db_path: &Path) -> Result<Connection, String> {
    let path_str = db_path.to_string_lossy();
    if path_str.contains('?') || path_str.contains('#') {
      return Err(
        serde_json::json!({
          "code": "COOKIE_DB_UNAVAILABLE",
          "params": { "detail": "profile path contains a reserved URI character" }
        })
        .to_string(),
      );
    }
    let uri = format!("file:{path_str}?mode=ro&immutable=1");
    Connection::open_with_flags(
      &uri,
      OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| {
      let code = if e.to_string().to_lowercase().contains("locked") {
        "COOKIE_DB_LOCKED"
      } else {
        "COOKIE_DB_UNAVAILABLE"
      };
      serde_json::json!({
        "code": code,
        "params": { "detail": e.to_string() }
      })
      .to_string()
    })
  }

  /// Public API: read lightweight stats (total count + top 5 domains) for a
  /// profile's cookie store. Reads from a snapshot view of the SQLite file
  /// without holding a lock, so this works while the browser is running.
  pub fn read_stats(profile_id: &str) -> Result<CookieStats, String> {
    let profile_manager = ProfileManager::instance();
    let profiles_dir = profile_manager.get_profiles_dir();
    let profiles = profile_manager.list_profiles().map_err(|e| {
      serde_json::json!({
        "code": "COOKIE_DB_UNAVAILABLE",
        "params": { "detail": e.to_string() }
      })
      .to_string()
    })?;

    let profile = profiles
      .iter()
      .find(|p| p.id.to_string() == profile_id)
      .ok_or_else(|| serde_json::json!({ "code": "PROFILE_NOT_FOUND" }).to_string())?;

    // A profile that has never run has no cookie store yet, which is no
    // cookies rather than a failure. A protected profile's store is sealed,
    // so its absence there says nothing.
    if matches!(profile.browser.as_str(), "wayfern" | "fury")
      && !profile.password_protected
      && !Self::wayfern_cookie_path(&profile.get_profile_data_path(&profiles_dir)).exists()
    {
      return Ok(CookieStats {
        profile_id: profile_id.to_string(),
        browser_type: profile.browser.clone(),
        total_count: 0,
        domains: Vec::new(),
      });
    }

    if profile.browser == "camoufox" {
      let cookies = Self::read_camoufox_cookies(profile, &profiles_dir)
        .map_err(|e| crate::backend_error_with_detail("COOKIE_DB_UNAVAILABLE", e))?;
      return Ok(CookieStats {
        profile_id: profile_id.to_string(),
        browser_type: profile.browser.clone(),
        total_count: cookies.len(),
        domains: Self::domain_counts(&cookies),
      });
    }

    let db_path = Self::get_cookie_db_path(profile, &profiles_dir).map_err(|e| {
      serde_json::json!({
        "code": "COOKIE_DB_UNAVAILABLE",
        "params": { "detail": e }
      })
      .to_string()
    })?;

    let conn = Self::open_cookie_db_readonly(&db_path)?;

    let (count_sql, domain_sql) = match profile.browser.as_str() {
      "camoufox" => (
        "SELECT COUNT(*) FROM moz_cookies",
        "SELECT host, COUNT(*) FROM moz_cookies GROUP BY host ORDER BY COUNT(*) DESC, host ASC",
      ),
      "wayfern" | "fury" => (
        "SELECT COUNT(*) FROM cookies",
        "SELECT host_key, COUNT(*) FROM cookies GROUP BY host_key ORDER BY COUNT(*) DESC, host_key ASC",
      ),
      _ => {
        return Err(
          serde_json::json!({
            "code": "COOKIE_DB_UNAVAILABLE",
            "params": { "detail": format!("unsupported browser: {}", profile.browser) }
          })
          .to_string(),
        )
      }
    };

    let total_count: usize = conn
      .query_row(count_sql, [], |row| row.get::<_, i64>(0))
      .map_err(|e| {
        serde_json::json!({
          "code": "COOKIE_DB_UNAVAILABLE",
          "params": { "detail": e.to_string() }
        })
        .to_string()
      })? as usize;

    let mut stmt = conn.prepare(domain_sql).map_err(|e| {
      serde_json::json!({
        "code": "COOKIE_DB_UNAVAILABLE",
        "params": { "detail": e.to_string() }
      })
      .to_string()
    })?;
    let domains: Vec<DomainCount> = stmt
      .query_map([], |row| {
        Ok(DomainCount {
          domain: row.get::<_, String>(0)?,
          count: row.get::<_, i64>(1)? as usize,
        })
      })
      .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
      .map_err(|e| {
        serde_json::json!({
          "code": "COOKIE_DB_UNAVAILABLE",
          "params": { "detail": e.to_string() }
        })
        .to_string()
      })?;

    Ok(CookieStats {
      profile_id: profile_id.to_string(),
      browser_type: profile.browser.clone(),
      total_count,
      domains,
    })
  }

  /// Public API: Copy cookies between profiles
  pub async fn copy_cookies(
    app_handle: &AppHandle,
    request: CookieCopyRequest,
  ) -> Result<Vec<CookieCopyResult>, String> {
    let profile_manager = ProfileManager::instance();
    let profiles_dir = profile_manager.get_profiles_dir();
    let profiles = profile_manager
      .list_profiles()
      .map_err(|e| format!("Failed to list profiles: {e}"))?;

    let source = profiles
      .iter()
      .find(|p| p.id.to_string() == request.source_profile_id)
      .ok_or_else(|| format!("Source profile not found: {}", request.source_profile_id))?;

    let all_cookies = match source.browser.as_str() {
      "camoufox" => Self::read_camoufox_cookies(source, &profiles_dir)?,
      "wayfern" | "fury" => {
        let source_db_path = Self::get_cookie_db_path(source, &profiles_dir)?;
        let key = Self::get_chrome_encryption_key(source, &profiles_dir);
        Self::read_chrome_cookies(&source_db_path, key.as_ref())?
      }
      _ => return Err(format!("Unsupported browser type: {}", source.browser)),
    };

    let cookies_to_copy: Vec<UnifiedCookie> = if request.selected_cookies.is_empty() {
      all_cookies
    } else {
      all_cookies
        .into_iter()
        .filter(|c| {
          request.selected_cookies.iter().any(|s| {
            if s.name.is_empty() {
              c.domain == s.domain
            } else {
              c.domain == s.domain
                && c.name == s.name
                && s.path.as_ref().is_none_or(|path| *path == c.path)
            }
          })
        })
        .collect()
    };

    let mut results = Vec::new();

    for target_id in &request.target_profile_ids {
      let target = match profiles.iter().find(|p| p.id.to_string() == *target_id) {
        Some(p) => p,
        None => {
          results.push(CookieCopyResult {
            target_profile_id: target_id.clone(),
            cookies_copied: 0,
            cookies_replaced: 0,
            errors: vec![format!("Profile not found: {target_id}")],
          });
          continue;
        }
      };

      if let Some(blocker) = Self::paste_blocker(app_handle, target).await {
        results.push(CookieCopyResult {
          target_profile_id: target_id.clone(),
          cookies_copied: 0,
          cookies_replaced: 0,
          errors: vec![blocker],
        });
        continue;
      }

      if !matches!(target.browser.as_str(), "camoufox" | "wayfern" | "fury") {
        results.push(CookieCopyResult {
          target_profile_id: target_id.clone(),
          cookies_copied: 0,
          cookies_replaced: 0,
          errors: vec![format!("Unsupported browser: {}", target.browser)],
        });
        continue;
      }
      // A profile that never launched has no cookie store yet. It is made
      // after the pull, so it never stands in for the synced copy.
      let write_result = crate::team_lock::while_editing(target, || async {
        let target_db_path = Self::ensure_cookie_db_path(target, &profiles_dir)?;
        if target.browser == "camoufox" {
          Self::write_firefox_cookies_with_mode(
            &target_db_path,
            &cookies_to_copy,
            CookieWriteMode::Merge,
          )
        } else {
          Self::write_chrome_cookies(&target_db_path, &cookies_to_copy, CookieWriteMode::Merge)
        }
      })
      .await;

      match write_result {
        Ok(counts) => {
          results.push(CookieCopyResult {
            target_profile_id: target_id.clone(),
            cookies_copied: counts.added,
            cookies_replaced: counts.overwritten,
            errors: vec![],
          });
        }
        Err(e) => {
          results.push(CookieCopyResult {
            target_profile_id: target_id.clone(),
            cookies_copied: 0,
            cookies_replaced: 0,
            errors: vec![e],
          });
        }
      }
    }

    Ok(results)
  }

  /// Format cookies as Netscape TXT
  ///
  /// http-only cookies carry the `#HttpOnly_` host prefix curl and the
  /// cookies.txt extensions use. The plain format has no field for the flag, so
  /// without the prefix an export of a login cookie re-imports as a cookie any
  /// page script can read.
  pub fn format_netscape_cookies(cookies: &[UnifiedCookie]) -> String {
    let mut lines = Vec::new();
    lines.push("# Netscape HTTP Cookie File".to_string());
    for cookie in cookies {
      let flag = if cookie.domain.starts_with('.') {
        "TRUE"
      } else {
        "FALSE"
      };
      let secure = if cookie.is_secure { "TRUE" } else { "FALSE" };
      let host = if cookie.is_http_only {
        format!("#HttpOnly_{}", cookie.domain)
      } else {
        cookie.domain.clone()
      };
      lines.push(format!(
        "{}\t{}\t{}\t{}\t{}\t{}\t{}",
        host, flag, cookie.path, secure, cookie.expires, cookie.name, cookie.value
      ));
    }
    lines.join("\n")
  }

  /// Format cookies as JSON
  pub fn format_json_cookies(cookies: &[UnifiedCookie]) -> String {
    let arr: Vec<Value> = cookies
      .iter()
      .map(|c| {
        // -1 is Chromium's "unspecified", which is what every cookie that never
        // carried a SameSite attribute stores. Exporting it as
        // "no_restriction" turned it into an explicit SameSite=None on the way
        // back in, and Chromium refuses to send those unless they are also
        // Secure — so a re-imported login simply stopped being sent.
        let same_site_str = match c.same_site {
          0 => "no_restriction",
          1 => "lax",
          2 => "strict",
          _ => "unspecified",
        };
        serde_json::json!({
          "name": c.name,
          "value": c.value,
          "domain": c.domain,
          "path": c.path,
          "secure": c.is_secure,
          "httpOnly": c.is_http_only,
          "sameSite": same_site_str,
          "expirationDate": c.expires,
          "session": c.expires == 0,
          "hostOnly": !c.domain.starts_with('.'),
        })
      })
      .collect();
    serde_json::to_string_pretty(&arr).unwrap_or_else(|_| "[]".to_string())
  }

  /// The profile a cookie write targets, or the code saying it does not exist.
  fn paste_target(profile_id: &str) -> Result<BrowserProfile, String> {
    ProfileManager::instance()
      .list_profiles()
      .map_err(|e| crate::backend_error_with_detail("COOKIE_DB_UNAVAILABLE", e))?
      .into_iter()
      .find(|p| p.id.to_string() == profile_id)
      .ok_or_else(|| crate::backend_error("PROFILE_NOT_FOUND"))
  }

  /// Why writing cookies into this profile would be refused right now, as the
  /// `{"code":…}` string the frontend translates. `None` means go ahead.
  pub(crate) async fn paste_blocker(
    app_handle: &AppHandle,
    profile: &BrowserProfile,
  ) -> Option<String> {
    let is_running = ProfileManager::instance()
      .check_browser_status(app_handle.clone(), profile)
      .await
      .unwrap_or(false);
    if is_running {
      return Some(crate::backend_error("COOKIE_IMPORT_BROWSER_RUNNING"));
    }
    Self::stopped_paste_blocker(profile)
  }

  /// `paste_blocker` for a profile known to be stopped.
  pub(crate) fn stopped_paste_blocker(profile: &BrowserProfile) -> Option<String> {
    // The profile directory on disk is ciphertext while locked; a plaintext
    // SQLite write into it is not a cookie, it is corruption.
    if profile.password_protected {
      return Some(crate::backend_error("COOKIE_IMPORT_PROFILE_PROTECTED"));
    }
    // A remote session owns this profile until its work has been pulled back.
    // Writing locally makes every local mtime newer, so the next sync uploads
    // the pre-session copy and deletes the session's cookies. See
    // `remote_handoff`.
    if crate::remote_handoff::state_for(&profile.id.to_string()).is_some() {
      return Some(crate::backend_error("COOKIE_IMPORT_REMOTE_SESSION"));
    }
    None
  }

  /// Whether a successful import into this profile would be wiped on browser
  /// exit. Mirrors the condition `browser_runner` actually applies, which lets
  /// ephemeral and password-protected profiles take their own paths first.
  fn clears_cookies_on_close(profile: &BrowserProfile) -> bool {
    profile.clear_on_close && !profile.ephemeral && !profile.password_protected
  }

  /// Public API: describe a pasted blob without writing anything.
  pub async fn analyze_paste(
    app_handle: &AppHandle,
    profile_id: &str,
    content: &str,
    site: Option<&str>,
  ) -> Result<CookiePasteAnalysis, String> {
    let profile = Self::paste_target(profile_id)?;
    let parsed = crate::cookie_paste::parse_paste(content, site);
    let blocked_by = Self::paste_blocker(app_handle, &profile).await;

    // Counted over every accepted cookie, so this is the number of rows the
    // sites in the paste currently hold — the ceiling on what replace mode
    // removes, whatever the caller later decides about expired cookies.
    let replace_delete_count = if parsed.cookies.is_empty() {
      Some(0)
    } else {
      Self::get_cookie_db_path(&profile, &ProfileManager::instance().get_profiles_dir())
        .ok()
        .and_then(|db_path| Self::count_replaceable_rows(&db_path, &parsed.cookies).ok())
    };

    Ok(CookiePasteAnalysis {
      format: parsed.format,
      cookies: parsed
        .cookies
        .iter()
        .map(PastedCookiePreview::from)
        .collect(),
      issues: parsed.issues,
      site_required: parsed.site_required,
      expired_count: parsed.expired_count,
      replace_delete_count,
      clears_on_close: Self::clears_cookies_on_close(&profile),
      blocked_by,
    })
  }

  /// Public API: write a pasted blob into a profile's cookie store.
  pub async fn import_paste(
    app_handle: &AppHandle,
    profile_id: &str,
    content: &str,
    site: Option<&str>,
    mode: CookieWriteMode,
    include_expired: bool,
  ) -> Result<CookiePasteImportResult, String> {
    let mut cleared = BTreeSet::new();
    Self::import_paste_after(
      app_handle,
      profile_id,
      content,
      site,
      mode,
      include_expired,
      &mut cleared,
    )
    .await
  }

  /// `import_paste` for one of several files going into a profile. `cleared`
  /// holds the hosts the files before it cleared, so in replace mode a site is
  /// cleared once and what those files brought stays; it grows only once this
  /// file is written.
  pub(crate) async fn import_paste_after(
    app_handle: &AppHandle,
    profile_id: &str,
    content: &str,
    site: Option<&str>,
    mode: CookieWriteMode,
    include_expired: bool,
    cleared: &mut BTreeSet<String>,
  ) -> Result<CookiePasteImportResult, String> {
    let profile = Self::paste_target(profile_id)?;
    if let Some(blocker) = Self::paste_blocker(app_handle, &profile).await {
      return Err(blocker);
    }
    Self::write_parsed(&profile, content, site, mode, include_expired, cleared).await
  }

  /// The write of [`Self::import_paste`] for a profile the caller knows to be
  /// closed, such as one it has just made.
  pub(crate) async fn import_paste_into(
    profile: &BrowserProfile,
    content: &str,
    site: Option<&str>,
    mode: CookieWriteMode,
    include_expired: bool,
  ) -> Result<CookiePasteImportResult, String> {
    let mut cleared = BTreeSet::new();
    Self::write_parsed(profile, content, site, mode, include_expired, &mut cleared).await
  }

  async fn write_parsed(
    profile: &BrowserProfile,
    content: &str,
    site: Option<&str>,
    mode: CookieWriteMode,
    include_expired: bool,
    cleared: &mut BTreeSet<String>,
  ) -> Result<CookiePasteImportResult, String> {
    let parsed = crate::cookie_paste::parse_paste(content, site);
    if parsed.cookies.is_empty() {
      return Err(crate::backend_error("COOKIE_IMPORT_NO_COOKIES"));
    }

    let now = Self::now_secs();
    let total = parsed.cookies.len();
    let to_write: Vec<UnifiedCookie> = if include_expired {
      parsed.cookies
    } else {
      parsed
        .cookies
        .into_iter()
        .filter(|c| c.expires == 0 || c.expires > now)
        .collect()
    };
    let skipped = total - to_write.len();

    let clear = Self::hosts_to_clear(&to_write, mode, cleared);
    let counts =
      crate::team_lock::while_editing(profile, || Self::write_paste(profile, &to_write, &clear))
        .await?;
    cleared.extend(clear);

    Ok(CookiePasteImportResult {
      added: counts.added,
      overwritten: counts.overwritten,
      deleted: counts.deleted,
      skipped,
      issues: parsed.issues,
    })
  }

  /// The SQLite half of a paste write, off the async runtime.
  ///
  /// `check_browser_status` is async and every caller must await it before
  /// getting here; only this synchronous tail belongs on a blocking thread.
  /// Classify a SQLite write failure. A browser holding the database is a
  /// locked store, not a missing one: telling the person to close the browser
  /// is actionable, while "cookie storage unavailable" is not.
  fn write_paste_error(profile_id: &str, error: impl std::fmt::Display) -> String {
    let detail = error.to_string();
    let lower = detail.to_lowercase();
    let code = if lower.contains("locked") || lower.contains("busy") {
      "COOKIE_DB_LOCKED"
    } else {
      "COOKIE_DB_UNAVAILABLE"
    };
    log::warn!("Cookie write failed profile={profile_id} err=\"{detail}\"");
    crate::backend_error_with_detail(code, detail)
  }

  async fn write_paste(
    profile: &BrowserProfile,
    cookies: &[UnifiedCookie],
    clear: &[String],
  ) -> Result<CookieWriteCounts, String> {
    let is_camoufox = match profile.browser.as_str() {
      "wayfern" | "fury" => false,
      "camoufox" => true,
      _ => {
        return Err(crate::backend_error_with_detail(
          "COOKIE_DB_UNAVAILABLE",
          format!("unsupported browser: {}", profile.browser),
        ))
      }
    };

    // A profile that has never launched has no Cookies file yet.
    let db_path =
      Self::ensure_cookie_db_path(profile, &ProfileManager::instance().get_profiles_dir())
        .map_err(|e| Self::write_paste_error(&profile.id.to_string(), e))?;
    let owned: Vec<UnifiedCookie> = cookies.to_vec();
    let clear = clear.to_vec();

    tokio::task::spawn_blocking(move || {
      if is_camoufox {
        Self::write_firefox_cookies_clearing(&db_path, &owned, &clear)
      } else {
        Self::write_chrome_cookies_clearing(&db_path, &owned, &clear)
      }
    })
    .await
    .map_err(|e| Self::write_paste_error(&profile.id.to_string(), e))?
    .map_err(|e| Self::write_paste_error(&profile.id.to_string(), e))
  }

  fn now_secs() -> i64 {
    std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .map(|d| d.as_secs() as i64)
      .unwrap_or(0)
  }

  /// Public API: Import cookies from a file's contents, with auto-detection.
  ///
  /// The paste parser backs this too, so a `cookies.txt` dragged into the
  /// dialog and one pasted into the textarea are read by the same code.
  pub async fn import_cookies(
    app_handle: &AppHandle,
    profile_id: &str,
    content: &str,
  ) -> Result<CookieImportResult, String> {
    let result = Self::import_paste(
      app_handle,
      profile_id,
      content,
      None,
      CookieWriteMode::Merge,
      true,
    )
    .await?;

    Ok(CookieImportResult {
      cookies_imported: result.added,
      cookies_replaced: result.overwritten,
      // The file dialog has no room for a per-line report, so it gets the codes
      // of the things that went wrong and nothing else.
      errors: result
        .issues
        .into_iter()
        .filter(|i| !matches!(i.severity, crate::cookie_paste::IssueSeverity::Info))
        .map(|i| match i.source {
          Some(source) => format!("{source}: {}", i.code),
          None => i.code,
        })
        .collect(),
    })
  }

  /// Public API: Export cookies from a profile in the specified format
  pub fn export_cookies(profile_id: &str, format: &str) -> Result<String, String> {
    let result = Self::read_cookies(profile_id)?;
    let all_cookies: Vec<UnifiedCookie> =
      result.domains.into_iter().flat_map(|d| d.cookies).collect();

    match format {
      "json" => Ok(Self::format_json_cookies(&all_cookies)),
      "netscape" => Ok(Self::format_netscape_cookies(&all_cookies)),
      _ => Err(format!("Unsupported export format: {format}")),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  #[serial_test::serial]
  fn a_profile_that_never_ran_has_no_cookies_rather_than_an_error() {
    let data = tempfile::TempDir::new().unwrap();
    let _guard = crate::app_dirs::set_test_data_dir(data.path().to_path_buf());
    let profile = BrowserProfile {
      id: uuid::Uuid::new_v4(),
      name: "never ran".to_string(),
      browser: "wayfern".to_string(),
      ..Default::default()
    };
    ProfileManager::instance().save_profile(&profile).unwrap();

    let stats = CookieManager::read_stats(&profile.id.to_string()).unwrap();
    assert_eq!(stats.total_count, 0);
    assert!(stats.domains.is_empty());

    let sealed = BrowserProfile {
      id: uuid::Uuid::new_v4(),
      password_protected: true,
      ..profile
    };
    ProfileManager::instance().save_profile(&sealed).unwrap();
    assert!(CookieManager::read_stats(&sealed.id.to_string()).is_err());

    let read = CookieManager::read_cookies(&stats.profile_id).unwrap();
    assert_eq!(read.total_count, 0);
    let gone = |change: fn(&mut BrowserProfile)| {
      let mut other = BrowserProfile {
        id: uuid::Uuid::new_v4(),
        name: "has cookies somewhere".to_string(),
        browser: "fury".to_string(),
        ..Default::default()
      };
      change(&mut other);
      ProfileManager::instance().save_profile(&other).unwrap();
      CookieManager::read_cookies(&other.id.to_string()).is_err()
    };
    assert!(gone(|p| p.password_protected = true));
    assert!(gone(|p| p.last_launch = Some(1)));
    let elsewhere = |p: &mut BrowserProfile| {
      let here = crate::profile::types::get_host_os();
      let other = if here == "macos" { "windows" } else { "macos" };
      p.host_os = Some(other.to_string());
    };
    assert!(gone(elsewhere));
  }

  // Known-answer vectors, sealed outside this code base from the plaintext
  // SHA-256(SYNTHETIC_COOKIE_HOST) || SYNTHETIC_COOKIE_VALUE. They hold for
  // every host: the key file's format and the record's tag choose the cipher.
  const SYNTHETIC_COOKIE_HOST: &str = ".example.test";
  const SYNTHETIC_COOKIE_VALUE: &str = "synthetic-cookie-value";
  /// A password key file, the format Chromium uses on macOS and Linux.
  const SYNTHETIC_OS_CRYPT_PASSWORD: &[u8] = b"donut-synthetic-cookie-key";
  /// A raw 32-byte key file (0x40..0x5f), the format Chromium uses on Windows.
  const SYNTHETIC_OS_CRYPT_RAW_KEY_HEX: &str =
    "404142434445464748494a4b4c4d4e4f505152535455565758595a5b5c5d5e5f";
  /// `v10`, password file: AES-128-CBC, PBKDF2(password, "saltysalt", 1003).
  const SYNTHETIC_ENCRYPTED_COOKIE_HEX: &str = "763130d83b9fd3e6d1b1c793769f55251f5e9d1193be72c0c08ea32e2cf068a85d9d0b97d8b2e6deca93a2b3c290e98e1a851f83d5566f9aa9314befe56dc6bdbd423d";
  /// `v10`, raw key file: AES-256-GCM, nonce 0xa0..0xab, then ciphertext and tag.
  const V10_RAW_KEY_GCM_HEX: &str = "763130a0a1a2a3a4a5a6a7a8a9aaab80ca93cabb34c5dd58110a3d46900c1fa9ecd0d2de71d7b20447d42094e312b029ee1c37a83550c88b77cbf131874eaccf3a660a9e9c574aba285fd5136dc8dfcc4f4cf4f000";
  /// `v10`, raw key file: AES-128-CBC, PBKDF2(the 32 bytes, "saltysalt", 1003).
  const V10_RAW_KEY_CBC_HEX: &str = "7631301293fcc3514b2f9f809661394660f53164bc85085480268bb96eeff8ec82f45cbf38e0cc19bc44626a36381cd719fc7714a818351bfe922cd2283c9cb5e6a267";
  /// `v11`, password file: AES-128-CBC, PBKDF2(password, "saltysalt", 1).
  const V11_PASSWORD_HEX: &str = "76313134ac798d9e3721442b1ff0eeaf137cbaa12cbf87938b967e5f63791f03bd1928007773702a89a8f4a53145d1ea1814815f2ab922cd4e1dbe341cd327af6cd02f";
  /// `v11`, raw key file: AES-128-CBC, PBKDF2(the 32 bytes, "saltysalt", 1).
  const V11_RAW_KEY_HEX: &str = "763131d909f5941863272d931e7186ee58d7f87864945cf01dbb4f55b379e6c0fb56e0033d63bbf2bb96bf36168e8a1b7211c6916b205b5b0974d02e93e92444fc9ab7";
  /// `v10` sealed with PBKDF2("", "saltysalt", 1).
  const V10_EMPTY_FALLBACK_HEX: &str = "763130e8da432f0721b44064bf87de3cb1eba14d33853aeb85ca13e60bbe64565cc4c776b3bf2bea6268b199fd7038864f0e156a09f00ebb80bb68ed0db71d217ceac3";
  /// `v10` sealed with PBKDF2("peanuts", "saltysalt", 1).
  const V10_PEANUTS_FALLBACK_HEX: &str = "76313059f2bdd15dd07447497282fada0e1febf791a1cfea589774156a60a2dc399ec0171af1de360e7f35019c4e9ac34477b265d5eb9758a95daca408325f9e80e2d0";
  /// `v11` sealed with PBKDF2("peanuts", "saltysalt", 1).
  const V11_PEANUTS_FALLBACK_HEX: &str = "76313159f2bdd15dd07447497282fada0e1febf791a1cfea589774156a60a2dc399ec0171af1de360e7f35019c4e9ac34477b265d5eb9758a95daca408325f9e80e2d0";
  /// `v10`, password file, a pre-M100 record without the host hash.
  const V10_PASSWORD_NO_HOST_HASH_HEX: &str =
    "763130a90053a1148568ad32692552b4016aeca1e381f70defa7f8ca833dcb9d29ed5b";

  fn unhex(hex: &str) -> Vec<u8> {
    (0..hex.len())
      .step_by(2)
      .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
      .collect()
  }

  fn synthetic_encrypted_cookie() -> Vec<u8> {
    unhex(SYNTHETIC_ENCRYPTED_COOKIE_HEX)
  }

  fn password_key() -> chrome_decrypt::EncryptionKey {
    chrome_decrypt::EncryptionKey::from_contents(SYNTHETIC_OS_CRYPT_PASSWORD.to_vec()).unwrap()
  }

  fn raw_key() -> chrome_decrypt::EncryptionKey {
    chrome_decrypt::EncryptionKey::from_contents(unhex(SYNTHETIC_OS_CRYPT_RAW_KEY_HEX)).unwrap()
  }

  fn open(hex: &str, key: &chrome_decrypt::EncryptionKey) -> Option<String> {
    chrome_decrypt::decrypt(&unhex(hex), SYNTHETIC_COOKIE_HOST, key)
  }

  // Sealed outside this code base with the key of Chromium's mock keychain,
  // PBKDF2("mock_password", "saltysalt", 1003), which Fury runs with on macOS.
  const MOCK_KEYCHAIN_HEX: &str = "763130e7e9f564a2f58ef8dfa0b0dfd1b2bdffae02e276eb86576b7de5f2bb1e1c1c65ff004d047bfb4564ccab90fd058a70aa677cd7e11c7cf021ad95f4826c79865f";
  /// The same key sealing an empty value.
  const MOCK_KEYCHAIN_EMPTY_HEX: &str = "763130e7e9f564a2f58ef8dfa0b0dfd1b2bdffae02e276eb86576b7de5f2bb1e1c1c65633b750930a9650cea642a31e59c95d9";

  /// A saved profile of `browser` whose cookie store holds these sealed rows,
  /// as the browser itself would have written them. No `os_crypt_key` file.
  fn profile_with_sealed_cookies(browser: &str, rows: &[(&str, &str)]) -> BrowserProfile {
    let profile = BrowserProfile {
      id: uuid::Uuid::new_v4(),
      name: "sealed cookies".to_string(),
      browser: browser.to_string(),
      ..Default::default()
    };
    let manager = ProfileManager::instance();
    manager.save_profile(&profile).unwrap();
    let db_path = CookieManager::wayfern_cookie_path(
      &profile.get_profile_data_path(&manager.get_profiles_dir()),
    );
    CookieManager::create_empty_chrome_cookies_db(&db_path).unwrap();
    let conn = Connection::open(&db_path).unwrap();
    for (name, hex) in rows {
      conn
        .execute(
          "INSERT INTO cookies (creation_utc, host_key, top_frame_site_key, name, value,
             encrypted_value, path, expires_utc, is_secure, is_httponly, last_access_utc)
           VALUES (0, ?1, '', ?2, '', ?3, '/', 0, 1, 1, 0)",
          params![SYNTHETIC_COOKIE_HOST, name, unhex(hex)],
        )
        .unwrap();
    }
    profile
  }

  #[cfg(target_os = "macos")]
  #[test]
  #[serial_test::serial]
  fn a_fury_profile_reads_the_cookies_its_browser_sealed() {
    let data = tempfile::TempDir::new().unwrap();
    let _guard = crate::app_dirs::set_test_data_dir(data.path().to_path_buf());
    let profile = profile_with_sealed_cookies(
      "fury",
      &[
        ("sid", MOCK_KEYCHAIN_HEX),
        ("blank", MOCK_KEYCHAIN_EMPTY_HEX),
      ],
    );

    let read = CookieManager::read_cookies(&profile.id.to_string()).unwrap();

    let mut values: Vec<(String, String)> = read
      .domains
      .into_iter()
      .flat_map(|domain| domain.cookies)
      .map(|cookie| (cookie.name, cookie.value))
      .collect();
    values.sort();
    assert_eq!(
      values,
      [
        ("blank".to_string(), String::new()),
        ("sid".to_string(), SYNTHETIC_COOKIE_VALUE.to_string()),
      ]
    );
  }

  #[test]
  #[serial_test::serial]
  fn a_cookie_that_cannot_be_decrypted_fails_the_read_instead_of_reading_empty() {
    let data = tempfile::TempDir::new().unwrap();
    let _guard = crate::app_dirs::set_test_data_dir(data.path().to_path_buf());
    let profile =
      profile_with_sealed_cookies("wayfern", &[("sid", SYNTHETIC_ENCRYPTED_COOKIE_HEX)]);

    let error = CookieManager::export_cookies(&profile.id.to_string(), "json").unwrap_err();

    let error: Value = serde_json::from_str(&error).unwrap();
    assert_eq!(error["code"], "COOKIE_DECRYPT_FAILED");
    assert_eq!(error["params"]["count"], "1");
  }

  // Chromium's version 24 migration writes the value it seals as TEXT.
  #[test]
  fn a_sealed_value_stored_as_text_reads_like_a_blob() {
    let dir = tempfile::TempDir::new().unwrap();
    let db_path = dir.path().join("Cookies");
    CookieManager::create_empty_chrome_cookies_db(&db_path).unwrap();
    Connection::open(&db_path)
      .unwrap()
      .execute(
        "INSERT INTO cookies (creation_utc, host_key, top_frame_site_key, name, value,
           encrypted_value, path, expires_utc, is_secure, is_httponly, last_access_utc)
         VALUES (0, ?1, '', 'sid', '', CAST(?2 AS TEXT), '/', 0, 1, 1, 0)",
        params![SYNTHETIC_COOKIE_HOST, synthetic_encrypted_cookie()],
      )
      .unwrap();

    let read = CookieManager::read_chrome_cookies(&db_path, Some(&password_key())).unwrap();

    assert_eq!(read[0].value, SYNTHETIC_COOKIE_VALUE);
  }

  /// `v10`, password file, a value that is not UTF-8 (ff fe 41).
  const V10_NOT_TEXT_HEX: &str = "763130d83b9fd3e6d1b1c793769f55251f5e9d1193be72c0c08ea32e2cf068a85d9d0b69549b15462b03f518c40f27af6f07c2";

  // Chromium keeps such values and never drops the row, so it must not take
  // every other cookie of the profile down with it.
  #[test]
  fn a_value_that_is_not_text_is_left_out_and_the_rest_still_read() {
    let dir = tempfile::TempDir::new().unwrap();
    let db_path = dir.path().join("Cookies");
    CookieManager::create_empty_chrome_cookies_db(&db_path).unwrap();
    let conn = Connection::open(&db_path).unwrap();
    for (name, hex) in [
      ("binary", V10_NOT_TEXT_HEX),
      ("sid", SYNTHETIC_ENCRYPTED_COOKIE_HEX),
    ] {
      conn
        .execute(
          "INSERT INTO cookies (creation_utc, host_key, top_frame_site_key, name, value,
             encrypted_value, path, expires_utc, is_secure, is_httponly, last_access_utc)
           VALUES (0, ?1, '', ?2, '', ?3, '/', 0, 1, 1, 0)",
          params![SYNTHETIC_COOKIE_HOST, name, unhex(hex)],
        )
        .unwrap();
    }

    let read = CookieManager::read_chrome_cookies(&db_path, Some(&password_key())).unwrap();

    let names: Vec<&str> = read.iter().map(|cookie| cookie.name.as_str()).collect();
    assert_eq!(names, ["sid"]);
  }

  #[test]
  fn test_format_netscape_cookies() {
    let cookies = vec![UnifiedCookie {
      name: "sid".to_string(),
      value: "abc".to_string(),
      domain: ".example.com".to_string(),
      path: "/".to_string(),
      expires: 1700000000,
      is_secure: true,
      is_http_only: false,
      same_site: 0,
      creation_time: 0,
      last_accessed: 0,
    }];
    let output = CookieManager::format_netscape_cookies(&cookies);
    assert!(output.contains("# Netscape HTTP Cookie File"));
    assert!(output.contains(".example.com\tTRUE\t/\tTRUE\t1700000000\tsid\tabc"));
  }

  #[test]
  fn test_format_netscape_cookies_marks_http_only() {
    let cookies = vec![UnifiedCookie {
      name: "sid".to_string(),
      value: "abc".to_string(),
      domain: ".example.com".to_string(),
      path: "/".to_string(),
      expires: 1700000000,
      is_secure: true,
      is_http_only: true,
      same_site: -1,
      creation_time: 0,
      last_accessed: 0,
    }];
    let output = CookieManager::format_netscape_cookies(&cookies);
    assert!(output.contains("#HttpOnly_.example.com\tTRUE\t/\tTRUE\t1700000000\tsid\tabc"));

    let parsed = crate::cookie_paste::parse_paste(&output, None);
    assert_eq!(parsed.cookies.len(), 1);
    assert_eq!(parsed.cookies[0].domain, ".example.com");
    assert!(parsed.cookies[0].is_http_only);
  }

  #[test]
  fn test_format_json_cookies() {
    let cookies = vec![UnifiedCookie {
      name: "sid".to_string(),
      value: "abc".to_string(),
      domain: ".example.com".to_string(),
      path: "/".to_string(),
      expires: 1700000000,
      is_secure: true,
      is_http_only: true,
      same_site: 1,
      creation_time: 0,
      last_accessed: 0,
    }];
    let output = CookieManager::format_json_cookies(&cookies);
    let parsed: Vec<Value> = serde_json::from_str(&output).unwrap();
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0]["name"], "sid");
    assert_eq!(parsed[0]["sameSite"], "lax");
    assert_eq!(parsed[0]["session"], false);
    assert_eq!(parsed[0]["hostOnly"], false);
  }

  #[test]
  fn test_netscape_roundtrip() {
    let cookies = vec![
      UnifiedCookie {
        name: "a".to_string(),
        value: "1".to_string(),
        domain: ".d.com".to_string(),
        path: "/".to_string(),
        expires: 1700000000,
        is_secure: true,
        is_http_only: false,
        same_site: 0,
        creation_time: 0,
        last_accessed: 0,
      },
      UnifiedCookie {
        name: "b".to_string(),
        value: "2".to_string(),
        domain: "d.com".to_string(),
        path: "/p".to_string(),
        expires: 0,
        is_secure: false,
        is_http_only: false,
        same_site: 0,
        creation_time: 0,
        last_accessed: 0,
      },
    ];
    let formatted = CookieManager::format_netscape_cookies(&cookies);
    let parsed = crate::cookie_paste::parse_paste(&formatted, None).cookies;
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].name, "a");
    assert_eq!(parsed[0].domain, ".d.com");
    assert!(parsed[0].is_secure);
    assert_eq!(parsed[1].name, "b");
    assert_eq!(parsed[1].domain, "d.com");
  }

  #[test]
  fn test_json_roundtrip() {
    let cookies = vec![UnifiedCookie {
      name: "tok".to_string(),
      value: "xyz".to_string(),
      domain: ".site.org".to_string(),
      path: "/app".to_string(),
      expires: 1700000000,
      is_secure: false,
      is_http_only: true,
      same_site: 2,
      creation_time: 0,
      last_accessed: 0,
    }];
    let formatted = CookieManager::format_json_cookies(&cookies);
    let parsed = crate::cookie_paste::parse_paste(&formatted, None).cookies;
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].name, "tok");
    assert_eq!(parsed[0].domain, ".site.org");
    assert_eq!(parsed[0].path, "/app");
    assert!(!parsed[0].is_secure);
    assert!(parsed[0].is_http_only);
    assert_eq!(parsed[0].same_site, 2);
    assert_eq!(parsed[0].expires, 1700000000);
  }

  /// Every Netscape import now lands as -1 (unspecified), which used to export
  /// as "no_restriction" and come back as an explicit SameSite=None — a cookie
  /// Chromium then refuses to send unless it is also Secure.
  #[test]
  fn test_json_roundtrip_preserves_unspecified_same_site() {
    let cookies = vec![UnifiedCookie {
      name: "sid".to_string(),
      value: "v".to_string(),
      domain: ".site.org".to_string(),
      path: "/".to_string(),
      expires: 1900000000,
      is_secure: false,
      is_http_only: false,
      same_site: -1,
      creation_time: 0,
      last_accessed: 0,
    }];
    let formatted = CookieManager::format_json_cookies(&cookies);
    assert_eq!(
      serde_json::from_str::<Vec<Value>>(&formatted).unwrap()[0]["sameSite"],
      "unspecified"
    );

    let parsed = crate::cookie_paste::parse_paste(&formatted, None).cookies;
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].same_site, -1);
  }

  #[test]
  fn test_chrome_time_to_unix() {
    assert_eq!(CookieManager::chrome_time_to_unix(0), 0);
    let chrome_time: i64 = (1700000000 + CookieManager::WINDOWS_EPOCH_DIFF) * 1_000_000;
    assert_eq!(CookieManager::chrome_time_to_unix(chrome_time), 1700000000);
  }

  #[test]
  fn test_unix_to_chrome_time() {
    assert_eq!(CookieManager::unix_to_chrome_time(0), 0);
    let expected = (1700000000 + CookieManager::WINDOWS_EPOCH_DIFF) * 1_000_000;
    assert_eq!(CookieManager::unix_to_chrome_time(1700000000), expected);
  }

  #[test]
  fn test_chrome_time_roundtrip() {
    let unix = 1700000000_i64;
    let chrome = CookieManager::unix_to_chrome_time(unix);
    assert_eq!(CookieManager::chrome_time_to_unix(chrome), unix);
  }

  /// Set up a minimal Chrome cookie SQLite schema for testing writes.
  fn create_chrome_cookies_db(path: &Path) {
    let conn = Connection::open(path).unwrap();
    conn
      .execute_batch(
        "CREATE TABLE cookies (
          creation_utc INTEGER NOT NULL,
          host_key TEXT NOT NULL,
          top_frame_site_key TEXT NOT NULL,
          name TEXT NOT NULL,
          value TEXT NOT NULL,
          encrypted_value BLOB NOT NULL DEFAULT '',
          path TEXT NOT NULL,
          expires_utc INTEGER NOT NULL,
          is_secure INTEGER NOT NULL,
          is_httponly INTEGER NOT NULL,
          last_access_utc INTEGER NOT NULL,
          has_expires INTEGER NOT NULL DEFAULT 1,
          is_persistent INTEGER NOT NULL DEFAULT 1,
          priority INTEGER NOT NULL DEFAULT 1,
          samesite INTEGER NOT NULL DEFAULT -1,
          source_scheme INTEGER NOT NULL DEFAULT 0,
          source_port INTEGER NOT NULL DEFAULT -1,
          last_update_utc INTEGER NOT NULL DEFAULT 0,
          source_type INTEGER NOT NULL DEFAULT 0,
          has_cross_site_ancestor INTEGER NOT NULL DEFAULT 0
        );",
      )
      .unwrap();
  }

  /// Set up a minimal Firefox moz_cookies SQLite schema for testing writes.
  fn create_firefox_cookies_db(path: &Path) {
    let conn = Connection::open(path).unwrap();
    conn
      .execute_batch(
        "CREATE TABLE moz_cookies (
          id INTEGER PRIMARY KEY,
          originAttributes TEXT NOT NULL DEFAULT '',
          name TEXT,
          value TEXT,
          host TEXT,
          path TEXT,
          expiry INTEGER,
          lastAccessed INTEGER,
          creationTime INTEGER,
          isSecure INTEGER,
          isHttpOnly INTEGER,
          inBrowserElement INTEGER DEFAULT 0,
          sameSite INTEGER DEFAULT 0,
          rawSameSite INTEGER DEFAULT 0,
          schemeMap INTEGER DEFAULT 0,
          CONSTRAINT moz_uniqueid UNIQUE (name, host, path, originAttributes)
        );",
      )
      .unwrap();
  }

  #[test]
  fn firefox_writes_honor_merge_and_replace_modes() {
    let tmp =
      std::env::temp_dir().join(format!("antidetect_ff_cookie_{}.db", uuid::Uuid::new_v4()));
    create_firefox_cookies_db(&tmp);

    let first = vec![
      cookie(".example.com", "a", "1"),
      cookie(".example.com", "b", "2"),
      cookie(".other.com", "keep", "3"),
    ];
    let counts =
      CookieManager::write_firefox_cookies_with_mode(&tmp, &first, CookieWriteMode::Merge).unwrap();
    assert_eq!(
      (counts.added, counts.overwritten, counts.deleted),
      (3, 0, 0)
    );

    let merged = vec![cookie(".example.com", "a", "updated")];
    let counts =
      CookieManager::write_firefox_cookies_with_mode(&tmp, &merged, CookieWriteMode::Merge)
        .unwrap();
    assert_eq!(
      (counts.added, counts.overwritten, counts.deleted),
      (0, 1, 0)
    );

    let replaced = vec![cookie(".example.com", "c", "4")];
    let counts = CookieManager::write_firefox_cookies_with_mode(
      &tmp,
      &replaced,
      CookieWriteMode::ReplaceMatchingSites,
    )
    .unwrap();
    assert_eq!(
      (counts.added, counts.overwritten, counts.deleted),
      (1, 0, 2)
    );

    let conn = Connection::open(&tmp).unwrap();
    let mut stmt = conn
      .prepare("SELECT host || '|' || name FROM moz_cookies ORDER BY host, name")
      .unwrap();
    let rows: Vec<String> = stmt
      .query_map([], |row| row.get(0))
      .unwrap()
      .collect::<Result<_, _>>()
      .unwrap();
    assert_eq!(rows, vec![".example.com|c", ".other.com|keep"]);
    let _ = std::fs::remove_file(&tmp);
  }

  #[test]
  fn test_write_chrome_cookies_stores_plaintext_values() {
    let tmp = std::env::temp_dir().join(format!("donut_cookie_test_{}.db", uuid::Uuid::new_v4()));
    create_chrome_cookies_db(&tmp);

    let cookies = vec![UnifiedCookie {
      name: "c_user".to_string(),
      value: "100012345".to_string(),
      domain: ".facebook.com".to_string(),
      path: "/".to_string(),
      expires: 1800000000,
      is_secure: true,
      is_http_only: true,
      same_site: 0,
      creation_time: 1700000000,
      last_accessed: 1700000000,
    }];

    let counts =
      CookieManager::write_chrome_cookies(&tmp, &cookies, CookieWriteMode::Merge).unwrap();
    assert_eq!(counts.added, 1);
    assert_eq!(counts.overwritten, 0);

    let conn = Connection::open(&tmp).unwrap();
    let (value, encrypted, has_expires, is_persistent, source_scheme, source_port): (
      String,
      Vec<u8>,
      i32,
      i32,
      i32,
      i32,
    ) = conn
      .query_row(
        "SELECT value, encrypted_value, has_expires, is_persistent, source_scheme, source_port
         FROM cookies WHERE name = ?1",
        params!["c_user"],
        |row| {
          Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
          ))
        },
      )
      .unwrap();

    // Core fix: plaintext in value, empty encrypted_value
    assert_eq!(value, "100012345");
    assert!(encrypted.is_empty());
    // Persistent cookie since expires > 0
    assert_eq!(has_expires, 1);
    assert_eq!(is_persistent, 1);
    // Secure cookie gets HTTPS scheme + port 443
    assert_eq!(source_scheme, 2);
    assert_eq!(source_port, 443);

    let _ = std::fs::remove_file(&tmp);
  }

  #[test]
  fn test_write_chrome_cookies_session_cookie_persisted() {
    let tmp = std::env::temp_dir().join(format!("donut_cookie_test_{}.db", uuid::Uuid::new_v4()));
    create_chrome_cookies_db(&tmp);

    let cookies = vec![UnifiedCookie {
      name: "session".to_string(),
      value: "abc".to_string(),
      domain: ".example.com".to_string(),
      path: "/".to_string(),
      expires: 0, // session cookie
      is_secure: false,
      is_http_only: false,
      same_site: 0,
      creation_time: 1700000000,
      last_accessed: 1700000000,
    }];

    CookieManager::write_chrome_cookies(&tmp, &cookies, CookieWriteMode::Merge).unwrap();

    let conn = Connection::open(&tmp).unwrap();
    let (has_expires, is_persistent, expires_utc, source_scheme, source_port): (
      i32,
      i32,
      i64,
      i32,
      i32,
    ) = conn
      .query_row(
        "SELECT has_expires, is_persistent, expires_utc, source_scheme, source_port
         FROM cookies WHERE name = ?1",
        params!["session"],
        |row| {
          Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
          ))
        },
      )
      .unwrap();

    // Imported session cookies are promoted to persistent with a far-future
    // expiry so an imported login survives relaunch.
    assert_eq!(has_expires, 1);
    assert_eq!(is_persistent, 1);
    // Must be a real future expiry, not 0 (which Chromium reads as 1601-01-01).
    assert!(expires_utc > 0);
    // Non-secure cookie uses HTTP scheme + port 80
    assert_eq!(source_scheme, 1);
    assert_eq!(source_port, 80);

    let _ = std::fs::remove_file(&tmp);
  }

  #[test]
  fn test_write_chrome_cookies_replaces_existing() {
    let tmp = std::env::temp_dir().join(format!("donut_cookie_test_{}.db", uuid::Uuid::new_v4()));
    create_chrome_cookies_db(&tmp);

    let cookie = UnifiedCookie {
      name: "token".to_string(),
      value: "v1".to_string(),
      domain: ".example.com".to_string(),
      path: "/".to_string(),
      expires: 1800000000,
      is_secure: true,
      is_http_only: false,
      same_site: 1,
      creation_time: 1700000000,
      last_accessed: 1700000000,
    };

    let counts = CookieManager::write_chrome_cookies(
      &tmp,
      std::slice::from_ref(&cookie),
      CookieWriteMode::Merge,
    )
    .unwrap();
    assert_eq!(counts.added, 1);

    let mut updated = cookie.clone();
    updated.value = "v2".to_string();
    let counts = CookieManager::write_chrome_cookies(
      &tmp,
      std::slice::from_ref(&updated),
      CookieWriteMode::Merge,
    )
    .unwrap();
    assert_eq!(counts.added, 0);
    assert_eq!(counts.overwritten, 1);

    let conn = Connection::open(&tmp).unwrap();
    let (value, encrypted): (String, Vec<u8>) = conn
      .query_row(
        "SELECT value, encrypted_value FROM cookies WHERE name = ?1",
        params!["token"],
        |row| Ok((row.get(0)?, row.get(1)?)),
      )
      .unwrap();
    assert_eq!(value, "v2");
    assert!(encrypted.is_empty());

    let _ = std::fs::remove_file(&tmp);
  }

  fn cookie(domain: &str, name: &str, value: &str) -> UnifiedCookie {
    UnifiedCookie {
      name: name.to_string(),
      value: value.to_string(),
      domain: domain.to_string(),
      path: "/".to_string(),
      expires: 1900000000,
      is_secure: true,
      is_http_only: false,
      same_site: -1,
      creation_time: 1700000000,
      last_accessed: 1700000000,
    }
  }

  fn host_keys(db_path: &Path) -> Vec<String> {
    let conn = Connection::open(db_path).unwrap();
    let mut stmt = conn
      .prepare("SELECT host_key || '|' || name FROM cookies ORDER BY host_key, name")
      .unwrap();
    let rows: Vec<String> = stmt
      .query_map([], |row| row.get(0))
      .unwrap()
      .collect::<Result<_, _>>()
      .unwrap();
    rows
  }

  fn firefox_rows(db_path: &Path) -> Vec<String> {
    let conn = Connection::open(db_path).unwrap();
    let mut stmt = conn
      .prepare("SELECT host || '|' || name || '=' || value FROM moz_cookies ORDER BY host, name")
      .unwrap();
    let rows = stmt.query_map([], |row| row.get(0)).unwrap();
    rows.collect::<Result<_, _>>().unwrap()
  }

  /// The Firefox side of `test_write_chrome_cookies_rolls_back_on_failure`.
  #[test]
  fn a_firefox_replace_that_fails_halfway_keeps_the_old_cookies() {
    let dir = tempfile::TempDir::new().unwrap();
    let db_path = dir.path().join("cookies.sqlite");
    CookieManager::write_firefox_cookies_with_mode(
      &db_path,
      &[
        cookie(".example.com", "login", "old"),
        cookie(".other.com", "keep", "old"),
      ],
      CookieWriteMode::Merge,
    )
    .unwrap();
    Connection::open(&db_path)
      .unwrap()
      .execute_batch(
        "CREATE TRIGGER full_disk BEFORE INSERT ON moz_cookies WHEN NEW.name = 'second'
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
      )
      .unwrap();

    let result = CookieManager::write_firefox_cookies_with_mode(
      &db_path,
      &[
        cookie(".example.com", "first", "new"),
        cookie(".example.com", "second", "new"),
      ],
      CookieWriteMode::ReplaceMatchingSites,
    );

    assert!(result.unwrap_err().contains("disk full"));
    assert_eq!(
      firefox_rows(&db_path),
      [".example.com|login=old", ".other.com|keep=old"],
      "neither the delete nor the first insert may survive a failed write"
    );
  }

  /// Two files of one profile: the second is written over the first, and only
  /// what was there before both of them goes.
  #[test]
  fn a_replace_of_two_files_clears_each_site_once() {
    let stored = [
      cookie(".shop.com", "stale", "old"),
      cookie("bank.com", "stale", "old"),
      cookie(".other.com", "keep", "old"),
    ];
    let files = [
      vec![
        cookie(".shop.com", "sid", "one"),
        cookie(".shop.com", "token", "one"),
      ],
      vec![
        cookie("shop.com", "own", "two"),
        cookie(".shop.com", "sid", "two"),
        cookie(".bank.com", "sid", "two"),
      ],
    ];
    let dir = tempfile::TempDir::new().unwrap();
    let firefox = dir.path().join("cookies.sqlite");
    let chrome = dir.path().join("Cookies");
    CookieManager::write_firefox_cookies_with_mode(&firefox, &stored, CookieWriteMode::Merge)
      .unwrap();
    CookieManager::create_empty_chrome_cookies_db(&chrome).unwrap();
    CookieManager::write_chrome_cookies(&chrome, &stored, CookieWriteMode::Merge).unwrap();

    let mut cleared = BTreeSet::new();
    let mut deleted = Vec::new();
    for file in &files {
      let clear =
        CookieManager::hosts_to_clear(file, CookieWriteMode::ReplaceMatchingSites, &cleared);
      let in_firefox =
        CookieManager::write_firefox_cookies_clearing(&firefox, file, &clear).unwrap();
      let in_chrome = CookieManager::write_chrome_cookies_clearing(&chrome, file, &clear).unwrap();
      assert_eq!(in_firefox.deleted, in_chrome.deleted);
      deleted.push(in_firefox.deleted);
      cleared.extend(clear);
    }

    assert_eq!(deleted, [1, 1]);
    assert_eq!(
      firefox_rows(&firefox),
      [
        ".bank.com|sid=two",
        ".other.com|keep=old",
        ".shop.com|sid=two",
        ".shop.com|token=one",
        "shop.com|own=two",
      ]
    );
    assert_eq!(
      host_keys(&chrome),
      [
        ".bank.com|sid",
        ".other.com|keep",
        ".shop.com|sid",
        ".shop.com|token",
        "shop.com|own",
      ]
    );
  }

  #[test]
  fn a_firefox_replace_takes_the_sites_session_cookies_too() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("cookies.sqlite");
    let session = dir.path().join("sessionstore.jsonlz4");
    let written = crate::camoufox::session_cookies::tests::mozlz4(
      r#"{"windows":[],"cookies":[
        {"host":"shop.test","name":"login","value":"old account"},
        {"host":"bank.test","name":"login","value":"stays"}]}"#,
    );
    std::fs::write(&session, &written).unwrap();
    CookieManager::create_empty_firefox_cookies_db(&db).unwrap();
    let old = [cookie(".shop.test", "seen", "old")];
    CookieManager::write_firefox_cookies_with_mode(&db, &old, CookieWriteMode::Merge).unwrap();
    assert_eq!(std::fs::read(&session).unwrap(), written, "a merge");

    let new = [cookie(".shop.test", "sid", "new account")];
    assert_eq!(CookieManager::count_replaceable_rows(&db, &new).unwrap(), 2);
    let replace = CookieWriteMode::ReplaceMatchingSites;

    let conn = Connection::open(&db).unwrap();
    conn
      .execute_batch(
        "CREATE TRIGGER full_disk BEFORE INSERT ON moz_cookies
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
      )
      .unwrap();
    assert!(CookieManager::write_firefox_cookies_with_mode(&db, &new, replace).is_err());
    assert_eq!(std::fs::read(&session).unwrap(), written, "a failed write");
    conn.execute_batch("DROP TRIGGER full_disk").unwrap();
    drop(conn);

    let counts = CookieManager::write_firefox_cookies_with_mode(&db, &new, replace).unwrap();
    assert_eq!((counts.added, counts.deleted), (1, 2));
    let left = crate::camoufox::session_cookies::read(dir.path());
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].domain, "bank.test");
    let stored = CookieManager::read_firefox_cookies(&db).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].value, "new account");
  }

  #[test]
  fn a_merge_clears_no_host() {
    let cookies = [cookie(".shop.com", "sid", "v")];
    let none = BTreeSet::new();
    assert!(CookieManager::hosts_to_clear(&cookies, CookieWriteMode::Merge, &none).is_empty());
  }

  /// Replace mode clears both spellings of the pasted site and nothing else:
  /// not a subdomain, not another site.
  #[test]
  fn test_write_chrome_cookies_replace_matching_sites_scope() {
    let tmp = std::env::temp_dir().join(format!("donut_cookie_test_{}.db", uuid::Uuid::new_v4()));
    create_chrome_cookies_db(&tmp);

    let seeded = vec![
      cookie(".example.com", "dotted", "old"),
      cookie("example.com", "undotted", "old"),
      cookie("app.example.com", "subdomain", "keep"),
      cookie(".other.com", "elsewhere", "keep"),
    ];
    CookieManager::write_chrome_cookies(&tmp, &seeded, CookieWriteMode::Merge).unwrap();

    // A paste that names only the undotted form must still clear the dotted one.
    let counts = CookieManager::write_chrome_cookies(
      &tmp,
      &[cookie("example.com", "fresh", "new")],
      CookieWriteMode::ReplaceMatchingSites,
    )
    .unwrap();
    assert_eq!(counts.deleted, 2);
    assert_eq!(counts.added, 1);
    assert_eq!(counts.overwritten, 0);

    assert_eq!(
      host_keys(&tmp),
      vec![
        ".other.com|elsewhere".to_string(),
        "app.example.com|subdomain".to_string(),
        "example.com|fresh".to_string(),
      ]
    );

    let _ = std::fs::remove_file(&tmp);
  }

  #[test]
  fn test_write_chrome_cookies_merge_deletes_nothing() {
    let tmp = std::env::temp_dir().join(format!("donut_cookie_test_{}.db", uuid::Uuid::new_v4()));
    create_chrome_cookies_db(&tmp);

    CookieManager::write_chrome_cookies(
      &tmp,
      &[cookie(".example.com", "existing", "old")],
      CookieWriteMode::Merge,
    )
    .unwrap();
    let counts = CookieManager::write_chrome_cookies(
      &tmp,
      &[cookie("example.com", "fresh", "new")],
      CookieWriteMode::Merge,
    )
    .unwrap();

    assert_eq!(counts.deleted, 0);
    assert_eq!(counts.added, 1);
    assert_eq!(host_keys(&tmp).len(), 2);

    let _ = std::fs::remove_file(&tmp);
  }

  /// The store's unique index is four columns wide. A three-column probe made
  /// one partitioned cookie stand in for all of them, so the others silently
  /// kept their stale values.
  #[test]
  fn test_write_chrome_cookies_probe_is_partition_aware() {
    let tmp = std::env::temp_dir().join(format!("donut_cookie_test_{}.db", uuid::Uuid::new_v4()));
    create_chrome_cookies_db(&tmp);

    let conn = Connection::open(&tmp).unwrap();
    conn
      .execute(
        "INSERT INTO cookies
           (creation_utc, host_key, top_frame_site_key, name, value, encrypted_value, path,
            expires_utc, is_secure, is_httponly, last_access_utc)
         VALUES (1, '.example.com', 'https://partner.example', 'sid', 'partitioned', x'', '/',
                 0, 1, 0, 0)",
        [],
      )
      .unwrap();
    drop(conn);

    let counts = CookieManager::write_chrome_cookies(
      &tmp,
      &[cookie(".example.com", "sid", "unpartitioned")],
      CookieWriteMode::Merge,
    )
    .unwrap();
    assert_eq!(counts.added, 1, "the partitioned row is a different cookie");
    assert_eq!(counts.overwritten, 0);

    let conn = Connection::open(&tmp).unwrap();
    let partitioned: String = conn
      .query_row(
        "SELECT value FROM cookies WHERE top_frame_site_key = 'https://partner.example'",
        [],
        |row| row.get(0),
      )
      .unwrap();
    assert_eq!(partitioned, "partitioned");

    let _ = std::fs::remove_file(&tmp);
  }

  /// Chromium evicts by creation_utc, so refreshing a cookie must not reset it.
  #[test]
  fn test_write_chrome_cookies_preserves_creation_time() {
    let tmp = std::env::temp_dir().join(format!("donut_cookie_test_{}.db", uuid::Uuid::new_v4()));
    create_chrome_cookies_db(&tmp);

    CookieManager::write_chrome_cookies(
      &tmp,
      &[cookie(".example.com", "sid", "v1")],
      CookieWriteMode::Merge,
    )
    .unwrap();
    let original = CookieManager::unix_to_chrome_time(1700000000);

    let mut refreshed = cookie(".example.com", "sid", "v2");
    refreshed.creation_time = 1800000000;
    CookieManager::write_chrome_cookies(&tmp, &[refreshed], CookieWriteMode::Merge).unwrap();

    let conn = Connection::open(&tmp).unwrap();
    let (creation, value): (i64, String) = conn
      .query_row(
        "SELECT creation_utc, value FROM cookies WHERE name = 'sid'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
      )
      .unwrap();
    assert_eq!(creation, original);
    assert_eq!(value, "v2");

    let _ = std::fs::remove_file(&tmp);
  }

  /// A write that fails partway must leave the store exactly as it was, and in
  /// replace mode that includes the deletes it had already issued.
  #[test]
  fn test_write_chrome_cookies_rolls_back_on_failure() {
    let tmp = std::env::temp_dir().join(format!("donut_cookie_test_{}.db", uuid::Uuid::new_v4()));
    create_chrome_cookies_db(&tmp);
    CookieManager::write_chrome_cookies(
      &tmp,
      &[cookie(".example.com", "existing", "keep")],
      CookieWriteMode::Merge,
    )
    .unwrap();

    // NOT NULL on `path` is what makes the second insert fail; the first one
    // and the replace-mode deletes have to unwind with it.
    let mut broken = cookie(".example.com", "second", "v");
    broken.path = String::new();
    let conn = Connection::open(&tmp).unwrap();
    conn
      .execute(
        "CREATE UNIQUE INDEX no_empty_path ON cookies(path) WHERE path = ''",
        [],
      )
      .unwrap();
    conn
      .execute(
        "INSERT INTO cookies
           (creation_utc, host_key, top_frame_site_key, name, value, encrypted_value, path,
            expires_utc, is_secure, is_httponly, last_access_utc)
         VALUES (1, '.blocker.com', '', 'blocker', 'v', x'', '', 0, 0, 0, 0)",
        [],
      )
      .unwrap();
    drop(conn);

    let result = CookieManager::write_chrome_cookies(
      &tmp,
      &[cookie(".example.com", "first", "v"), broken],
      CookieWriteMode::ReplaceMatchingSites,
    );
    assert!(result.is_err());

    assert_eq!(
      host_keys(&tmp),
      vec![
        ".blocker.com|blocker".to_string(),
        ".example.com|existing".to_string(),
      ],
      "neither the delete nor the first insert may survive a failed write"
    );

    let _ = std::fs::remove_file(&tmp);
  }

  #[test]
  fn test_decrypt_v10_cookie_with_synthetic_vector() {
    let profile_dir = tempfile::TempDir::new().unwrap();
    std::fs::write(
      profile_dir.path().join("os_crypt_key"),
      SYNTHETIC_OS_CRYPT_PASSWORD,
    )
    .unwrap();

    let key = chrome_decrypt::get_encryption_key(profile_dir.path())
      .expect("should read the os_crypt_key file");

    let decrypted =
      chrome_decrypt::decrypt(&synthetic_encrypted_cookie(), SYNTHETIC_COOKIE_HOST, &key)
        .expect("decryption must succeed with correct key and host");
    assert_eq!(decrypted, SYNTHETIC_COOKIE_VALUE);
  }

  #[test]
  fn test_decrypt_with_wrong_host_returns_none_or_raw() {
    let result = chrome_decrypt::decrypt(
      &synthetic_encrypted_cookie(),
      ".wrong.example.test",
      &password_key(),
    );
    assert!(
      result.as_deref() != Some(SYNTHETIC_COOKIE_VALUE),
      "decrypt must not return the cookie value when host_key is wrong"
    );
  }

  #[test]
  fn a_raw_key_file_opens_v10_as_aes_256_gcm() {
    let profile_dir = tempfile::TempDir::new().unwrap();
    std::fs::write(
      profile_dir.path().join("os_crypt_key"),
      unhex(SYNTHETIC_OS_CRYPT_RAW_KEY_HEX),
    )
    .unwrap();
    let key = chrome_decrypt::get_encryption_key(profile_dir.path()).unwrap();
    assert_eq!(
      open(V10_RAW_KEY_GCM_HEX, &key).as_deref(),
      Some(SYNTHETIC_COOKIE_VALUE)
    );
    // The same record under a password file is not GCM, so it does not open.
    assert_eq!(open(V10_RAW_KEY_GCM_HEX, &password_key()), None);
  }

  #[test]
  fn a_raw_key_file_opens_a_cbc_v10_record_with_1003_iterations() {
    assert_eq!(
      open(V10_RAW_KEY_CBC_HEX, &raw_key()).as_deref(),
      Some(SYNTHETIC_COOKIE_VALUE)
    );
    assert_eq!(
      open(V10_PEANUTS_FALLBACK_HEX, &raw_key()).as_deref(),
      Some(SYNTHETIC_COOKIE_VALUE)
    );
  }

  #[test]
  fn a_password_key_file_opens_v10_with_1003_iterations() {
    assert_eq!(
      open(SYNTHETIC_ENCRYPTED_COOKIE_HEX, &password_key()).as_deref(),
      Some(SYNTHETIC_COOKIE_VALUE)
    );
    // A record keyed by another file's password does not open under a raw key.
    assert_eq!(open(SYNTHETIC_ENCRYPTED_COOKIE_HEX, &raw_key()), None);
  }

  #[test]
  fn every_key_file_opens_v11_with_one_iteration() {
    assert_eq!(
      open(V11_PASSWORD_HEX, &password_key()).as_deref(),
      Some(SYNTHETIC_COOKIE_VALUE)
    );
    assert_eq!(
      open(V11_RAW_KEY_HEX, &raw_key()).as_deref(),
      Some(SYNTHETIC_COOKIE_VALUE)
    );
  }

  #[test]
  fn cbc_records_fall_back_to_chromiums_fixed_keys() {
    for key in [password_key(), raw_key()] {
      assert_eq!(
        open(V11_PEANUTS_FALLBACK_HEX, &key).as_deref(),
        Some(SYNTHETIC_COOKIE_VALUE),
        "a v11 record sealed with the peanuts key must open"
      );
    }
    let key = password_key();
    assert_eq!(
      open(V10_EMPTY_FALLBACK_HEX, &key).as_deref(),
      Some(SYNTHETIC_COOKIE_VALUE),
      "a v10 record sealed with the empty password must open"
    );
    assert_eq!(
      open(V10_PEANUTS_FALLBACK_HEX, &key).as_deref(),
      Some(SYNTHETIC_COOKIE_VALUE),
      "a v10 record sealed with the peanuts key must open"
    );
  }

  #[test]
  fn a_record_without_the_host_hash_reads_as_is() {
    assert_eq!(
      open(V10_PASSWORD_NO_HOST_HASH_HEX, &password_key()).as_deref(),
      Some(SYNTHETIC_COOKIE_VALUE)
    );
  }

  #[test]
  fn unknown_tags_and_empty_key_files_decrypt_nothing() {
    let mut v20 = unhex(V10_RAW_KEY_GCM_HEX);
    v20[..3].copy_from_slice(b"v20");
    assert_eq!(
      chrome_decrypt::decrypt(&v20, SYNTHETIC_COOKIE_HOST, &raw_key()),
      None
    );
    assert!(chrome_decrypt::EncryptionKey::from_contents(Vec::new()).is_none());
    let empty_dir = tempfile::TempDir::new().unwrap();
    std::fs::write(empty_dir.path().join("os_crypt_key"), b"").unwrap();
    assert!(chrome_decrypt::get_encryption_key(empty_dir.path()).is_none());
  }

  #[test]
  fn the_cookie_database_follows_chromiums_network_checkpoint() {
    let dir = tempfile::TempDir::new().unwrap();
    let default_dir = dir.path().join("Default");
    let network_dir = default_dir.join("Network");

    // Nothing on disk: the host's own location.
    let fresh = CookieManager::wayfern_cookie_path(dir.path());
    if cfg!(target_os = "windows") {
      assert_eq!(fresh, network_dir.join("Cookies"));
    } else {
      assert_eq!(fresh, default_dir.join("Cookies"));
    }

    // A profile Chromium has not migrated keeps its database in Default/.
    std::fs::create_dir_all(&default_dir).unwrap();
    std::fs::write(default_dir.join("Cookies"), b"db").unwrap();
    assert_eq!(
      CookieManager::wayfern_cookie_path(dir.path()),
      default_dir.join("Cookies")
    );

    // Once migrated, every OS reads Network/, whatever Default/ still holds.
    std::fs::create_dir_all(&network_dir).unwrap();
    std::fs::write(network_dir.join("Cookies"), b"db").unwrap();
    std::fs::write(network_dir.join("NetworkDataMigrated"), b"").unwrap();
    assert_eq!(
      CookieManager::wayfern_cookie_path(dir.path()),
      network_dir.join("Cookies")
    );
  }

  /// Regression: a brand-new Wayfern profile has no `Default/Cookies` file
  /// yet (Chromium only writes it on first launch). Copying/importing into
  /// such a profile must create the file on demand.
  #[test]
  fn test_create_empty_chrome_cookies_db_then_write() {
    let dir = std::env::temp_dir().join(format!("donut_empty_chrome_{}", uuid::Uuid::new_v4()));
    let db_path = dir.join("Default").join("Cookies");
    assert!(!db_path.exists());

    CookieManager::create_empty_chrome_cookies_db(&db_path).unwrap();
    assert!(db_path.exists());

    // Round-trip: write a cookie into the freshly created DB, read it back.
    let cookies = vec![UnifiedCookie {
      name: "auth".to_string(),
      value: "token123".to_string(),
      domain: ".example.com".to_string(),
      path: "/".to_string(),
      expires: 1900000000,
      is_secure: true,
      is_http_only: true,
      same_site: 0,
      creation_time: 1700000000,
      last_accessed: 1700000000,
    }];
    let counts =
      CookieManager::write_chrome_cookies(&db_path, &cookies, CookieWriteMode::Merge).unwrap();
    assert_eq!(counts.added, 1);
    assert_eq!(counts.overwritten, 0);

    let read = CookieManager::read_chrome_cookies(&db_path, None).unwrap();
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].value, "token123");

    // Schema sanity: `meta` table with version row exists so Chromium's
    // cookie store migration code can upgrade this on first launch.
    let conn = Connection::open(&db_path).unwrap();
    let version: String = conn
      .query_row("SELECT value FROM meta WHERE key = 'version'", [], |row| {
        row.get(0)
      })
      .unwrap();
    assert!(!version.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
  }

  /// Same regression, Firefox side: a fresh Camoufox profile has no
  /// `cookies.sqlite` until the browser launches.
  #[test]
  fn test_create_empty_firefox_cookies_db_then_write() {
    let dir = std::env::temp_dir().join(format!("donut_empty_ff_{}", uuid::Uuid::new_v4()));
    let db_path = dir.join("cookies.sqlite");
    assert!(!db_path.exists());

    CookieManager::create_empty_firefox_cookies_db(&db_path).unwrap();
    assert!(db_path.exists());

    let cookies = vec![UnifiedCookie {
      name: "sid".to_string(),
      value: "ff-session".to_string(),
      domain: ".example.org".to_string(),
      path: "/".to_string(),
      expires: 1900000000,
      is_secure: true,
      is_http_only: false,
      same_site: 1,
      creation_time: 1700000000,
      last_accessed: 1700000000,
    }];
    let counts =
      CookieManager::write_firefox_cookies_with_mode(&db_path, &cookies, CookieWriteMode::Merge)
        .unwrap();
    assert_eq!(counts.added, 1);

    let read = CookieManager::read_firefox_cookies(&db_path).unwrap();
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].value, "ff-session");

    let _ = std::fs::remove_dir_all(&dir);
  }

  #[test]
  fn test_write_firefox_cookies_repairs_an_empty_cookie_file() {
    let dir = std::env::temp_dir().join(format!("donut_empty_ff_file_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("cookies.sqlite");
    std::fs::write(&db_path, b"").unwrap();

    let cookies = vec![UnifiedCookie {
      name: "sid".to_string(),
      value: "ff-session".to_string(),
      domain: ".example.org".to_string(),
      path: "/".to_string(),
      expires: 1900000000,
      is_secure: true,
      is_http_only: false,
      same_site: 1,
      creation_time: 1700000000,
      last_accessed: 1700000000,
    }];
    let counts =
      CookieManager::write_firefox_cookies_with_mode(&db_path, &cookies, CookieWriteMode::Merge)
        .unwrap();
    assert_eq!(counts.added, 1);
    let read = CookieManager::read_firefox_cookies(&db_path).unwrap();
    assert_eq!(read[0].value, "ff-session");

    let _ = std::fs::remove_dir_all(&dir);
  }

  #[test]
  fn firefox_expiry_units_follow_the_rows_then_the_schema() {
    assert_eq!(firefox_expiry_scale_for(Some(1_825_985_474_243), 17), 1000);
    assert_eq!(firefox_expiry_scale_for(Some(1_900_000_000), 12), 1);
    assert_eq!(firefox_expiry_scale_for(Some(1_825_985_474_243), 12), 1000);
    assert_eq!(firefox_expiry_scale_for(None, 0), 1000);
    assert_eq!(firefox_expiry_scale_for(None, 17), 1000);
    assert_eq!(firefox_expiry_scale_for(None, 12), 1);
  }

  /// What Camoufox 158 checks before it adopts a table Owl made: every column
  /// of its schema 17, and expiry in milliseconds.
  #[test]
  fn an_owl_made_cookie_table_matches_firefox_schema_17() {
    let dir = std::env::temp_dir().join(format!("donut_ff_v17_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("cookies.sqlite");
    let cookie = UnifiedCookie {
      name: "sid".to_string(),
      value: "v".to_string(),
      domain: ".example.org".to_string(),
      path: "/".to_string(),
      expires: 1_900_000_000,
      is_secure: true,
      is_http_only: false,
      same_site: -1,
      creation_time: 1_700_000_000,
      last_accessed: 1_700_000_000,
    };
    CookieManager::write_firefox_cookies_with_mode(
      &db_path,
      std::slice::from_ref(&cookie),
      CookieWriteMode::Merge,
    )
    .unwrap();

    let conn = Connection::open(&db_path).unwrap();
    conn
      .query_row(
        "SELECT id, originAttributes, name, value, host, path, expiry, lastAccessed,
                creationTime, isSecure, isHttpOnly, inBrowserElement, sameSite, schemeMap,
                isPartitionedAttributeSet, updateTime FROM moz_cookies",
        [],
        |_| Ok(()),
      )
      .unwrap();
    let (expiry, same_site): (i64, i64) = conn
      .query_row("SELECT expiry, sameSite FROM moz_cookies", [], |row| {
        Ok((row.get(0)?, row.get(1)?))
      })
      .unwrap();
    assert_eq!(expiry, 1_900_000_000_000, "milliseconds");
    assert_eq!(same_site, 0, "no SameSite is stored as none");
    drop(conn);
    let read = CookieManager::read_firefox_cookies(&db_path).unwrap();
    assert_eq!(read[0].expires, 1_900_000_000, "read back in seconds");
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// Firefox 158 stores a cookie that set no SameSite as 256.
  #[test]
  fn a_firefox_cookie_without_same_site_never_becomes_strict() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.sqlite");
    CookieManager::create_empty_firefox_cookies_db(&source).unwrap();
    Connection::open(&source)
      .unwrap()
      .execute(
        "INSERT INTO moz_cookies (name, value, host, path, expiry, isSecure, isHttpOnly,
                                  sameSite, creationTime, lastAccessed)
         VALUES ('sid', 'v', 'shop.test', '/', 1900000000000, 1, 1, 256, 0, 0)",
        [],
      )
      .unwrap();

    let read = CookieManager::read_firefox_cookies(&source).unwrap();
    assert_eq!(read[0].same_site, -1);
    let target = dir.path().join("target.sqlite");
    CookieManager::write_firefox_cookies_with_mode(&target, &read, CookieWriteMode::Merge).unwrap();
    let stored: i64 = Connection::open(&target)
      .unwrap()
      .query_row("SELECT sameSite FROM moz_cookies", [], |row| row.get(0))
      .unwrap();
    assert_eq!(stored, 0);
  }

  #[test]
  fn session_cookies_are_kept_for_a_launch_without_the_last_tabs() {
    let dir = tempfile::tempdir().unwrap();
    let keep = || CookieManager::keep_session_cookies(dir.path()).unwrap();
    assert_eq!(keep(), 0);
    assert!(!dir.path().join("cookies.sqlite").exists());

    let session = r#"{"windows":[],"cookies":[
      {"host":"shop.test","value":"in","name":"sid","path":"/","sameSite":256,
       "originAttributes":{"partitionKey":"","userContextId":0}},
      {"host":"shop.test","value":"other","name":"boxed","path":"/",
       "originAttributes":{"partitionKey":"","userContextId":2}},
      {"host":"ads.test","value":"other","name":"split","path":"/",
       "originAttributes":{"partitionKey":"(https,shop.test)","userContextId":0}}
    ]}"#;
    std::fs::write(
      dir.path().join("sessionstore.jsonlz4"),
      crate::camoufox::session_cookies::tests::mozlz4(session),
    )
    .unwrap();
    assert_eq!(keep(), 1);
    let db = dir.path().join("cookies.sqlite");
    let stored = CookieManager::read_firefox_cookies(&db).unwrap();
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert_eq!(
      (stored[0].name.as_str(), stored[0].value.as_str()),
      ("sid", "in")
    );
    let days = (stored[0].expires - crate::proxy_manager::now_secs() as i64) / 86400;
    assert!((29..=30).contains(&days), "{days} days");

    // What the browser stored since is newer than the session file.
    Connection::open(&db)
      .unwrap()
      .execute("UPDATE moz_cookies SET value = 'newer'", [])
      .unwrap();
    assert_eq!(keep(), 0);
    let stored = CookieManager::read_firefox_cookies(&db).unwrap();
    assert_eq!(stored[0].value, "newer");
  }

  #[test]
  fn a_firefox_versioned_cookie_table_is_written_without_altering_it() {
    let dir = std::env::temp_dir().join(format!("donut_ff_versioned_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("cookies.sqlite");
    let conn = Connection::open(&db_path).unwrap();
    conn
      .execute_batch(
        "CREATE TABLE moz_cookies (
          id INTEGER PRIMARY KEY,
          originAttributes TEXT NOT NULL DEFAULT '',
          name TEXT, value TEXT, host TEXT, path TEXT,
          expiry INTEGER, lastAccessed INTEGER, creationTime INTEGER,
          isSecure INTEGER, isHttpOnly INTEGER, inBrowserElement INTEGER DEFAULT 0,
          sameSite INTEGER DEFAULT 0
        );
        PRAGMA user_version = 11;",
      )
      .unwrap();
    drop(conn);

    let cookie = UnifiedCookie {
      name: "sid".to_string(),
      value: "first".to_string(),
      domain: ".example.org".to_string(),
      path: "/".to_string(),
      expires: 1900000000,
      is_secure: true,
      is_http_only: true,
      same_site: 1,
      creation_time: 1700000000,
      last_accessed: 1700000000,
    };
    let counts = CookieManager::write_firefox_cookies_with_mode(
      &db_path,
      std::slice::from_ref(&cookie),
      CookieWriteMode::Merge,
    )
    .unwrap();
    assert_eq!(counts.added, 1);
    let again = UnifiedCookie {
      value: "second".to_string(),
      ..cookie
    };
    let counts =
      CookieManager::write_firefox_cookies_with_mode(&db_path, &[again], CookieWriteMode::Merge)
        .unwrap();
    assert_eq!(counts.overwritten, 1);

    let conn = Connection::open(&db_path).unwrap();
    let columns = CookieManager::moz_cookie_columns(&conn).unwrap();
    assert!(
      !columns.contains("rawSameSite") && !columns.contains("schemeMap"),
      "Firefox migrates its own table"
    );
    let version: i64 = conn
      .query_row("PRAGMA user_version", [], |row| row.get(0))
      .unwrap();
    assert_eq!(version, 11);
    let (value, secure): (String, i64) = conn
      .query_row("SELECT value, isSecure FROM moz_cookies", [], |row| {
        Ok((row.get(0)?, row.get(1)?))
      })
      .unwrap();
    assert_eq!((value.as_str(), secure), ("second", 1));
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
  }

  #[test]
  fn test_write_firefox_cookies_migrates_an_older_schema() {
    let dir = std::env::temp_dir().join(format!("donut_old_ff_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("cookies.sqlite");
    let conn = Connection::open(&db_path).unwrap();
    conn
      .execute_batch(
        "CREATE TABLE moz_cookies (
          id INTEGER PRIMARY KEY,
          originAttributes TEXT NOT NULL DEFAULT '',
          name TEXT, value TEXT, host TEXT, path TEXT,
          expiry INTEGER, lastAccessed INTEGER, creationTime INTEGER,
          isSecure INTEGER, isHttpOnly INTEGER, inBrowserElement INTEGER DEFAULT 0,
          sameSite INTEGER DEFAULT 0, schemeMap INTEGER DEFAULT 0
        );",
      )
      .unwrap();
    drop(conn);

    let cookies = vec![UnifiedCookie {
      name: "sid".to_string(),
      value: "ff-session".to_string(),
      domain: ".example.org".to_string(),
      path: "/".to_string(),
      expires: 1900000000,
      is_secure: true,
      is_http_only: false,
      same_site: 1,
      creation_time: 1700000000,
      last_accessed: 1700000000,
    }];
    let counts =
      CookieManager::write_firefox_cookies_with_mode(&db_path, &cookies, CookieWriteMode::Merge)
        .unwrap();
    assert_eq!(counts.added, 1);
    let read = CookieManager::read_firefox_cookies(&db_path).unwrap();
    assert_eq!(read[0].value, "ff-session");

    let _ = std::fs::remove_dir_all(&dir);
  }

  #[test]
  fn a_locked_cookie_database_is_reported_as_locked() {
    let error = CookieManager::write_paste_error("p-1", "database is locked");
    assert!(error.contains("COOKIE_DB_LOCKED"), "{error}");
    let error = CookieManager::write_paste_error("p-1", "no such table: moz_cookies");
    assert!(error.contains("COOKIE_DB_UNAVAILABLE"), "{error}");
  }
}
