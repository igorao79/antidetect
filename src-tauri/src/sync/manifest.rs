use chrono::{DateTime, Utc};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::Path;
use std::time::SystemTime;

use super::types::{SyncError, SyncResult};
use crate::profile::seal_salt::FILE_NAME as SALT_FILE_NAME;

/// The browsers' media modules. Matched in any case, as the file systems of
/// macOS and Windows would.
const WIDEVINE_FURY: &str = "**/WidevineCdm/**";
const WIDEVINE_CAMOUFOX: &str = "**/gmp-widevinecdm/**";
const OPENH264_CAMOUFOX: &str = "**/gmp-gmpopenh264/**";

/// Default exclude patterns for volatile browser profile files.
/// Patterns use `**/` prefix to match at any directory depth, since the sync
/// engine scans from `profiles/{uuid}/` which contains `profile/Default/...`.
///
/// `Service Worker/ScriptCache` and `Service Worker/CacheStorage` are site
/// data, not caches: Chromium drops a service worker registration whose script
/// is missing, which loses the site's push subscription and offline data, and
/// an extension's background worker fails its first start. `Secure
/// Preferences` holds the extension, homepage and startup settings of profiles
/// written by browsers that kept tracked preferences there.
pub const DEFAULT_EXCLUDE_PATTERNS: &[&str] = &[
  "**/Cache/**",
  "**/Code Cache/**",
  "**/GPUCache/**",
  "**/GrShaderCache/**",
  "**/ShaderCache/**",
  "**/DawnCache/**",
  "**/DawnGraphiteCache/**",
  "**/Session Storage/**",
  "**/blob_storage/**",
  "**/Crashpad/**",
  "**/Crash Reports/**",
  "**/BrowserMetrics/**",
  "**/optimization_guide_model_store/**",
  "**/Safe Browsing/**",
  "**/component_crx_cache/**",
  // The browsers' media modules (Widevine, OpenH264), some 40 MB of programs
  // for this computer's system. Each computer gets its own.
  WIDEVINE_FURY,
  WIDEVINE_CAMOUFOX,
  OPENH264_CAMOUFOX,
  "**/cache2/**",
  "**/startupCache/**",
  "**/safebrowsing/**",
  "**/storage/temporary/**",
  "**/storage/default/*/cache/**",
  "**/datareporting/**",
  "**/saved-telemetry-pings/**",
  "**/sessionstore-backups/**",
  "**/sessions/**",
  "**/serviceworker.txt",
  "**/AlternateServices.bin",
  "**/SiteSecurityServiceState.bin",
  "**/favicons.sqlite",
  "**/favicons.sqlite-*",
  "**/crashes/**",
  "**/minidumps/**",
  "*.tmp",
  "**/LOG",
  "**/LOG.old",
  "**/LOCK",
  "**/*-journal",
  "**/*-wal",
  "**/*-shm",
  "**/SingletonLock",
  // Firefox (Camoufox) holds these while a profile runs. Downloaded onto
  // another machine they read as "this profile is already in use".
  "**/.parentlock",
  "**/parent.lock",
  "**/lock",
  // Camoufox's user.js is rewritten at every launch with this machine's local
  // proxy port; another machine's copy would only be overwritten.
  "**/user.js",
  // Rewritten by donut before every launch from the profile metadata that
  // already syncs; uploading it would only duplicate that state.
  "**/wayfern-identity.json",
  "**/wayfern-identity-result.json",
  "**/wayfern-persona.json",
  // Per-machine UI identity (profile name, color, short Dock badge); every
  // launch rewrites it, and another machine's copy must not travel.
  "**/owl-identity.json",
  "**/SingletonSocket",
  "**/SingletonCookie",
  "**/GraphiteDawnCache/**",
  "**/DawnWebGPUCache/**",
  "**/GPUPersistentCache/**",
  "**/BrowserMetrics*",
  "**/.DS_Store",
  // Site storage a repair moved aside (`site_storage.rs`): kept on this
  // device only, until the person deletes it.
  "**/*.donut-backup-*",
  "**/*.donut-backup-*/**",
  // Profile metadata is a separately reconciled LWW config object. Including
  // it in the browser-file manifest creates two competing sync mechanisms and
  // lets a stale in-memory profile overwrite a metadata download.
  "metadata.json",
  ".donut-sync/**",
  // Orphaned local-only marker from earlier rollover-based fingerprint
  // regeneration. Keep excluding it so any markers left on disk from
  // prior builds never get uploaded.
  ".last-fp-refresh",
  // Wrong passwords typed on this computer. Synced, one of them counted as a
  // change of the profile, and took part in deciding whose copy wins.
  crate::profile::password::ATTEMPTS_FILE_NAME,
];

/// A single file entry in the manifest
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ManifestFileEntry {
  pub path: String,
  pub size: u64,
  pub mtime: i64,
  pub hash: String,
}

/// The sync manifest for a profile
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncManifest {
  pub version: u32,
  #[serde(rename = "profileId")]
  pub profile_id: String,
  #[serde(rename = "generatedAt")]
  pub generated_at: String,
  #[serde(rename = "updatedAt")]
  pub updated_at: String,
  #[serde(rename = "excludeGlobs")]
  pub exclude_globs: Vec<String>,
  pub files: Vec<ManifestFileEntry>,
  #[serde(default)]
  pub encrypted: bool,
  /// The restore this copy goes back to, by its time in milliseconds. A device
  /// that has not taken it yet does so whatever it changed since: its copy
  /// descends from the one the restore replaced.
  #[serde(
    rename = "restoredAt",
    default,
    skip_serializing_if = "Option::is_none"
  )]
  pub restored_at: Option<u64>,
}

impl SyncManifest {
  pub fn new(profile_id: String, exclude_globs: Vec<String>) -> Self {
    let now = Utc::now().to_rfc3339();
    Self {
      version: 1,
      profile_id,
      generated_at: now.clone(),
      updated_at: now,
      exclude_globs,
      files: Vec::new(),
      encrypted: false,
      restored_at: None,
    }
  }

  pub fn updated_at_datetime(&self) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(&self.updated_at)
      .ok()
      .map(|dt| dt.with_timezone(&Utc))
  }
}

/// Local hash cache to avoid re-hashing unchanged files
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HashCache {
  pub entries: HashMap<String, HashCacheEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HashCacheEntry {
  pub size: u64,
  pub mtime: i64,
  pub hash: String,
}

impl HashCache {
  pub fn load(cache_path: &Path) -> Self {
    if !cache_path.exists() {
      return Self::default();
    }

    match fs::read_to_string(cache_path) {
      Ok(content) => serde_json::from_str(&content).unwrap_or_default(),
      Err(_) => Self::default(),
    }
  }

  pub fn save(&self, cache_path: &Path) -> SyncResult<()> {
    if let Some(parent) = cache_path.parent() {
      fs::create_dir_all(parent).map_err(|e| {
        SyncError::IoError(format!(
          "Failed to create cache directory {}: {e}",
          parent.display()
        ))
      })?;
    }

    let json = serde_json::to_string_pretty(self)
      .map_err(|e| SyncError::SerializationError(format!("Failed to serialize hash cache: {e}")))?;

    fs::write(cache_path, json).map_err(|e| {
      SyncError::IoError(format!(
        "Failed to write hash cache {}: {e}",
        cache_path.display()
      ))
    })?;

    Ok(())
  }

  pub fn get(&self, path: &str, size: u64, mtime: i64) -> Option<&str> {
    self.entries.get(path).and_then(|entry| {
      if entry.size == size && entry.mtime == mtime {
        Some(entry.hash.as_str())
      } else {
        None
      }
    })
  }

  pub fn insert(&mut self, path: String, size: u64, mtime: i64, hash: String) {
    self
      .entries
      .insert(path, HashCacheEntry { size, mtime, hash });
  }
}

/// Build a GlobSet from exclude patterns
fn build_exclude_globset(patterns: &[String]) -> SyncResult<GlobSet> {
  let mut builder = GlobSetBuilder::new();
  for pattern in patterns {
    let module = [WIDEVINE_FURY, WIDEVINE_CAMOUFOX, OPENH264_CAMOUFOX].contains(&pattern.as_str());
    let glob = GlobBuilder::new(pattern)
      .case_insensitive(module)
      .build()
      .map_err(|e| SyncError::InvalidData(format!("Invalid exclude pattern '{}': {e}", pattern)))?;
    builder.add(glob);
  }
  builder
    .build()
    .map_err(|e| SyncError::InvalidData(format!("Failed to build exclude globset: {e}")))
}

/// Compute blake3 hash of a file
/// Returns None if the file doesn't exist (was deleted)
fn hash_file(path: &Path) -> Result<Option<String>, SyncError> {
  let file = match File::open(path) {
    Ok(f) => f,
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
    Err(e) => {
      return Err(SyncError::IoError(format!(
        "Failed to open {}: {e}",
        path.display()
      )));
    }
  };

  let mut reader = BufReader::new(file);
  let mut hasher = blake3::Hasher::new();
  let mut buffer = [0u8; 65536]; // 64KB buffer

  loop {
    let bytes_read = reader
      .read(&mut buffer)
      .map_err(|e| SyncError::IoError(format!("Failed to read {}: {e}", path.display())))?;
    if bytes_read == 0 {
      break;
    }
    hasher.update(&buffer[..bytes_read]);
  }

  Ok(Some(hasher.finalize().to_hex().to_string()))
}

/// Get mtime as unix timestamp
/// Returns None if the file doesn't exist (was deleted)
fn get_mtime(path: &Path) -> Result<Option<i64>, SyncError> {
  let metadata = match path.metadata() {
    Ok(m) => m,
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
    Err(e) => {
      return Err(SyncError::IoError(format!(
        "Failed to get metadata for {}: {e}",
        path.display()
      )));
    }
  };

  let mtime = metadata
    .modified()
    .map_err(|e| SyncError::IoError(format!("Failed to get mtime for {}: {e}", path.display())))?;

  Ok(Some(
    mtime
      .duration_since(SystemTime::UNIX_EPOCH)
      .map(|d| d.as_secs() as i64)
      .unwrap_or(0),
  ))
}

/// Generate a manifest for a profile directory
pub fn generate_manifest(
  profile_id: &str,
  profile_dir: &Path,
  cache: &mut HashCache,
) -> SyncResult<SyncManifest> {
  let exclude_patterns: Vec<String> = DEFAULT_EXCLUDE_PATTERNS
    .iter()
    .map(|s| s.to_string())
    .collect();
  let globset = build_exclude_globset(&exclude_patterns)?;

  let mut manifest = SyncManifest::new(profile_id.to_string(), exclude_patterns);
  let mut max_mtime: i64 = 0;

  if !profile_dir.exists() {
    log::debug!("Profile dir missing, empty manifest profile={profile_id}");
    return Ok(manifest);
  }

  fn walk_dir(
    dir: &Path,
    base_dir: &Path,
    globset: &GlobSet,
    cache: &mut HashCache,
    files: &mut Vec<ManifestFileEntry>,
    max_mtime: &mut i64,
  ) -> SyncResult<()> {
    let entries = fs::read_dir(dir).map_err(|e| {
      SyncError::IoError(format!("Failed to read directory {}: {e}", dir.display()))
    })?;

    for entry in entries {
      let entry = entry.map_err(|e| {
        SyncError::IoError(format!("Failed to read entry in {}: {e}", dir.display()))
      })?;

      let path = entry.path();
      let relative_path = path
        .strip_prefix(base_dir)
        .map_err(|_| SyncError::IoError("Failed to compute relative path".to_string()))?
        .to_string_lossy()
        .replace('\\', "/");

      // Check if excluded
      if globset.is_match(&relative_path) {
        continue;
      }

      // Get metadata - skip if file was deleted between directory read and metadata access
      let metadata = match path.metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
          log::debug!(
            "File disappeared during manifest generation, skipping: {}",
            path.display()
          );
          continue;
        }
        Err(e) => {
          return Err(SyncError::IoError(format!(
            "Failed to get metadata for {}: {e}",
            path.display()
          )));
        }
      };

      if metadata.is_dir() {
        walk_dir(&path, base_dir, globset, cache, files, max_mtime)?;
      } else if metadata.is_file() {
        let size = metadata.len();
        let mtime = match get_mtime(&path)? {
          Some(m) => m,
          None => {
            // File was deleted, skip it
            log::debug!(
              "File disappeared during manifest generation, skipping: {}",
              path.display()
            );
            continue;
          }
        };

        *max_mtime = (*max_mtime).max(mtime);

        // Check cache for existing hash
        let hash = if let Some(cached_hash) = cache.get(&relative_path, size, mtime) {
          cached_hash.to_string()
        } else {
          match hash_file(&path)? {
            Some(computed_hash) => {
              cache.insert(relative_path.clone(), size, mtime, computed_hash.clone());
              computed_hash
            }
            None => {
              // File was deleted, skip it
              log::debug!(
                "File disappeared during manifest generation, skipping: {}",
                path.display()
              );
              continue;
            }
          }
        };

        files.push(ManifestFileEntry {
          path: relative_path,
          size,
          mtime,
          hash,
        });
      }
    }

    Ok(())
  }

  walk_dir(
    profile_dir,
    profile_dir,
    &globset,
    cache,
    &mut manifest.files,
    &mut max_mtime,
  )?;

  // Sort files for deterministic manifest
  manifest.files.sort_by(|a, b| a.path.cmp(&b.path));

  // Update the updatedAt timestamp to max mtime, or to a local edit no mtime
  // shows (`mark_local_edit`), whichever is newer.
  let newest = max_mtime.max(local_edit_secs(profile_dir).unwrap_or(0));
  if newest > 0 {
    if let Some(dt) = DateTime::from_timestamp(newest, 0) {
      manifest.updated_at = dt.to_rfc3339();
    }
  }

  Ok(manifest)
}

/// Compute the diff between local and remote manifests
#[derive(Debug, Default)]
pub struct ManifestDiff {
  pub files_to_upload: Vec<ManifestFileEntry>,
  pub files_to_download: Vec<ManifestFileEntry>,
  pub files_to_delete_local: Vec<String>,
  pub files_to_delete_remote: Vec<String>,
}

/// Whether a pull brought down everything the remote copy holds, given what
/// is still different afterwards (`left`) and the files whose stored bytes
/// differ from the manifest (`differing`).
///
/// Files the pull sends up (the ones the remote's writer never syncs) are not
/// part of it: the remote manifest lists them only once a later sync uploads
/// it. A file whose stored bytes differ from the manifest came down as stored,
/// and reading it again brings the same bytes.
pub fn pull_is_complete(left: &ManifestDiff, differing: &[String]) -> bool {
  left.files_to_delete_local.is_empty()
    && left
      .files_to_download
      .iter()
      .all(|file| differing.contains(&file.path))
}

impl ManifestDiff {
  pub fn is_empty(&self) -> bool {
    self.files_to_upload.is_empty()
      && self.files_to_download.is_empty()
      && self.files_to_delete_local.is_empty()
      && self.files_to_delete_remote.is_empty()
  }
}

/// Compute what needs to be synced between local and remote
/// Which side a sync should believe when both have moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiffBias {
  /// Newest `updated_at` wins, for a copy with no record of its last sync.
  /// A file only the remote copy has comes down instead of being deleted
  /// there: without a record, a copy that never came down whole looks the same
  /// as one whose files were deleted.
  #[default]
  Auto,
  /// Remote wins regardless of timestamps.
  ///
  /// Used for exactly one thing: the pull that follows a remote session. A
  /// remote host has just written the authoritative copy of this profile, and
  /// the local directory is whatever it was before the session started. If the
  /// user launched locally in between, local mtimes are NEWER than the host's
  /// push, so `Auto` would upload the stale copy and put every file the host
  /// wrote into `files_to_delete_remote` — the whole session's work destroyed,
  /// silently. There is no timestamp comparison that gets this right, because
  /// the local clock genuinely is later; only the caller knows that the remote
  /// copy is the one that matters.
  PreferRemote,
  /// Local wins regardless of timestamps: only this copy changed since the
  /// last sync, or both did and this one is kept (`SyncedSide`).
  PreferLocal,
}

/// Which copies changed since the last sync both sides agreed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Changed {
  /// No record of the last sync: timestamps decide, as before.
  Unknown,
  Neither,
  Local,
  Remote,
  Both,
}

impl Changed {
  /// The direction this change calls for; `Auto` when timestamps decide.
  /// Both changed keeps the local copy: a download would replace files this
  /// device changed with a copy that does not have those changes.
  #[cfg(test)]
  pub fn bias(self) -> DiffBias {
    match self {
      Changed::Local | Changed::Both => DiffBias::PreferLocal,
      Changed::Remote => DiffBias::PreferRemote,
      Changed::Unknown | Changed::Neither => DiffBias::Auto,
    }
  }
}

/// A digest of a manifest's files by path and content. Times are left out:
/// a copy with the same content is the same copy. So is the salt beside sealed
/// files: another password gives every one of them another name and content,
/// while a device may write a missing salt file without changing the profile.
pub fn files_digest(manifest: &SyncManifest) -> String {
  use sha2::Digest;
  hex(files_hasher(manifest).finalize())
}

/// One published copy: its files and the times in its manifest. The same files
/// published again, as a restore point or an undone change does, are another
/// one.
fn published_id(manifest: &SyncManifest) -> String {
  use sha2::Digest;
  let mut hasher = files_hasher(manifest);
  hasher.update(manifest.updated_at.as_bytes());
  hasher.update(*b"\n");
  hasher.update(manifest.generated_at.as_bytes());
  hex(hasher.finalize())
}

fn hex(digest: impl AsRef<[u8]>) -> String {
  digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn files_hasher(manifest: &SyncManifest) -> sha2::Sha256 {
  use sha2::Digest;
  let mut files: Vec<(&str, &str)> = manifest
    .files
    .iter()
    .filter(|f| f.path != SALT_FILE_NAME)
    .map(|f| (f.path.as_str(), f.hash.as_str()))
    .collect();
  files.sort_unstable();
  let mut hasher = sha2::Sha256::new();
  for (path, hash) in files {
    hasher.update(path.as_bytes());
    hasher.update([0]);
    hasher.update(hash.as_bytes());
    hasher.update(*b"\n");
  }
  hasher
}

fn synced_path(profile_dir: &Path) -> std::path::PathBuf {
  profile_dir.join(".donut-sync").join("synced")
}

/// How many published copies a profile remembers.
const SEEN_COPIES: usize = 500;

fn seen_path(profile_dir: &Path) -> std::path::PathBuf {
  profile_dir.join(".donut-sync").join("seen")
}

/// Adds the server's copy to those this device has been level with.
fn note_seen(profile_dir: &Path, remote: &SyncManifest) -> std::io::Result<()> {
  let path = seen_path(profile_dir);
  let id = published_id(remote);
  let noted = fs::read_to_string(&path).unwrap_or_default();
  let mut seen: Vec<&str> = noted.lines().filter(|line| *line != id).collect();
  seen.push(&id);
  let text = seen[seen.len().saturating_sub(SEEN_COPIES)..].join("\n");
  if text == noted {
    return Ok(());
  }
  let part = path.with_extension("seen-part");
  fs::write(&part, text)?;
  fs::rename(part, path)
}

/// Whether the server holds a copy this device already went past. Nobody
/// publishes one of those again: the server's data was put back from a backup.
fn server_went_back(profile_dir: &Path, remote: &SyncManifest) -> bool {
  let id = published_id(remote);
  fs::read_to_string(seen_path(profile_dir)).is_ok_and(|seen| seen.lines().any(|line| line == id))
}

/// Notes the copy each side holds after a successful sync. They are the same
/// one, except after a pull of files the server holds in another state than
/// its manifest says: then the second line is the server's.
pub fn save_synced(
  profile_dir: &Path,
  local: &SyncManifest,
  remote_manifest: &SyncManifest,
) -> std::io::Result<()> {
  let path = synced_path(profile_dir);
  if let Some(parent) = path.parent() {
    fs::create_dir_all(parent)?;
  }
  let seals = seals_of(local, remote_manifest);
  let (local, remote) = (files_digest(local), files_digest(remote_manifest));
  let text = if local == remote {
    local
  } else {
    format!("{local}\n{remote}")
  };
  let part = path.with_extension("part");
  fs::write(&part, text)?;
  fs::rename(part, path)?;
  fs::write(synced_seal_path(profile_dir), seals)?;
  if let Some(at) = remote_manifest.restored_at {
    fs::write(restored_path(profile_dir), at.to_string())?;
  }
  note_seen(profile_dir, remote_manifest)
}

fn restored_path(profile_dir: &Path) -> std::path::PathBuf {
  profile_dir.join(".donut-sync").join("restored")
}

/// The restore this device's copy goes back to.
fn restore_taken(profile_dir: &Path) -> Option<u64> {
  fs::read_to_string(restored_path(profile_dir))
    .ok()?
    .trim()
    .parse()
    .ok()
}

/// Whether the server's copy goes back to a restore this device has not taken
/// yet. A copy it was level with is none, whoever noted it down.
pub fn restored_since(profile_dir: &Path, remote: &SyncManifest) -> bool {
  remote.restored_at.is_some()
    && remote.restored_at != restore_taken(profile_dir)
    && !server_went_back(profile_dir, remote)
}

/// The restore a copy published now goes back to. It stays named in every
/// later copy, for a device that was away all that time.
pub fn restore_behind(profile_dir: &Path, remote: Option<&SyncManifest>) -> Option<u64> {
  remote
    .and_then(|remote| remote.restored_at)
    .or_else(|| restore_taken(profile_dir))
}

fn synced_seal_path(profile_dir: &Path) -> std::path::PathBuf {
  profile_dir.join(".donut-sync").join("synced-seal")
}

/// Which password the files are sealed with, as far as a manifest tells:
/// none, one an app from before `seal_salt.rs` set, or the salt file's hash.
fn seal_id(manifest: &SyncManifest) -> &str {
  if !is_password_sealed(manifest) {
    return "open";
  }
  manifest
    .files
    .iter()
    .find(|file| file.path == SALT_FILE_NAME)
    .map_or("sealed", |file| file.hash.as_str())
}

/// Both sides' seals. They differ without a change of password where only one
/// has the salt file: it counts as no change, so it waits for one to go along.
fn seals_of(local: &SyncManifest, remote: &SyncManifest) -> String {
  format!("{}\n{}", seal_id(local), seal_id(remote))
}

/// Whether the password was set, changed or removed on another device since
/// the last sync, and not here. The person did that on purpose: when both
/// copies changed, this device's would bring the earlier password back.
pub fn resealed_elsewhere(profile_dir: &Path, local: &SyncManifest, remote: &SyncManifest) -> bool {
  let Ok(synced) = fs::read_to_string(synced_seal_path(profile_dir)) else {
    return false;
  };
  synced
    .split_once('\n')
    .is_some_and(|(synced_local, synced_remote)| {
      synced_local == seal_id(local)
        && synced_remote != seal_id(remote)
        && seal_id(local) != seal_id(remote)
    })
}

pub fn changed_since_sync(
  profile_dir: &Path,
  local: &SyncManifest,
  remote: &SyncManifest,
) -> Changed {
  let noted = fs::read_to_string(synced_path(profile_dir)).unwrap_or_default();
  let mut sides = noted.split_whitespace();
  let Some(synced_local) = sides.next() else {
    return Changed::Unknown;
  };
  let synced_remote = sides.next().unwrap_or(synced_local);
  let (local, remote_files) = (files_digest(local), files_digest(remote));
  match (local != synced_local, remote_files != synced_remote) {
    (false, false) => Changed::Neither,
    // Both hold the same files, whatever they held before.
    (true, true) if local == remote_files => Changed::Neither,
    (true, false) => Changed::Local,
    (_, true) if server_went_back(profile_dir, remote) => {
      log::warn!("The server holds an earlier copy again, this device's is kept");
      Changed::Local
    }
    (false, true) => Changed::Remote,
    (true, true) => Changed::Both,
  }
}

/// Sealed and readable files never share a folder, and timestamps would merge
/// a copy that has no record of its last sync with the server's. When a
/// password was set or removed on one side only, the newer side is taken whole.
pub fn without_mixing(changed: Changed, local: &SyncManifest, remote: &SyncManifest) -> Changed {
  if changed != Changed::Unknown
    || local.files.is_empty()
    || remote.files.is_empty()
    || is_password_sealed(local) == is_password_sealed(remote)
  {
    return changed;
  }
  if local.updated_at_datetime() > remote.updated_at_datetime() {
    Changed::Both
  } else {
    Changed::Remote
  }
}

/// Leaves out of a remote manifest what this app never syncs: a file such as
/// the profile's own metadata or its sync records must not come down over this
/// device's.
pub fn drop_excluded(manifest: &mut SyncManifest) {
  let patterns: Vec<String> = DEFAULT_EXCLUDE_PATTERNS
    .iter()
    .map(|p| p.to_string())
    .collect();
  match build_exclude_globset(&patterns) {
    Ok(excluded) => manifest.files.retain(|f| !excluded.is_match(&f.path)),
    Err(e) => log::warn!("Exclude patterns unreadable err=\"{e}\""),
  }
}

/// `Cookies,Local State`: the key files whose content differs between two
/// copies, or `-`.
pub fn differing_key_files(a: &SyncManifest, b: &SyncManifest) -> String {
  let hash_of = |m: &SyncManifest, path: &str| {
    m.files
      .iter()
      .find(|f| f.path == path)
      .map(|f| f.hash.clone())
  };
  let mut names: Vec<&str> = KEY_FILES
    .iter()
    .filter(|(path, _)| hash_of(a, path) != hash_of(b, path))
    .map(|(_, name)| *name)
    .collect();
  names.dedup();
  if names.is_empty() {
    "-".to_string()
  } else {
    names.join(",")
  }
}

/// The files that hold a profile's cookies and logins and the key that opens
/// them, by manifest path. A sync that moves one without the other logs the
/// person out of every site, so the result line names what happened to each.
const KEY_FILES: &[(&str, &str)] = &[
  ("profile/os_crypt_key", "os_crypt_key"),
  ("profile/Local State", "Local State"),
  ("profile/Default/Network/Cookies", "Cookies"),
  ("profile/Default/Cookies", "Cookies"),
  ("profile/key4.db", "key4.db"),
  ("profile/logins.db", "logins"),
  ("profile/logins.json", "logins"),
  ("profile/cookies.sqlite", "cookies.sqlite"),
];

/// Key material a sync never deletes locally: without it every encrypted
/// cookie and password in the profile is lost, and a remote copy that lacks it
/// cannot replace it.
pub fn is_key_material(path: &str) -> bool {
  matches!(
    path,
    "profile/os_crypt_key" | "profile/Local State" | "profile/key4.db"
  )
}

/// Whether the files of `manifest` are sealed with the profile's password.
pub fn is_password_sealed(manifest: &SyncManifest) -> bool {
  let marker = crate::profile::encryption::VERIFY_FILE_NAME;
  manifest
    .files
    .iter()
    .any(|file| file.path.strip_prefix("profile/") == Some(marker))
}

/// Whether a pull replaces readable files with sealed ones: a password was set
/// on another device. What it leaves of the readable files would lie open
/// beside the sealed ones, keys and caches included.
pub fn pull_seals(local: &SyncManifest, remote: &SyncManifest, diff: &ManifestDiff) -> bool {
  !is_password_sealed(local) && is_password_sealed(remote) && !diff.files_to_download.is_empty()
}

/// Every file of the browser's folder that `manifest` does not list, those a
/// sync passes over among them.
pub fn files_outside(profile_dir: &Path, manifest: &SyncManifest) -> std::io::Result<Vec<String>> {
  let listed: std::collections::HashSet<&str> =
    manifest.files.iter().map(|f| f.path.as_str()).collect();
  let mut outside = Vec::new();
  let mut folders = vec!["profile".to_string()];
  while let Some(folder) = folders.pop() {
    let entries = match fs::read_dir(profile_dir.join(&folder)) {
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
      entries => entries?,
    };
    for entry in entries {
      let entry = entry?;
      let path = format!("{folder}/{}", entry.file_name().to_string_lossy());
      // A link is a file here, whatever it leads to.
      if entry.file_type()?.is_dir() {
        folders.push(path);
      } else if !listed.contains(path.as_str()) {
        outside.push(path);
      }
    }
  }
  Ok(outside)
}

/// `os_crypt_key:downloaded,Cookies:replaced`: what `diff` does to the
/// profile's key files on this device, or `-` when it touches none. A download
/// over a file `local` has is `replaced`; key material the sync keeps instead
/// of deleting (`keeps_keys`) is `kept`.
pub fn key_file_changes(diff: &ManifestDiff, local: &SyncManifest, keeps_keys: bool) -> String {
  let changes: Vec<String> = KEY_FILES
    .iter()
    .filter_map(|(path, name)| {
      let action = if diff.files_to_download.iter().any(|f| f.path == *path) {
        if local.files.iter().any(|f| f.path == *path) {
          "replaced"
        } else {
          "downloaded"
        }
      } else if diff.files_to_delete_local.iter().any(|p| p == path) {
        if keeps_keys && is_key_material(path) {
          "kept"
        } else {
          "deleted"
        }
      } else {
        return None;
      };
      Some(format!("{name}:{action}"))
    })
    .collect();
  if changes.is_empty() {
    "-".to_string()
  } else {
    changes.join(",")
  }
}

pub fn compute_diff(local: &SyncManifest, remote: Option<&SyncManifest>) -> ManifestDiff {
  compute_diff_with_bias(local, remote, DiffBias::Auto)
}

/// The paths `manifest`'s writer left out of it. A path it excluded is
/// missing from it because that app never syncs it, not because it was
/// deleted, so a diff never deletes such a path on the other side. A pattern
/// that does not compile excludes nothing.
fn excluded_by(manifest: &SyncManifest) -> GlobSet {
  build_exclude_globset(&manifest.exclude_globs).unwrap_or_else(|e| {
    log::warn!("Manifest exclude patterns unreadable err=\"{e}\"");
    GlobSet::empty()
  })
}

pub fn compute_diff_with_bias(
  local: &SyncManifest,
  remote: Option<&SyncManifest>,
  bias: DiffBias,
) -> ManifestDiff {
  let mut diff = ManifestDiff::default();

  let Some(remote) = remote else {
    // No remote manifest - upload everything. Even under PreferRemote: there is
    // no remote copy to prefer, and refusing to upload would leave the profile
    // with no cloud copy at all.
    diff.files_to_upload = local.files.clone();
    return diff;
  };

  // Build hash maps for quick lookup
  let local_files: HashMap<&str, &ManifestFileEntry> =
    local.files.iter().map(|f| (f.path.as_str(), f)).collect();
  let remote_files: HashMap<&str, &ManifestFileEntry> =
    remote.files.iter().map(|f| (f.path.as_str(), f)).collect();

  // Safety: if local is empty but remote has files, always download from remote.
  // This prevents data loss when profile data files are deleted but metadata
  // survives — the newly generated manifest would have updated_at=NOW, which
  // would appear "newer" and cause all remote files to be deleted.
  if local.files.is_empty() && !remote.files.is_empty() {
    log::info!(
      "Local manifest empty, recovering from remote files={}",
      remote.files.len()
    );
    diff.files_to_download = remote.files.clone();
    return diff;
  }

  // Compare timestamps to determine direction
  let local_updated = local.updated_at_datetime();
  let remote_updated = remote.updated_at_datetime();

  let local_is_newer = match bias {
    DiffBias::PreferRemote => false,
    DiffBias::PreferLocal => true,
    DiffBias::Auto => match (local_updated, remote_updated) {
      (Some(l), Some(r)) => l > r,
      (Some(_), None) => true,
      (None, Some(_)) => false,
      (None, None) => true, // Default to uploading
    },
  };

  if local_is_newer {
    // Upload changed/new files, delete remote files that don't exist locally
    for (path, local_entry) in &local_files {
      match remote_files.get(path) {
        Some(remote_entry) if remote_entry.hash != local_entry.hash => {
          diff.files_to_upload.push((*local_entry).clone());
        }
        None => {
          diff.files_to_upload.push((*local_entry).clone());
        }
        _ => {}
      }
    }

    let local_excludes = excluded_by(local);
    for (path, remote_entry) in &remote_files {
      if local_files.contains_key(path) || local_excludes.is_match(path) {
        continue;
      }
      if bias == DiffBias::Auto {
        diff.files_to_download.push((*remote_entry).clone());
      } else {
        diff.files_to_delete_remote.push(path.to_string());
      }
    }
  } else {
    // Download changed/new files, delete local files that don't exist remotely
    for (path, remote_entry) in &remote_files {
      match local_files.get(path) {
        Some(local_entry) if local_entry.hash != remote_entry.hash => {
          diff.files_to_download.push((*remote_entry).clone());
        }
        None => {
          diff.files_to_download.push((*remote_entry).clone());
        }
        _ => {}
      }
    }

    // A file the remote's writer never syncs is kept and sent up: an app
    // that syncs more than the one that wrote the remote copy would else
    // delete every file it newly syncs on its first pull.
    let remote_excludes = excluded_by(remote);
    for (path, local_entry) in &local_files {
      if remote_files.contains_key(path) {
        continue;
      }
      if remote_excludes.is_match(path) {
        diff.files_to_upload.push((*local_entry).clone());
      } else {
        diff.files_to_delete_local.push(path.to_string());
      }
    }
  }

  diff
}

fn local_edit_path(profile_dir: &Path) -> std::path::PathBuf {
  profile_dir.join(".donut-sync").join("local-edit")
}

fn local_edit_secs(profile_dir: &Path) -> Option<i64> {
  fs::read_to_string(local_edit_path(profile_dir))
    .ok()?
    .trim()
    .parse()
    .ok()
}

/// The direction for a copy with no record of its last sync. Files a repair
/// moved out of the synced set are gone on purpose, so a copy marked that way
/// and newer than the server's replaces it whole.
pub fn unrecorded_bias(
  profile_dir: &Path,
  local: &SyncManifest,
  remote: &SyncManifest,
) -> DiffBias {
  let edited = local_edit_secs(profile_dir).is_some();
  if edited && local.updated_at_datetime() > remote.updated_at_datetime() {
    DiffBias::PreferLocal
  } else {
    DiffBias::Auto
  }
}

/// Marks a profile's synced files as edited now, for a change no file mtime
/// shows: moving files out of the synced set (a site-data repair) keeps the
/// newest mtime, or lowers it, and sync would then take the remote copy back.
/// The profile's next manifest is at least this new. `profile_dir` is the
/// folder sync walks (`<profiles dir>/<profile id>`).
pub fn mark_local_edit(profile_dir: &Path) -> std::io::Result<()> {
  let path = local_edit_path(profile_dir);
  if let Some(parent) = path.parent() {
    fs::create_dir_all(parent)?;
  }
  fs::write(path, Utc::now().timestamp().to_string())
}

/// Get the path to the hash cache file for a profile
pub fn get_cache_path(profile_dir: &Path) -> std::path::PathBuf {
  profile_dir.join(".donut-sync").join("cache.json")
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_pull_is_complete_once_everything_to_bring_down_came_down() {
    let file = |path: &str| ManifestFileEntry {
      path: path.to_string(),
      size: 1,
      mtime: 0,
      hash: "h".to_string(),
    };
    let done = ManifestDiff::default();
    assert!(pull_is_complete(&done, &[]));

    // Stored bytes that differ from the manifest come down as stored; reading
    // them again brings the same bytes, so they do not keep the pull open.
    let differs = ManifestDiff {
      files_to_download: vec![file("Default/Cookies")],
      ..ManifestDiff::default()
    };
    assert!(pull_is_complete(&differs, &["Default/Cookies".to_string()]));
    assert!(!pull_is_complete(&differs, &[]));

    // A file the remote's writer never syncs goes up and is listed only by a
    // later manifest: it is not missing from the pull.
    let kept = ManifestDiff {
      files_to_upload: vec![file("Default/Extra")],
      ..ManifestDiff::default()
    };
    assert!(pull_is_complete(&kept, &[]));

    let stale = ManifestDiff {
      files_to_delete_local: vec!["Default/Old".to_string()],
      ..ManifestDiff::default()
    };
    assert!(!pull_is_complete(&stale, &[]));
  }
  use tempfile::TempDir;

  #[test]
  fn test_hash_cache_operations() {
    let cache_dir = TempDir::new().unwrap();
    let cache_path = cache_dir.path().join("cache.json");

    let mut cache = HashCache::default();
    cache.insert(
      "test.txt".to_string(),
      100,
      1234567890,
      "abc123".to_string(),
    );

    assert_eq!(cache.get("test.txt", 100, 1234567890), Some("abc123"));
    assert_eq!(cache.get("test.txt", 100, 999), None); // Different mtime
    assert_eq!(cache.get("test.txt", 50, 1234567890), None); // Different size

    cache.save(&cache_path).unwrap();

    let loaded = HashCache::load(&cache_path);
    assert_eq!(loaded.get("test.txt", 100, 1234567890), Some("abc123"));
  }

  #[test]
  fn test_generate_manifest_empty_dir() {
    let temp_dir = TempDir::new().unwrap();
    let profile_dir = temp_dir.path().join("profile");
    fs::create_dir_all(&profile_dir).unwrap();

    let mut cache = HashCache::default();
    let manifest = generate_manifest("test-profile", &profile_dir, &mut cache).unwrap();

    assert_eq!(manifest.profile_id, "test-profile");
    assert_eq!(manifest.version, 1);
    assert!(manifest.files.is_empty());
  }

  #[test]
  fn test_generate_manifest_with_files() {
    let temp_dir = TempDir::new().unwrap();
    let profile_dir = temp_dir.path().join("profile");
    fs::create_dir_all(&profile_dir).unwrap();

    fs::write(profile_dir.join("file1.txt"), "hello").unwrap();
    fs::write(profile_dir.join("file2.txt"), "world").unwrap();
    fs::create_dir_all(profile_dir.join("subdir")).unwrap();
    fs::write(profile_dir.join("subdir/file3.txt"), "nested").unwrap();

    let mut cache = HashCache::default();
    let manifest = generate_manifest("test-profile", &profile_dir, &mut cache).unwrap();

    assert_eq!(manifest.files.len(), 3);
    assert!(manifest.files.iter().any(|f| f.path == "file1.txt"));
    assert!(manifest.files.iter().any(|f| f.path == "file2.txt"));
    assert!(manifest.files.iter().any(|f| f.path == "subdir/file3.txt"));
  }

  #[test]
  fn test_generate_manifest_excludes_cache() {
    let temp_dir = TempDir::new().unwrap();
    let profile_dir = temp_dir.path().join("profile");
    fs::create_dir_all(&profile_dir).unwrap();

    fs::write(profile_dir.join("file1.txt"), "keep").unwrap();
    fs::create_dir_all(profile_dir.join("Cache")).unwrap();
    fs::write(profile_dir.join("Cache/data"), "exclude").unwrap();
    fs::create_dir_all(profile_dir.join("Code Cache")).unwrap();
    fs::write(profile_dir.join("Code Cache/wasm"), "exclude").unwrap();

    let mut cache = HashCache::default();
    let manifest = generate_manifest("test-profile", &profile_dir, &mut cache).unwrap();

    assert_eq!(manifest.files.len(), 1);
    assert_eq!(manifest.files[0].path, "file1.txt");
  }

  #[test]
  fn the_browsers_modules_stay_on_their_computer() {
    let mut manifest = SyncManifest::new("p".to_string(), Vec::new());
    let entry = |path: &str| ManifestFileEntry {
      path: path.to_string(),
      size: 1,
      mtime: 1,
      hash: "h".to_string(),
    };
    manifest.files = vec![
      entry("profile/WidevineCdm/4.10.3112.0/manifest.json"),
      entry("profile/widevinecdm/4.10.3112.0/manifest.json"),
      entry("profile/GMP-WidevineCdm/4.10.3112.0/libwidevinecdm.dylib"),
      entry("profile/gmp-gmpopenh264/2.6.0/libgmpopenh264.dylib"),
      entry("profile/storage/default/https+++a.test/idb/data.sqlite"),
    ];
    drop_excluded(&mut manifest);
    let left: Vec<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
      left,
      ["profile/storage/default/https+++a.test/idb/data.sqlite"]
    );
  }

  #[test]
  fn test_generate_manifest_excludes_camoufox_locks_and_user_js() {
    let temp_dir = TempDir::new().unwrap();
    let profile_dir = temp_dir.path().join("profile");
    fs::create_dir_all(&profile_dir).unwrap();

    fs::write(profile_dir.join("cookies.sqlite"), "keep").unwrap();
    fs::write(profile_dir.join("sessionstore.jsonlz4"), "keep").unwrap();
    for machine_local in [".parentlock", "parent.lock", "lock", "user.js"] {
      fs::write(profile_dir.join(machine_local), "exclude").unwrap();
    }

    let mut cache = HashCache::default();
    let manifest = generate_manifest("test-profile", &profile_dir, &mut cache).unwrap();

    let mut paths: Vec<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    paths.sort();
    assert_eq!(paths, vec!["cookies.sqlite", "sessionstore.jsonlz4"]);
  }

  #[test]
  fn test_generate_manifest_excludes_nested_caches() {
    let temp_dir = TempDir::new().unwrap();
    let profile_dir = temp_dir.path().join("profile_root");
    fs::create_dir_all(&profile_dir).unwrap();

    // Simulate real Chromium structure: profile/Default/Cache/...
    let default_dir = profile_dir.join("profile/Default");
    fs::create_dir_all(&default_dir).unwrap();
    fs::write(default_dir.join("Cookies"), "keep").unwrap();
    fs::create_dir_all(default_dir.join("Cache")).unwrap();
    fs::write(default_dir.join("Cache/data_0"), "exclude").unwrap();
    fs::create_dir_all(default_dir.join("Code Cache/js")).unwrap();
    fs::write(default_dir.join("Code Cache/js/abc"), "exclude").unwrap();
    fs::create_dir_all(default_dir.join("GPUCache")).unwrap();
    fs::write(default_dir.join("GPUCache/data_0"), "exclude").unwrap();
    fs::create_dir_all(default_dir.join("Session Storage")).unwrap();
    fs::write(default_dir.join("Session Storage/000003.log"), "exclude").unwrap();
    fs::create_dir_all(default_dir.join("Local Storage/leveldb")).unwrap();
    fs::write(default_dir.join("Local Storage/leveldb/000001.ldb"), "keep").unwrap();

    // Caches at user-data-dir level
    fs::create_dir_all(profile_dir.join("profile/ShaderCache")).unwrap();
    fs::write(profile_dir.join("profile/ShaderCache/data"), "exclude").unwrap();
    fs::create_dir_all(profile_dir.join("profile/Crashpad")).unwrap();
    fs::write(profile_dir.join("profile/Crashpad/report"), "exclude").unwrap();

    fs::write(profile_dir.join("metadata.json"), "{}").unwrap();

    let mut cache = HashCache::default();
    let manifest = generate_manifest("test-profile", &profile_dir, &mut cache).unwrap();

    let paths: Vec<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    assert!(
      !paths.contains(&"metadata.json"),
      "metadata.json is reconciled separately from browser files"
    );
    assert!(
      paths.contains(&"profile/Default/Cookies"),
      "Cookies should be synced"
    );
    assert!(
      paths.contains(&"profile/Default/Local Storage/leveldb/000001.ldb"),
      "Local Storage should be synced"
    );
    assert!(
      !paths.iter().any(|p| p.contains("Cache")),
      "Cache directories should be excluded: {paths:?}"
    );
    assert!(
      !paths.iter().any(|p| p.contains("Session Storage")),
      "Session Storage should be excluded: {paths:?}"
    );
    assert!(
      !paths.iter().any(|p| p.contains("Crashpad")),
      "Crashpad should be excluded: {paths:?}"
    );
  }

  #[test]
  fn test_generate_manifest_keeps_site_data_and_secure_preferences() {
    let temp_dir = TempDir::new().unwrap();
    let profile_dir = temp_dir.path().join("profile_root");
    let default_dir = profile_dir.join("profile/Default");
    for relative in [
      "Service Worker/Database/000001.log",
      "Service Worker/ScriptCache/index",
      "Service Worker/CacheStorage/index.txt",
      "Secure Preferences",
    ] {
      let path = default_dir.join(relative);
      fs::create_dir_all(path.parent().unwrap()).unwrap();
      fs::write(&path, "keep").unwrap();
    }

    let mut cache = HashCache::default();
    let manifest = generate_manifest("test-profile", &profile_dir, &mut cache).unwrap();

    let paths: Vec<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    for kept in [
      "profile/Default/Service Worker/Database/000001.log",
      "profile/Default/Service Worker/ScriptCache/index",
      "profile/Default/Service Worker/CacheStorage/index.txt",
      "profile/Default/Secure Preferences",
    ] {
      assert!(paths.contains(&kept), "{kept} must sync: {paths:?}");
    }
  }

  #[test]
  fn test_generate_manifest_excludes_sqlite_shm_sidecars() {
    let temp_dir = TempDir::new().unwrap();
    let profile_dir = temp_dir.path().join("profile_root");
    let default_dir = profile_dir.join("profile/Default");
    fs::create_dir_all(&default_dir).unwrap();

    fs::write(profile_dir.join("Cookies-shm"), "scratch").unwrap();
    fs::write(default_dir.join("History-shm"), "scratch").unwrap();
    fs::write(default_dir.join("History-wal"), "scratch").unwrap();
    fs::write(default_dir.join("History"), "keep").unwrap();

    let mut cache = HashCache::default();
    let manifest = generate_manifest("test-profile", &profile_dir, &mut cache).unwrap();

    let paths: Vec<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    assert!(
      !paths.iter().any(|p| p.ends_with("-shm")),
      "SQLite -shm sidecars are scratch state and must not sync: {paths:?}"
    );
    assert!(
      !paths.iter().any(|p| p.ends_with("-wal")),
      "-wal sidecars stay excluded: {paths:?}"
    );
    assert!(
      paths.contains(&"profile/Default/History"),
      "the database itself must still sync: {paths:?}"
    );
  }

  #[test]
  fn test_compute_diff_upload_all_when_no_remote() {
    let local = SyncManifest {
      version: 1,
      profile_id: "test".to_string(),
      generated_at: Utc::now().to_rfc3339(),
      updated_at: Utc::now().to_rfc3339(),
      exclude_globs: vec![],
      files: vec![
        ManifestFileEntry {
          path: "file1.txt".to_string(),
          size: 10,
          mtime: 1000,
          hash: "abc".to_string(),
        },
        ManifestFileEntry {
          path: "file2.txt".to_string(),
          size: 20,
          mtime: 2000,
          hash: "def".to_string(),
        },
      ],
      encrypted: false,
      restored_at: None,
    };

    let diff = compute_diff(&local, None);

    assert_eq!(diff.files_to_upload.len(), 2);
    assert!(diff.files_to_download.is_empty());
    assert!(diff.files_to_delete_local.is_empty());
    assert!(diff.files_to_delete_remote.is_empty());
  }

  /// The service worker and preference paths an app before 0.35 left out.
  fn older_excludes() -> Vec<String> {
    [
      "**/Cache/**",
      "**/Service Worker/CacheStorage/**",
      "**/Service Worker/ScriptCache/**",
      "**/Secure Preferences",
    ]
    .iter()
    .map(|p| p.to_string())
    .collect()
  }

  #[test]
  fn a_pull_keeps_and_uploads_files_the_remote_app_never_synced() {
    let local = manifest_at(
      "2026-01-01T00:00:00Z",
      &[
        ("profile/Default/Cookies", "c1"),
        ("profile/Default/Secure Preferences", "sp"),
        ("profile/Default/Service Worker/ScriptCache/abc_0", "s0"),
        ("profile/Default/Service Worker/CacheStorage/x/index", "cs"),
        ("profile/Default/Bookmarks", "b1"),
      ],
    );
    // Written later by an app that excluded the service worker files.
    let mut remote = manifest_at("2026-02-01T00:00:00Z", &[("profile/Default/Cookies", "c2")]);
    remote.exclude_globs = older_excludes();

    for bias in [DiffBias::Auto, DiffBias::PreferRemote] {
      let diff = compute_diff_with_bias(&local, Some(&remote), bias);
      assert_eq!(
        diff.files_to_delete_local,
        vec!["profile/Default/Bookmarks".to_string()],
        "{bias:?}: only a file the remote app syncs and lacks is deleted"
      );
      let mut uploads: Vec<&str> = diff
        .files_to_upload
        .iter()
        .map(|f| f.path.as_str())
        .collect();
      uploads.sort_unstable();
      assert_eq!(
        uploads,
        vec![
          "profile/Default/Secure Preferences",
          "profile/Default/Service Worker/CacheStorage/x/index",
          "profile/Default/Service Worker/ScriptCache/abc_0",
        ],
        "{bias:?}"
      );
      assert_eq!(diff.files_to_download.len(), 1, "{bias:?}");
    }
  }

  #[test]
  fn a_push_never_deletes_remote_files_this_app_does_not_sync() {
    let mut local = manifest_at("2026-02-01T00:00:00Z", &[("profile/Default/Cookies", "c2")]);
    local.exclude_globs = older_excludes();
    let remote = manifest_at(
      "2026-01-01T00:00:00Z",
      &[
        ("profile/Default/Cookies", "c1"),
        ("profile/Default/Service Worker/ScriptCache/abc_0", "s0"),
        ("profile/Default/Bookmarks", "b1"),
      ],
    );
    let diff = compute_diff_with_bias(&local, Some(&remote), DiffBias::PreferLocal);
    assert_eq!(
      diff.files_to_delete_remote,
      vec!["profile/Default/Bookmarks".to_string()]
    );
    // With no record of the last sync, nothing is deleted there at all.
    let diff = compute_diff_with_bias(&local, Some(&remote), DiffBias::Auto);
    assert!(diff.files_to_delete_remote.is_empty());
  }

  /// A manifest with one file, at a stated time.
  fn manifest_at(updated_at: &str, files: &[(&str, &str)]) -> SyncManifest {
    SyncManifest {
      version: 1,
      profile_id: "test".to_string(),
      generated_at: updated_at.to_string(),
      updated_at: updated_at.to_string(),
      exclude_globs: vec![],
      files: files
        .iter()
        .map(|(path, hash)| ManifestFileEntry {
          path: (*path).to_string(),
          size: 10,
          mtime: 1000,
          hash: (*hash).to_string(),
        })
        .collect(),
      encrypted: false,
      restored_at: None,
    }
  }

  #[test]
  fn only_a_password_set_changed_or_removed_elsewhere_outranks_this_copy() {
    const AT: &str = "2026-01-01T00:00:00Z";
    const MARKER: &str = "profile/.donut-pw-verify";
    let open = manifest_at(AT, &[("profile/key4.db", "k")]);
    let earlier = manifest_at(AT, &[(MARKER, "v"), (SALT_FILE_NAME, "one")]);
    let used = manifest_at(AT, &[(MARKER, "w"), (SALT_FILE_NAME, "one")]);
    let changed = manifest_at(AT, &[(MARKER, "x"), (SALT_FILE_NAME, "two")]);
    let other = manifest_at(AT, &[(MARKER, "y"), (SALT_FILE_NAME, "three")]);
    let unnamed = manifest_at(AT, &[(MARKER, "z")]);
    let outranked = |synced: &SyncManifest, local: &SyncManifest, remote: &SyncManifest| {
      let dir = TempDir::new().unwrap();
      save_synced(dir.path(), synced, synced).unwrap();
      resealed_elsewhere(dir.path(), local, remote)
    };

    assert!(outranked(&earlier, &used, &changed), "changed");
    assert!(outranked(&open, &open, &changed), "set");
    assert!(outranked(&earlier, &used, &open), "removed");
    assert!(outranked(&unnamed, &unnamed, &changed), "an older app's");
    assert!(!outranked(&earlier, &used, &used), "only used");
    assert!(!outranked(&earlier, &changed, &used), "changed here");
    assert!(!outranked(&earlier, &changed, &other), "changed on both");
    let dir = TempDir::new().unwrap();
    assert!(!resealed_elsewhere(dir.path(), &used, &changed), "no note");

    // Opening the files wrote the salt file here, and the server has none yet.
    save_synced(dir.path(), &earlier, &unnamed).unwrap();
    let used_there = manifest_at(AT, &[(MARKER, "u")]);
    assert!(!resealed_elsewhere(dir.path(), &used, &used_there), "used");
    assert!(resealed_elsewhere(dir.path(), &used, &changed), "changed");
  }

  #[test]
  fn wrong_passwords_and_a_written_salt_file_change_nothing() {
    let dir = TempDir::new().unwrap();
    let write = |path: &str, text: &str| fs::write(dir.path().join(path), text).unwrap();
    let manifest = || generate_manifest("p", dir.path(), &mut HashCache::default()).unwrap();
    fs::create_dir_all(dir.path().join("profile")).unwrap();
    write("profile/.donut-pw-verify", "marker");
    save_synced(dir.path(), &manifest(), &manifest()).unwrap();
    let synced = manifest();

    write(crate::profile::password::ATTEMPTS_FILE_NAME, "{}");
    assert_eq!(manifest().files, synced.files, "never synced");
    write(SALT_FILE_NAME, "{}");
    let salted = manifest();
    assert_eq!(salted.files.len(), synced.files.len() + 1);
    assert_eq!(
      changed_since_sync(dir.path(), &salted, &synced),
      Changed::Neither
    );
  }

  #[test]
  fn two_copies_that_became_the_same_are_no_conflict() {
    let dir = TempDir::new().unwrap();
    let before = manifest_at("2026-01-01T00:00:00Z", &[("profile/a", "1")]);
    let now = manifest_at("2026-01-02T00:00:00Z", &[("profile/a", "2")]);
    save_synced(dir.path(), &before, &before).unwrap();
    assert_eq!(changed_since_sync(dir.path(), &now, &now), Changed::Neither);
  }

  #[test]
  fn a_password_set_elsewhere_leaves_no_readable_file_here() {
    let plain = manifest_at(
      "2026-01-01T00:00:00Z",
      &[("profile/key4.db", "k"), ("profile/prefs.js", "p")],
    );
    let sealed = manifest_at(
      "2026-01-02T00:00:00Z",
      &[("profile/.donut-pw-verify", "v"), ("profile/abc", "s")],
    );
    assert!(pull_seals(
      &plain,
      &sealed,
      &compute_diff(&plain, Some(&sealed))
    ));
    assert!(!pull_seals(
      &sealed,
      &sealed,
      &compute_diff(&sealed, Some(&sealed))
    ));

    // Without a record of the last sync the newer side is taken whole.
    let newer = SyncManifest {
      updated_at: "2026-01-03T00:00:00Z".to_string(),
      ..plain.clone()
    };
    let whole = |local, remote| without_mixing(Changed::Unknown, local, remote);
    assert_eq!(whole(&plain, &sealed), Changed::Remote);
    assert_eq!(whole(&newer, &sealed), Changed::Both);
    let diff = compute_diff_with_bias(&newer, Some(&sealed), whole(&newer, &sealed).bias());
    assert!(diff.files_to_download.is_empty());
    assert_eq!(diff.files_to_delete_remote.len(), sealed.files.len());
    assert_eq!(whole(&newer, &plain), Changed::Unknown);
    let empty = manifest_at("2026-01-03T00:00:00Z", &[]);
    assert_eq!(whole(&empty, &sealed), Changed::Unknown);
    assert_eq!(
      without_mixing(Changed::Local, &newer, &sealed),
      Changed::Local
    );

    let dir = tempfile::tempdir().unwrap();
    for path in [
      "profile/key4.db",
      "profile/cache2/entries/A1",
      "profile/abc",
    ] {
      let file = dir.path().join(path);
      fs::create_dir_all(file.parent().unwrap()).unwrap();
      fs::write(file, "x").unwrap();
    }
    let mut outside = files_outside(dir.path(), &sealed).unwrap();
    outside.sort();
    assert_eq!(outside, ["profile/cache2/entries/A1", "profile/key4.db"]);
  }

  #[test]
  fn key_file_changes_name_what_a_sync_does_to_the_key_and_cookies() {
    let local = manifest_at(
      "2026-01-01T00:00:00Z",
      &[
        ("profile/os_crypt_key", "k1"),
        ("profile/Local State", "ls"),
        ("profile/Default/Network/Cookies", "c1"),
        ("profile/Default/History", "h1"),
      ],
    );
    let remote = manifest_at(
      "2026-01-02T00:00:00Z",
      &[
        ("profile/Default/Network/Cookies", "c2"),
        ("profile/Default/History", "h2"),
      ],
    );
    let diff = compute_diff(&local, Some(&remote));
    assert_eq!(
      key_file_changes(&diff, &local, true),
      "os_crypt_key:kept,Local State:kept,Cookies:replaced"
    );
    assert_eq!(
      key_file_changes(&diff, &local, false),
      "os_crypt_key:deleted,Local State:deleted,Cookies:replaced"
    );

    let empty = manifest_at("2026-01-01T00:00:00Z", &[("profile/x", "1")]);
    let fresh = manifest_at(
      "2026-01-02T00:00:00Z",
      &[("profile/x", "1"), ("profile/os_crypt_key", "k")],
    );
    let diff = compute_diff(&empty, Some(&fresh));
    assert_eq!(
      key_file_changes(&diff, &empty, true),
      "os_crypt_key:downloaded"
    );
    assert_eq!(
      key_file_changes(&compute_diff(&fresh, Some(&fresh)), &fresh, true),
      "-"
    );
    assert!(is_key_material("profile/os_crypt_key"));
    assert!(!is_key_material("profile/Default/Network/Cookies"));
  }

  #[test]
  fn prefer_remote_downloads_even_though_the_local_clock_is_later() {
    // The exact shape of the data-loss bug. A remote session finishes and the
    // host pushes the profile; the user then launches locally before the pull
    // lands, so every local mtime is newer than the host's write. Under Auto
    // that uploads the stale copy.
    let local = manifest_at("2026-01-02T00:00:00Z", &[("Cookies", "before-session")]);
    let remote = manifest_at(
      "2026-01-01T00:00:00Z",
      &[("Cookies", "after-session"), ("History", "warmed")],
    );

    let lossy = compute_diff_with_bias(&local, Some(&remote), DiffBias::Auto);
    assert_eq!(lossy.files_to_upload.len(), 1);
    assert!(
      lossy.files_to_delete_remote.is_empty(),
      "a guess by the clock never deletes the server's files"
    );

    let safe = compute_diff_with_bias(&local, Some(&remote), DiffBias::PreferRemote);
    assert!(
      safe.files_to_delete_remote.is_empty(),
      "a post-session pull must never delete what the host just wrote"
    );
    assert!(safe.files_to_upload.is_empty());
    let downloaded: Vec<&str> = safe
      .files_to_download
      .iter()
      .map(|f| f.path.as_str())
      .collect();
    assert_eq!(downloaded.len(), 2);
    assert!(downloaded.contains(&"Cookies"));
    assert!(downloaded.contains(&"History"));
  }

  #[test]
  fn prefer_remote_still_uploads_when_there_is_no_remote_copy() {
    // Nothing to prefer. Refusing to upload here would leave a profile with no
    // cloud copy because a session once ran against it.
    let local = manifest_at("2026-01-02T00:00:00Z", &[("Cookies", "only-local")]);
    let diff = compute_diff_with_bias(&local, None, DiffBias::PreferRemote);
    assert_eq!(diff.files_to_upload.len(), 1);
  }

  #[test]
  fn test_compute_diff_detect_changes() {
    let old_time = "2024-01-01T00:00:00Z";
    let new_time = "2024-01-02T00:00:00Z";

    let local = SyncManifest {
      version: 1,
      profile_id: "test".to_string(),
      generated_at: new_time.to_string(),
      updated_at: new_time.to_string(),
      exclude_globs: vec![],
      files: vec![
        ManifestFileEntry {
          path: "unchanged.txt".to_string(),
          size: 10,
          mtime: 1000,
          hash: "same".to_string(),
        },
        ManifestFileEntry {
          path: "changed.txt".to_string(),
          size: 10,
          mtime: 2000,
          hash: "new_hash".to_string(),
        },
        ManifestFileEntry {
          path: "new_file.txt".to_string(),
          size: 5,
          mtime: 3000,
          hash: "new".to_string(),
        },
      ],
      encrypted: false,
      restored_at: None,
    };

    let remote = SyncManifest {
      version: 1,
      profile_id: "test".to_string(),
      generated_at: old_time.to_string(),
      updated_at: old_time.to_string(),
      exclude_globs: vec![],
      files: vec![
        ManifestFileEntry {
          path: "unchanged.txt".to_string(),
          size: 10,
          mtime: 1000,
          hash: "same".to_string(),
        },
        ManifestFileEntry {
          path: "changed.txt".to_string(),
          size: 10,
          mtime: 1000,
          hash: "old_hash".to_string(),
        },
        ManifestFileEntry {
          path: "deleted.txt".to_string(),
          size: 8,
          mtime: 500,
          hash: "gone".to_string(),
        },
      ],
      encrypted: false,
      restored_at: None,
    };

    let diff = compute_diff(&local, Some(&remote));

    // Local is newer, so we upload changed/new. Nothing says the remote-only
    // file was deleted here, so it comes down.
    assert_eq!(diff.files_to_upload.len(), 2); // changed + new
    assert!(diff.files_to_upload.iter().any(|f| f.path == "changed.txt"));
    assert!(diff
      .files_to_upload
      .iter()
      .any(|f| f.path == "new_file.txt"));
    assert_eq!(diff.files_to_download.len(), 1);
    assert_eq!(diff.files_to_download[0].path, "deleted.txt");
    assert!(diff.files_to_delete_local.is_empty());
    assert!(diff.files_to_delete_remote.is_empty());

    // Known to be the only side that changed since the last sync, it is gone
    // on purpose and goes there too.
    let diff = compute_diff_with_bias(&local, Some(&remote), DiffBias::PreferLocal);
    assert!(diff.files_to_download.is_empty());
    assert_eq!(diff.files_to_delete_remote, vec!["deleted.txt".to_string()]);
  }

  /// A first download that broke off leaves a few new files and no record of
  /// a sync. They are newer than the server's, and must not cost it the rest.
  #[test]
  fn a_copy_that_never_came_down_whole_deletes_nothing_on_the_server() {
    let remote = manifest_at(
      "2026-01-01T00:00:00Z",
      &[
        ("profile/cookies.sqlite", "c"),
        ("profile/key4.db", "k"),
        ("profile/logins.db", "l"),
      ],
    );
    let partial = manifest_at("2026-02-01T00:00:00Z", &[("profile/cookies.sqlite", "c")]);
    let diff = compute_diff_with_bias(&partial, Some(&remote), Changed::Unknown.bias());
    assert!(diff.files_to_delete_remote.is_empty());
    assert!(diff.files_to_upload.is_empty());
    assert_eq!(diff.files_to_download.len(), 2);
  }

  #[test]
  fn a_remote_manifest_never_names_this_devices_own_files() {
    let mut remote = manifest_at(
      "2026-01-01T00:00:00Z",
      &[
        ("metadata.json", "m"),
        (".donut-sync/synced", "s"),
        ("profile/user.js", "u"),
        ("profile/cookies.sqlite", "c"),
      ],
    );
    drop_excluded(&mut remote);
    assert_eq!(remote.files.len(), 1);
    assert_eq!(remote.files[0].path, "profile/cookies.sqlite");
  }

  /// The server may hold a file in another state than its manifest says. It
  /// came down as it is there; that alone is no change on either side.
  #[test]
  fn a_pull_that_differs_from_the_manifest_is_not_a_change() {
    let dir = TempDir::new().unwrap();
    let local = manifest_at("2026-02-01T00:00:00Z", &[("profile/a", "stored")]);
    let remote = manifest_at("2026-01-01T00:00:00Z", &[("profile/a", "described")]);
    save_synced(dir.path(), &local, &remote).unwrap();
    assert_eq!(
      changed_since_sync(dir.path(), &local, &remote),
      Changed::Neither
    );
    let used = manifest_at("2026-02-02T00:00:00Z", &[("profile/a", "used here")]);
    assert_eq!(
      changed_since_sync(dir.path(), &used, &remote),
      Changed::Local
    );
    let newer = manifest_at("2026-02-02T00:00:00Z", &[("profile/a", "used there")]);
    assert_eq!(
      changed_since_sync(dir.path(), &local, &newer),
      Changed::Remote
    );
  }

  #[test]
  fn test_manifest_encrypted_flag_default() {
    let json = r#"{"version":1,"profileId":"test","generatedAt":"2024-01-01T00:00:00Z","updatedAt":"2024-01-01T00:00:00Z","excludeGlobs":[],"files":[]}"#;
    let manifest: SyncManifest = serde_json::from_str(json).unwrap();
    assert!(!manifest.encrypted);
  }

  #[test]
  fn test_manifest_with_encrypted_flag() {
    let json = r#"{"version":1,"profileId":"test","generatedAt":"2024-01-01T00:00:00Z","updatedAt":"2024-01-01T00:00:00Z","excludeGlobs":[],"files":[],"encrypted":true}"#;
    let manifest: SyncManifest = serde_json::from_str(json).unwrap();
    assert!(manifest.encrypted);

    let serialized = serde_json::to_string(&manifest).unwrap();
    let deserialized: SyncManifest = serde_json::from_str(&serialized).unwrap();
    assert!(deserialized.encrypted);
  }

  #[test]
  fn test_compute_diff_empty_local_downloads_from_remote() {
    // When local has no files but remote does, always download from remote.
    // This prevents data loss when profile data is deleted but metadata survives.
    let local = SyncManifest {
      version: 1,
      profile_id: "test".to_string(),
      generated_at: Utc::now().to_rfc3339(),
      updated_at: Utc::now().to_rfc3339(), // NOW — appears newer than remote
      exclude_globs: vec![],
      files: vec![],
      encrypted: false,
      restored_at: None,
    };

    let remote = SyncManifest {
      version: 1,
      profile_id: "test".to_string(),
      generated_at: "2024-01-01T00:00:00Z".to_string(),
      updated_at: "2024-01-01T00:00:00Z".to_string(),
      exclude_globs: vec![],
      files: vec![
        ManifestFileEntry {
          path: "Cookies".to_string(),
          size: 100,
          mtime: 1000,
          hash: "abc".to_string(),
        },
        ManifestFileEntry {
          path: "Local State".to_string(),
          size: 200,
          mtime: 1000,
          hash: "def".to_string(),
        },
      ],
      encrypted: false,
      restored_at: None,
    };

    let diff = compute_diff(&local, Some(&remote));

    // Must download all remote files, NOT delete them
    assert_eq!(diff.files_to_download.len(), 2);
    assert!(diff.files_to_upload.is_empty());
    assert!(diff.files_to_delete_remote.is_empty());
    assert!(diff.files_to_delete_local.is_empty());
  }

  fn file_at(path: &Path, body: &str, secs: u64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
    File::options()
      .write(true)
      .open(path)
      .unwrap()
      .set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs))
      .unwrap();
  }

  #[test]
  fn site_storage_moved_aside_never_syncs() {
    let dir = TempDir::new().unwrap();
    let data = dir.path().join("profile/Default/IndexedDB");
    file_at(
      &data.join("https_kept.example_0/blob"),
      "kept",
      1_700_000_000,
    );
    let backup = data.join("https_studio.youtube.com_0.donut-backup-20261101-165020");
    file_at(&backup.join("1.indexeddb.blob/blob"), "big", 1_700_000_000);
    file_at(&backup.join("LOG.manifest"), "x", 1_700_000_000);
    let mut cache = HashCache::default();
    let manifest = generate_manifest("p", dir.path(), &mut cache).unwrap();
    let paths: Vec<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
      paths,
      ["profile/Default/IndexedDB/https_kept.example_0/blob"]
    );
  }

  /// A repair moves the newest files out of the synced set: without the mark
  /// the manifest gets older than the remote one and sync brings the remote
  /// folder back; with it, this copy wins and the remote files go.
  #[test]
  fn a_marked_local_edit_wins_over_the_remote_copy() {
    let dir = TempDir::new().unwrap();
    file_at(
      &dir.path().join("profile/Default/Preferences"),
      "p",
      1_600_000_000,
    );
    let mut cache = HashCache::default();
    let before = generate_manifest("p", dir.path(), &mut cache).unwrap();
    assert!(
      before.updated_at.starts_with("2020-09-13"),
      "{}",
      before.updated_at
    );

    let remote = manifest_at(
      "2024-01-01T00:00:00Z",
      &[
        ("profile/Default/Preferences", "other"),
        (
          "profile/Default/IndexedDB/https_studio.youtube.com_0/blob",
          "big",
        ),
      ],
    );
    let diff = compute_diff(&before, Some(&remote));
    assert!(
      !diff.files_to_download.is_empty(),
      "unmarked, the remote copy wins"
    );

    mark_local_edit(dir.path()).unwrap();
    let after = generate_manifest("p", dir.path(), &mut cache).unwrap();
    let marked = after.updated_at_datetime().unwrap();
    assert!(
      (Utc::now() - marked).num_seconds() < 60,
      "{}",
      after.updated_at
    );
    assert!(after
      .files
      .iter()
      .all(|f| !f.path.starts_with(".donut-sync")));
    let bias = unrecorded_bias(dir.path(), &after, &remote);
    assert_eq!(bias, DiffBias::PreferLocal);
    let diff = compute_diff_with_bias(&after, Some(&remote), bias);
    assert!(diff.files_to_download.is_empty());
    assert_eq!(
      diff.files_to_delete_remote,
      ["profile/Default/IndexedDB/https_studio.youtube.com_0/blob"]
    );
  }

  fn cookie_jar(path: &Path, sid: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch(
      "CREATE TABLE IF NOT EXISTS cookies (host_key TEXT, name TEXT, value TEXT, PRIMARY KEY (host_key, name))",
    )
    .unwrap();
    db.execute(
      "INSERT OR REPLACE INTO cookies VALUES ('.google.com', 'SID', ?1)",
      [sid],
    )
    .unwrap();
  }

  fn with_hash(manifest: &SyncManifest, path: &str, hash: &str, updated_at: &str) -> SyncManifest {
    let mut out = manifest.clone();
    out.updated_at = updated_at.to_string();
    for file in &mut out.files {
      if file.path == path {
        file.hash = hash.to_string();
      }
    }
    out
  }

  /// Google rotates its session cookie on each device that runs the profile.
  /// A download must never put an older jar over one this device changed
  /// since the last sync, whatever the clocks say.
  #[test]
  fn a_cookie_jar_changed_on_both_sides_stays_local() {
    const COOKIES: &str = "profile/Default/Network/Cookies";
    let dir = TempDir::new().unwrap();
    let jar = dir.path().join(COOKIES);
    cookie_jar(&jar, "rotated-1");
    fs::write(dir.path().join("profile/Local State"), "{}").unwrap();
    let synced = generate_manifest("p", dir.path(), &mut HashCache::default()).unwrap();
    save_synced(dir.path(), &synced, &synced).unwrap();
    // Remote clocks run far ahead: by timestamps the remote copy always wins.
    let remote = with_hash(&synced, COOKIES, "remote-jar", "2099-01-01T00:00:00Z");

    // Only the remote copy changed: it comes down.
    let unchanged = generate_manifest("p", dir.path(), &mut HashCache::default()).unwrap();
    assert_eq!(
      changed_since_sync(dir.path(), &unchanged, &remote),
      Changed::Remote
    );
    let diff = compute_diff_with_bias(&unchanged, Some(&remote), Changed::Remote.bias());
    assert_eq!(diff.files_to_download.len(), 1);

    // This device rotated the cookie too.
    cookie_jar(&jar, "rotated-2");
    let local = generate_manifest("p", dir.path(), &mut HashCache::default()).unwrap();
    let auto = compute_diff(&local, Some(&remote));
    assert_eq!(
      auto.files_to_download[0].path, COOKIES,
      "timestamps alone would download"
    );

    let changed = changed_since_sync(dir.path(), &local, &remote);
    assert_eq!(changed, Changed::Both);
    let diff = compute_diff_with_bias(&local, Some(&remote), changed.bias());
    assert!(diff.files_to_download.is_empty());
    assert!(diff.files_to_delete_local.is_empty());
    assert_eq!(
      diff
        .files_to_upload
        .iter()
        .map(|f| f.path.as_str())
        .collect::<Vec<_>>(),
      [COOKIES]
    );
    assert_eq!(differing_key_files(&local, &remote), "Cookies");

    // Only this device changed: it goes up even against a later remote clock.
    let untouched = with_hash(
      &synced,
      COOKIES,
      &synced
        .files
        .iter()
        .find(|f| f.path == COOKIES)
        .unwrap()
        .hash,
      "2099-01-01T00:00:00Z",
    );
    assert_eq!(
      changed_since_sync(dir.path(), &local, &untouched),
      Changed::Local
    );
    let diff = compute_diff_with_bias(&local, Some(&untouched), Changed::Local.bias());
    assert!(diff.files_to_download.is_empty());
    assert_eq!(diff.files_to_upload.len(), 1);

    // After the sync both hold the local copy: nothing changed.
    save_synced(dir.path(), &local, &local).unwrap();
    assert_eq!(
      changed_since_sync(dir.path(), &local, &local),
      Changed::Neither
    );
  }

  #[test]
  fn a_server_put_back_from_a_backup_does_not_take_profiles_back() {
    let dir = TempDir::new().unwrap();
    let copy = |day: &str, content: &str| {
      manifest_at(
        &format!("2026-02-{day}T00:00:00Z"),
        &[("profile/a", content)],
      )
    };
    let (backed_up, latest) = (copy("01", "1"), copy("02", "2"));
    save_synced(dir.path(), &backed_up, &backed_up).unwrap();
    save_synced(dir.path(), &latest, &latest).unwrap();

    let used = copy("03", "3");
    for local in [&latest, &used] {
      assert_eq!(
        changed_since_sync(dir.path(), local, &backed_up),
        Changed::Local
      );
    }
    // Something added and removed again gives the first files and their time.
    let undone = SyncManifest {
      generated_at: "2026-02-04T00:00:00Z".to_string(),
      ..backed_up.clone()
    };
    assert_eq!(
      changed_since_sync(dir.path(), &latest, &undone),
      Changed::Remote
    );
    // A restore point publishes the same files as a new copy, on purpose.
    assert_eq!(
      changed_since_sync(dir.path(), &latest, &copy("04", "1")),
      Changed::Remote
    );
  }

  /// Two devices level with one copy; a restore of an earlier one follows.
  #[test]
  fn a_restore_is_taken_once_by_a_device_that_was_away() {
    let copy = |day: &str, content: &str, restored_at: Option<u64>| SyncManifest {
      restored_at,
      ..manifest_at(
        &format!("2026-02-{day}T00:00:00Z"),
        &[("profile/a", content)],
      )
    };
    let dir = TempDir::new().unwrap();
    let level = copy("02", "2", None);
    save_synced(dir.path(), &level, &level).unwrap();
    assert!(!restored_since(dir.path(), &level));

    // The restore, and what another device did with it before this one is back.
    let restored = copy("03", "1", Some(7));
    let used = copy("04", "3", Some(7));
    assert!(restored_since(dir.path(), &restored));
    assert!(restored_since(dir.path(), &used));
    assert_eq!(restore_behind(dir.path(), Some(&used)), Some(7));

    save_synced(dir.path(), &used, &used).unwrap();
    assert!(!restored_since(dir.path(), &used), "taken");
    assert!(!restored_since(dir.path(), &copy("05", "4", Some(7))));
    // An app from before this drops the note, and the next copy has it again.
    assert_eq!(restore_behind(dir.path(), Some(&level)), Some(7));
    assert_eq!(restore_behind(dir.path(), None), Some(7));
    // Another restore, by a clock behind the first one's.
    assert!(restored_since(dir.path(), &copy("06", "1", Some(5))));
  }

  #[test]
  fn a_restore_taken_by_an_earlier_app_is_not_taken_again() {
    let dir = TempDir::new().unwrap();
    let restored = SyncManifest {
      restored_at: Some(7),
      ..manifest_at("2026-02-03T00:00:00Z", &[("profile/a", "1")])
    };
    save_synced(dir.path(), &restored, &restored).unwrap();
    fs::remove_file(restored_path(dir.path())).unwrap();
    assert!(!restored_since(dir.path(), &restored));
  }

  #[test]
  fn a_manifest_names_its_restore_only_when_there_was_one() {
    let mut manifest = manifest_at("2026-02-03T00:00:00Z", &[]);
    assert!(!serde_json::to_string(&manifest)
      .unwrap()
      .contains("restored"));
    manifest.restored_at = Some(1_798_000_000_123);
    let text = serde_json::to_string(&manifest).unwrap();
    assert!(text.contains("\"restoredAt\":1798000000123"), "{text}");
    let read: SyncManifest = serde_json::from_str(&text).unwrap();
    assert_eq!(read.restored_at, manifest.restored_at);
  }

  #[test]
  fn a_profile_remembers_a_bounded_number_of_copies() {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join(".donut-sync")).unwrap();
    let copy = |n: usize| manifest_at("2026-02-01T00:00:00Z", &[("profile/a", &n.to_string())]);
    for n in 0..=SEEN_COPIES {
      note_seen(dir.path(), &copy(n)).unwrap();
    }
    assert!(!server_went_back(dir.path(), &copy(0)));
    assert!(server_went_back(dir.path(), &copy(1)));
    assert!(server_went_back(dir.path(), &copy(SEEN_COPIES)));
  }

  #[test]
  fn without_a_record_of_the_last_sync_timestamps_decide() {
    let dir = TempDir::new().unwrap();
    let local = manifest_at("2024-01-01T00:00:00Z", &[("profile/a", "1")]);
    let remote = manifest_at("2025-01-01T00:00:00Z", &[("profile/a", "2")]);
    assert_eq!(
      changed_since_sync(dir.path(), &local, &remote),
      Changed::Unknown
    );
    assert_eq!(Changed::Unknown.bias(), DiffBias::Auto);
  }
}
