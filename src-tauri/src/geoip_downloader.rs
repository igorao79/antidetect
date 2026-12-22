use crate::browser::{GithubAsset, GithubRelease};
use crate::events;
use crate::profile::manager::ProfileManager;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::fs;
use tokio::io::AsyncWriteExt;

const MMDB_REPO: &str = "P3TERX/GeoLite.mmdb";

/// GitHub allows an address 60 unsigned requests an hour, shared by everyone
/// behind it, so one answer about the releases, good or bad, is kept this long.
const LOOKUP_PAUSE: Duration = Duration::from_secs(10 * 60);
/// The longest a refusal keeps the app from asking again.
const LONGEST_PAUSE: Duration = Duration::from_secs(6 * 60 * 60);
/// A request that never reached GitHub counts against no limit.
const UNREACHABLE_PAUSE: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeoIPDownloadProgress {
  pub stage: String, // "downloading", "completed", "failed"
  pub percentage: f64,
  pub message: String,
  // Extra fields to mirror browser download progress payload
  pub downloaded_bytes: Option<u64>,
  pub total_bytes: Option<u64>,
  pub speed_bytes_per_sec: Option<f64>,
  pub eta_seconds: Option<f64>,
}

static DOWNLOAD_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

/// The one download slot. It is freed when the download ends in any way, a
/// caller that stopped waiting for it included.
struct DownloadSlot;

impl DownloadSlot {
  fn take() -> Option<Self> {
    DOWNLOAD_IN_PROGRESS
      .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
      .is_ok()
      .then_some(Self)
  }
}

impl Drop for DownloadSlot {
  fn drop(&mut self) {
    DOWNLOAD_IN_PROGRESS.store(false, Ordering::SeqCst);
  }
}

/// A file as it was published.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Published {
  url: String,
  size: u64,
  /// `None` only for the files the E2E suite serves itself.
  sha256: Option<String>,
}

/// The files of one release.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Databases {
  tag: Option<String>,
  city: Published,
  asn: Option<Published>,
}

/// What GitHub last said about the releases, and until when that holds.
struct Lookup {
  until: Instant,
  answer: Result<Databases, String>,
}

pub struct GeoIPDownloader {
  client: Client,
  releases_url: String,
  lookup: Mutex<Option<Lookup>>,
}

/// How long to leave GitHub alone after it refused: what it asks for, within
/// bounds. A refusal that names no time gets an hour, the length of its limit.
fn refusal_pause(headers: &reqwest::header::HeaderMap, now_unix: u64) -> Duration {
  let number = |name: &str| headers.get(name)?.to_str().ok()?.trim().parse::<u64>().ok();
  let seconds = number("retry-after")
    .or_else(|| number("x-ratelimit-reset").map(|reset| reset.saturating_sub(now_unix)))
    .unwrap_or(60 * 60);
  Duration::from_secs(seconds).clamp(LOOKUP_PAUSE, LONGEST_PAUSE)
}

/// How the files are checked before they replace the ones in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DatabaseKind {
  City,
  Asn,
}

impl DatabaseKind {
  /// What the file's own metadata names it, e.g. `GeoLite2-City`.
  fn type_suffix(self) -> &'static str {
    match self {
      Self::City => "City",
      Self::Asn => "ASN",
    }
  }
}

/// A finished download that is not the database it claims to be: cut short,
/// an error page, or another file. It never replaces the file in use.
fn verify_database(
  path: &std::path::Path,
  kind: DatabaseKind,
  published: &Published,
) -> Result<(), String> {
  let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
  if published.size > 0 && size != published.size {
    return Err(format!(
      "size {size} differs from the published {}",
      published.size
    ));
  }
  if let Some(expected) = &published.sha256 {
    let actual = crate::checksum::sha256_file(path).map_err(|e| e.to_string())?;
    if !actual.eq_ignore_ascii_case(expected) {
      return Err(format!("SHA-256 {actual} differs from the published one"));
    }
  }
  let reader = maxminddb::Reader::open_readfile(path).map_err(|e| e.to_string())?;
  let database_type = &reader.metadata().database_type;
  if !database_type.ends_with(kind.type_suffix()) {
    return Err(format!("the file is a {database_type} database"));
  }
  Ok(())
}

impl GeoIPDownloader {
  fn new() -> Self {
    // A stalled connection must not hold the one download slot or its toast
    // for long. The overall limit leaves room for a 60 MB file on a slow link.
    let client = Client::builder()
      .connect_timeout(std::time::Duration::from_secs(30))
      .read_timeout(std::time::Duration::from_secs(60))
      .timeout(std::time::Duration::from_secs(30 * 60))
      .build()
      .unwrap_or_else(|_| Client::new());
    Self {
      client,
      releases_url: format!("https://api.github.com/repos/{MMDB_REPO}/releases"),
      lookup: Mutex::new(None),
    }
  }

  pub fn instance() -> &'static GeoIPDownloader {
    &GEOIP_DOWNLOADER
  }

  #[cfg(test)]
  fn asking(releases_url: String) -> Self {
    Self {
      client: Client::new(),
      releases_url,
      lookup: Mutex::new(None),
    }
  }

  fn get_cache_dir() -> PathBuf {
    crate::app_dirs::cache_dir()
  }

  pub fn get_mmdb_file_path() -> Result<PathBuf, Box<dyn std::error::Error + Send + Sync>> {
    Ok(Self::get_cache_dir().join("GeoLite2-City.mmdb"))
  }

  /// Where the autonomous-system database lives. It is the only MaxMind file
  /// that carries an organisation for an address, which is what a proxy check
  /// reports as the exit's ISP; the city database has no such field. Same
  /// release, same publisher, fetched by the same code — it is simply a second
  /// asset off the download the city database already comes from.
  pub fn get_asn_mmdb_file_path() -> Result<PathBuf, Box<dyn std::error::Error + Send + Sync>> {
    Ok(Self::get_cache_dir().join("GeoLite2-ASN.mmdb"))
  }

  fn get_release_path() -> PathBuf {
    crate::app_dirs::cache_dir().join("geoip_release")
  }

  /// The release the files in place came from, so an unchanged release is not
  /// downloaded again.
  fn installed_release() -> Option<String> {
    std::fs::read_to_string(Self::get_release_path())
      .ok()
      .map(|tag| tag.trim().to_string())
      .filter(|tag| !tag.is_empty())
  }

  fn asn_missing() -> bool {
    Self::get_asn_mmdb_file_path().map_or(true, |path| !path.exists())
  }

  pub fn is_geoip_database_available() -> bool {
    if let Ok(mmdb_path) = Self::get_mmdb_file_path() {
      mmdb_path.exists()
    } else {
      false
    }
  }

  fn get_timestamp_path() -> PathBuf {
    crate::app_dirs::cache_dir().join("geoip_last_download")
  }

  fn is_geoip_stale() -> bool {
    let timestamp_path = Self::get_timestamp_path();
    let Ok(content) = std::fs::read_to_string(&timestamp_path) else {
      return true;
    };
    let Ok(timestamp) = content.trim().parse::<u64>() else {
      return true;
    };
    let now = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .unwrap_or_default()
      .as_secs();
    const SEVEN_DAYS: u64 = 7 * 24 * 60 * 60;
    now.saturating_sub(timestamp) > SEVEN_DAYS
  }

  /// Check if GeoIP database is missing or stale for fingerprint geo
  /// (Wayfern and Camoufox).
  pub fn check_missing_geoip_database(
    &self,
  ) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    let profiles = ProfileManager::instance()
      .list_profiles()
      .map_err(|e| format!("Failed to list profiles: {e}"))?;

    let needs_geoip = profiles
      .iter()
      .any(|profile| matches!(profile.browser.as_str(), "wayfern" | "camoufox" | "fury"));

    if needs_geoip {
      return Ok(
        !Self::is_geoip_database_available() || Self::is_geoip_stale() || Self::asn_missing(),
      );
    }

    Ok(false)
  }

  fn find_mmdb_asset<'a>(release: &'a GithubRelease, suffix: &str) -> Option<&'a GithubAsset> {
    release
      .assets
      .iter()
      .find(|asset| asset.name.ends_with(suffix))
  }

  /// The newest published release that has a City database.
  fn pick_release(releases: &[GithubRelease]) -> Option<&GithubRelease> {
    releases
      .iter()
      .filter(|release| !release.prerelease)
      .find(|release| Self::find_mmdb_asset(release, "-City.mmdb").is_some())
  }

  fn write_timestamp() {
    let now = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .unwrap_or_default()
      .as_secs();
    let path = Self::get_timestamp_path();
    if let Some(parent) = path.parent() {
      let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, now.to_string());
  }

  pub async fn download_geoip_database(
    &self,
    _app_handle: &tauri::AppHandle,
  ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let Some(_slot) = DownloadSlot::take() else {
      log::debug!("GeoIP download already running");
      return Ok(());
    };
    let result = self.download_geoip_database_inner().await;
    // The progress toast stays until this ends it.
    if result.is_err() {
      let _ = events::emit(
        "geoip-download-progress",
        GeoIPDownloadProgress {
          stage: "failed".to_string(),
          percentage: 0.0,
          message: "GeoIP database download failed".to_string(),
          downloaded_bytes: None,
          total_bytes: None,
          speed_bytes_per_sec: None,
          eta_seconds: None,
        },
      );
    }
    result
  }

  /// How long until another attempt can end differently from the last one.
  pub fn retry_after(&self) -> Duration {
    let lookup = self.lookup.lock().unwrap_or_else(|e| e.into_inner());
    match &*lookup {
      Some(Lookup {
        until,
        answer: Err(_),
      }) => until.saturating_duration_since(Instant::now()),
      _ => UNREACHABLE_PAUSE,
    }
  }

  fn remember(&self, answer: Result<Databases, String>, pause: Duration) {
    *self.lookup.lock().unwrap_or_else(|e| e.into_inner()) = Some(Lookup {
      until: Instant::now() + pause,
      answer,
    });
  }

  /// The files of the newest release, asked of GitHub at most once per
  /// `LOOKUP_PAUSE`.
  async fn published_databases(
    &self,
  ) -> Result<Databases, Box<dyn std::error::Error + Send + Sync>> {
    let known = {
      let lookup = self.lookup.lock().unwrap_or_else(|e| e.into_inner());
      lookup
        .as_ref()
        .filter(|lookup| lookup.until > Instant::now())
        .map(|lookup| lookup.answer.clone())
    };
    if let Some(answer) = known {
      return answer.map_err(Into::into);
    }
    let (answer, pause) = self.fetch_databases().await;
    if let Err(e) = &answer {
      log::warn!(
        "GeoIP release lookup failed retry_s={} err=\"{}\"",
        pause.as_secs(),
        crate::log_redaction::text(e)
      );
    }
    self.remember(answer.clone(), pause);
    answer.map_err(Into::into)
  }

  /// One request to GitHub, and how long its answer holds.
  async fn fetch_databases(&self) -> (Result<Databases, String>, Duration) {
    let response = match self
      .client
      .get(&self.releases_url)
      .header("User-Agent", "Mozilla/5.0 (compatible; donutbrowser)")
      .send()
      .await
    {
      Ok(response) => response,
      Err(e) => return (Err(e.to_string()), UNREACHABLE_PAUSE),
    };
    let status = response.status();
    if !status.is_success() {
      let refused = matches!(status.as_u16(), 403 | 429);
      let pause = if refused {
        refusal_pause(response.headers(), crate::proxy_manager::now_secs())
      } else {
        LOOKUP_PAUSE
      };
      return (Err(format!("GitHub answered HTTP {status}")), pause);
    }
    match response.json::<Vec<GithubRelease>>().await {
      Ok(releases) => (Self::databases_of(&releases), LOOKUP_PAUSE),
      Err(e) => (Err(e.to_string()), UNREACHABLE_PAUSE),
    }
  }

  fn databases_of(releases: &[GithubRelease]) -> Result<Databases, String> {
    let release =
      Self::pick_release(releases).ok_or("No compatible GeoIP database release found")?;
    let city = Self::find_mmdb_asset(release, "-City.mmdb")
      .ok_or("No compatible GeoIP database asset found")?;
    Ok(Databases {
      tag: Some(release.tag_name.clone()),
      city: Self::published(city)?,
      // It only names the exit's provider, so a launch never fails over it.
      asn: Self::find_mmdb_asset(release, "-ASN.mmdb").and_then(|asset| {
        Self::published(asset)
          .inspect_err(|e| log::warn!("GeoIP ASN database skipped err=\"{e}\""))
          .ok()
      }),
    })
  }

  /// An asset with the digest GitHub took of it. One without is not used:
  /// nothing would tell a changed file from the published one.
  fn published(asset: &GithubAsset) -> Result<Published, String> {
    let sha256 = asset
      .digest
      .as_deref()
      .and_then(|digest| digest.strip_prefix("sha256:"))
      .filter(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
      .ok_or_else(|| format!("GitHub reports no SHA-256 for {}", asset.name))?;
    Ok(Published {
      url: asset.browser_download_url.clone(),
      size: asset.size,
      sha256: Some(sha256.to_string()),
    })
  }

  /// The files the E2E suite serves in place of GitHub's.
  #[cfg(feature = "e2e")]
  fn fixture_databases() -> Option<Databases> {
    let fixture = |name: &str| {
      std::env::var(name)
        .ok()
        .filter(|url| !url.is_empty())
        .map(|url| Published {
          url,
          size: 0,
          sha256: None,
        })
    };
    Some(Databases {
      tag: None,
      city: fixture("DONUT_E2E_GEOIP_DOWNLOAD_URL")?,
      asn: fixture("DONUT_E2E_GEOIP_ASN_DOWNLOAD_URL"),
    })
  }

  #[cfg(not(feature = "e2e"))]
  fn fixture_databases() -> Option<Databases> {
    None
  }

  async fn download_geoip_database_inner(
    &self,
  ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let databases = match Self::fixture_databases() {
      Some(fixtures) => fixtures,
      None => match self.published_databases().await {
        Ok(published) => published,
        // The files in place go on serving until GitHub answers again.
        Err(_) if Self::is_geoip_database_available() => return Ok(()),
        Err(e) => return Err(e),
      },
    };
    let Databases {
      tag: release_tag,
      city,
      asn,
    } = databases;

    // Emit initial progress
    let _ = events::emit(
      "geoip-download-progress",
      GeoIPDownloadProgress {
        stage: "downloading".to_string(),
        percentage: 0.0,
        message: "Starting GeoIP database download".to_string(),
        downloaded_bytes: Some(0),
        total_bytes: None,
        speed_bytes_per_sec: Some(0.0),
        eta_seconds: None,
      },
    );

    // The same release as the files in place: nothing to fetch but a missing
    // ASN file. A 60 MB file is not downloaded again to learn that.
    let city_current = release_tag.is_some()
      && release_tag == Self::installed_release()
      && Self::is_geoip_database_available();
    if city_current {
      Self::write_timestamp();
      if let (true, Some(asn)) = (Self::asn_missing(), &asn) {
        if let Err(e) = self.download_asn_database(asn).await {
          log::warn!(
            "GeoIP ASN database download failed err=\"{}\"",
            crate::log_redaction::text(&e.to_string())
          );
        }
      }
      log::debug!("GeoIP database already current, download skipped");
      let _ = events::emit(
        "geoip-download-progress",
        GeoIPDownloadProgress {
          stage: "completed".to_string(),
          percentage: 100.0,
          message: "GeoIP database is current".to_string(),
          downloaded_bytes: None,
          total_bytes: None,
          speed_bytes_per_sec: None,
          eta_seconds: None,
        },
      );
      return Ok(());
    }

    // Create cache directory
    let cache_dir = Self::get_cache_dir();
    fs::create_dir_all(&cache_dir).await?;

    let mmdb_path = Self::get_mmdb_file_path()?;

    // Always download to a temp file first, then atomically rename.
    // This prevents corruption if the app is closed mid-download.
    let temp_path = mmdb_path.with_extension("mmdb.downloading");

    // Remove any leftover temp file from a previous interrupted download
    let _ = fs::remove_file(&temp_path).await;

    // Download the file
    let response = self.client.get(&city.url).send().await?;

    if !response.status().is_success() {
      return Err(
        format!(
          "Failed to download GeoIP database: HTTP {}",
          response.status()
        )
        .into(),
      );
    }

    let total_size = response.content_length().unwrap_or(0);
    let mut downloaded: u64 = 0;
    let mut file = fs::File::create(&temp_path).await?;
    let mut stream = response.bytes_stream();

    use futures_util::StreamExt;
    let start_time = Instant::now();
    let mut last_update = Instant::now();
    while let Some(chunk) = stream.next().await {
      let chunk = chunk?;
      downloaded += chunk.len() as u64;
      file.write_all(&chunk).await?;

      let now = Instant::now();
      if now.duration_since(last_update).as_millis() >= 100 {
        let elapsed = start_time.elapsed().as_secs_f64();
        let speed = if elapsed > 0.0 {
          downloaded as f64 / elapsed
        } else {
          0.0
        };
        let percentage = if total_size > 0 {
          (downloaded as f64 / total_size as f64) * 100.0
        } else {
          0.0
        };
        let eta = if speed > 0.0 && total_size > 0 {
          Some((total_size.saturating_sub(downloaded)) as f64 / speed)
        } else {
          None
        };

        let _ = events::emit(
          "geoip-download-progress",
          GeoIPDownloadProgress {
            stage: "downloading".to_string(),
            percentage,
            message: format!("Downloaded {downloaded} / {total_size} bytes"),
            downloaded_bytes: Some(downloaded),
            total_bytes: Some(total_size),
            speed_bytes_per_sec: Some(speed),
            eta_seconds: eta,
          },
        );
        last_update = now;
      }
    }

    // On disk before the rename makes it the file in use.
    file.flush().await?;
    file.sync_all().await?;
    drop(file);

    if let Err(reason) = verify_database(&temp_path, DatabaseKind::City, &city) {
      let _ = fs::remove_file(&temp_path).await;
      let failure = format!("Downloaded GeoIP database failed verification: {reason}");
      // Fetching the same 50 MB again at once would only repeat it.
      if city.sha256.is_some() {
        self.remember(Err(failure.clone()), LOOKUP_PAUSE);
      }
      return Err(failure.into());
    }

    // Atomically replace the old database with the new one
    fs::rename(&temp_path, &mmdb_path).await?;
    Self::write_timestamp();
    if let Some(tag) = &release_tag {
      let _ = fs::write(Self::get_release_path(), tag).await;
    }
    log::info!(
      "GeoIP database updated release={} bytes={downloaded}",
      release_tag.as_deref().unwrap_or("fixture")
    );

    // The autonomous-system database, best effort. It only feeds the exit
    // organisation a proxy check reports, so a failure here must never fail
    // the download that fingerprint geolocation actually depends on.
    if let Some(asn) = &asn {
      if let Err(e) = self.download_asn_database(asn).await {
        log::warn!(
          "GeoIP ASN database download failed err=\"{}\"",
          crate::log_redaction::text(&e.to_string())
        );
      }
    }

    // Emit completion
    let _ = events::emit(
      "geoip-download-progress",
      GeoIPDownloadProgress {
        stage: "completed".to_string(),
        percentage: 100.0,
        message: "GeoIP database download completed".to_string(),
        downloaded_bytes: Some(downloaded),
        total_bytes: Some(total_size),
        speed_bytes_per_sec: Some(0.0),
        eta_seconds: Some(0.0),
      },
    );

    Ok(())
  }

  /// Fetch the ASN database to a temp file and rename it into place, so a
  /// half-written file is never left where a lookup would read it.
  async fn download_asn_database(
    &self,
    asn: &Published,
  ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let path = Self::get_asn_mmdb_file_path()?;
    let temp_path = path.with_extension("mmdb.downloading");
    let _ = fs::remove_file(&temp_path).await;

    let response = self.client.get(&asn.url).send().await?;
    if !response.status().is_success() {
      return Err(format!("HTTP {}", response.status()).into());
    }

    let mut file = fs::File::create(&temp_path).await?;
    let mut stream = response.bytes_stream();
    use futures_util::StreamExt;
    while let Some(chunk) = stream.next().await {
      file.write_all(&chunk?).await?;
    }
    file.flush().await?;
    file.sync_all().await?;
    drop(file);

    if let Err(reason) = verify_database(&temp_path, DatabaseKind::Asn, asn) {
      let _ = fs::remove_file(&temp_path).await;
      return Err(format!("failed verification: {reason}").into());
    }
    fs::rename(&temp_path, &path).await?;
    Ok(())
  }
}

#[tauri::command]
pub fn check_missing_geoip_database() -> Result<bool, String> {
  let geoip_downloader = GeoIPDownloader::instance();
  geoip_downloader
    .check_missing_geoip_database()
    .map_err(|e| crate::coded_failure("GEOIP_DOWNLOAD_FAILED", e))
}

// Global singleton instance
static GEOIP_DOWNLOADER: std::sync::LazyLock<GeoIPDownloader> =
  std::sync::LazyLock::new(GeoIPDownloader::new);

#[cfg(test)]
mod tests {
  use super::*;
  use crate::browser::GithubRelease;
  use wiremock::matchers::{method, path};
  use wiremock::{Mock, MockServer, ResponseTemplate};

  fn create_mock_release() -> GithubRelease {
    GithubRelease {
      tag_name: "v1.0.0".to_string(),
      name: "Test Release".to_string(),
      body: Some("Test release body".to_string()),
      published_at: "2023-01-01T00:00:00Z".to_string(),
      created_at: Some("2023-01-01T00:00:00Z".to_string()),
      html_url: Some("https://example.com/release".to_string()),
      tarball_url: Some("https://example.com/tarball".to_string()),
      zipball_url: Some("https://example.com/zipball".to_string()),
      draft: false,
      prerelease: false,
      is_nightly: false,
      id: Some(1),
      node_id: Some("test_node_id".to_string()),
      target_commitish: None,
      assets: vec![crate::browser::GithubAsset {
        id: Some(1),
        node_id: Some("test_asset_node_id".to_string()),
        name: "GeoLite2-City.mmdb".to_string(),
        digest: Some(format!("sha256:{}", "ab".repeat(32))),
        label: None,
        content_type: Some("application/octet-stream".to_string()),
        state: Some("uploaded".to_string()),
        size: 1024,
        download_count: Some(0),
        created_at: Some("2023-01-01T00:00:00Z".to_string()),
        updated_at: Some("2023-01-01T00:00:00Z".to_string()),
        browser_download_url: "https://example.com/GeoLite2-City.mmdb".to_string(),
      }],
    }
  }

  async fn github(answer: ResponseTemplate, requests: u64) -> (MockServer, GeoIPDownloader) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
      .and(path("/releases"))
      .respond_with(answer)
      .expect(requests)
      .mount(&server)
      .await;
    let downloader = GeoIPDownloader::asking(format!("{}/releases", server.uri()));
    (server, downloader)
  }

  #[tokio::test]
  async fn github_is_asked_once_for_several_downloads() {
    let answer = ResponseTemplate::new(200).set_body_json(vec![create_mock_release()]);
    let (_server, downloader) = github(answer, 1).await;
    for _ in 0..5 {
      let found = downloader.published_databases().await.unwrap();
      assert_eq!(found.tag.as_deref(), Some("v1.0.0"));
      assert_eq!(found.city.sha256, Some("ab".repeat(32)));
    }
  }

  #[tokio::test]
  async fn a_refusal_is_not_asked_again_before_its_time() {
    let answer = ResponseTemplate::new(403).insert_header("retry-after", "1800");
    let (_server, downloader) = github(answer, 1).await;
    for _ in 0..5 {
      assert!(downloader.published_databases().await.is_err());
    }
    let wait = downloader.retry_after().as_secs();
    assert!((1700..=1800).contains(&wait), "{wait}");
  }

  #[tokio::test]
  async fn a_refused_lookup_leaves_the_files_in_place_in_use() {
    let tmp = tempfile::TempDir::new().unwrap();
    let _guard = crate::app_dirs::set_test_cache_dir(tmp.path().to_path_buf());
    let (_server, downloader) = github(ResponseTemplate::new(429), 1).await;
    assert!(downloader.download_geoip_database_inner().await.is_err());
    let file = GeoIPDownloader::get_mmdb_file_path().unwrap();
    std::fs::write(&file, "older").unwrap();
    assert!(downloader.download_geoip_database_inner().await.is_ok());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "older");
  }

  #[test]
  fn a_refusal_waits_as_long_as_it_asks_within_bounds() {
    let headers = |name: &'static str, value: &str| {
      let mut headers = reqwest::header::HeaderMap::new();
      headers.insert(name, value.parse().unwrap());
      headers
    };
    let pause = |headers| refusal_pause(&headers, 1_000).as_secs();
    assert_eq!(pause(headers("retry-after", "1200")), 1200);
    assert_eq!(pause(headers("x-ratelimit-reset", "2800")), 1800);
    assert_eq!(pause(headers("retry-after", "5")), LOOKUP_PAUSE.as_secs());
    assert_eq!(
      pause(headers("retry-after", "999999")),
      LONGEST_PAUSE.as_secs()
    );
    assert_eq!(pause(reqwest::header::HeaderMap::new()), 3600);
  }

  #[test]
  fn the_download_slot_is_free_again_after_an_abandoned_download() {
    let slot = DownloadSlot::take().expect("no other test downloads");
    assert!(DownloadSlot::take().is_none());
    drop(slot);
    assert!(DownloadSlot::take().is_some());
  }

  #[test]
  fn a_release_whose_city_file_has_no_digest_is_not_used() {
    let mut release = create_mock_release();
    release.assets[0].digest = None;
    let refused = GeoIPDownloader::databases_of(&[release]).unwrap_err();
    assert!(refused.contains("SHA-256"), "{refused}");
  }

  #[test]
  fn test_find_city_mmdb_asset() {
    let release = create_mock_release();
    let asset = GeoIPDownloader::find_mmdb_asset(&release, "-City.mmdb");
    assert_eq!(
      asset.map(|asset| asset.browser_download_url.as_str()),
      Some("https://example.com/GeoLite2-City.mmdb")
    );
  }

  #[test]
  fn test_find_city_mmdb_asset_not_found() {
    let mut release = create_mock_release();
    release.assets[0].name = "wrong-file.txt".to_string();
    assert!(GeoIPDownloader::find_mmdb_asset(&release, "-City.mmdb").is_none());
  }

  #[test]
  fn a_prerelease_or_a_release_without_a_city_file_is_skipped() {
    let mut prerelease = create_mock_release();
    prerelease.tag_name = "pre".to_string();
    prerelease.prerelease = true;
    let mut empty = create_mock_release();
    empty.tag_name = "empty".to_string();
    empty.assets.clear();
    let releases = vec![prerelease, empty, create_mock_release()];
    assert_eq!(
      GeoIPDownloader::pick_release(&releases).map(|r| r.tag_name.as_str()),
      Some("v1.0.0")
    );
  }

  #[test]
  fn a_file_that_is_not_the_database_never_replaces_the_one_in_use() {
    let dir = tempfile::tempdir().unwrap();
    let page = dir.path().join("City.mmdb.downloading");
    std::fs::write(&page, b"<html>rate limited</html>").unwrap();
    let refused = |size, sha256: Option<String>| {
      let published = Published {
        url: String::new(),
        size,
        sha256,
      };
      verify_database(&page, DatabaseKind::City, &published).unwrap_err()
    };
    assert!(!refused(0, None).contains("differs"));
    assert!(!refused(25, None).contains("differs"));
    assert!(refused(999, None).contains("differs"));
    let same = crate::checksum::sha256_file(&page).unwrap();
    assert!(!refused(25, Some(same)).contains("SHA-256"));
    assert!(refused(25, Some("ab".repeat(32))).contains("SHA-256"));
  }

  #[test]
  fn test_get_cache_dir() {
    let cache_dir = GeoIPDownloader::get_cache_dir();
    assert!(!cache_dir.as_os_str().is_empty());
  }

  #[test]
  fn test_get_mmdb_file_path() {
    let mmdb_path = GeoIPDownloader::get_mmdb_file_path();
    assert!(mmdb_path.is_ok());

    let path = mmdb_path.unwrap();
    assert!(path.to_string_lossy().ends_with("GeoLite2-City.mmdb"));
  }

  #[test]
  fn test_is_geoip_stale() {
    let tmp = tempfile::TempDir::new().unwrap();
    let _guard = crate::app_dirs::set_test_cache_dir(tmp.path().to_path_buf());

    // No timestamp file → stale
    assert!(GeoIPDownloader::is_geoip_stale());

    let timestamp_path = GeoIPDownloader::get_timestamp_path();
    std::fs::create_dir_all(timestamp_path.parent().unwrap()).unwrap();

    // Recent timestamp → not stale
    let now = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .unwrap()
      .as_secs();
    std::fs::write(&timestamp_path, now.to_string()).unwrap();
    assert!(!GeoIPDownloader::is_geoip_stale());

    // 8 days ago → stale
    let eight_days_ago = now - 8 * 24 * 60 * 60;
    std::fs::write(&timestamp_path, eight_days_ago.to_string()).unwrap();
    assert!(GeoIPDownloader::is_geoip_stale());
  }

  #[test]
  fn test_is_geoip_database_available() {
    // Test that the function works correctly regardless of file system state.
    // This test only verifies the function doesn't panic and returns a boolean.
    // We cannot reliably compare is_available to file existence due to potential
    // race conditions with other tests that modify environment variables.
    let _is_available = GeoIPDownloader::is_geoip_database_available();

    // Verify the function logic by checking if the path resolution works
    let mmdb_path_result = GeoIPDownloader::get_mmdb_file_path();
    assert!(
      mmdb_path_result.is_ok(),
      "Should be able to get MMDB file path"
    );

    let mmdb_path = mmdb_path_result.unwrap();
    assert!(
      mmdb_path.to_string_lossy().ends_with("GeoLite2-City.mmdb"),
      "Path should end with expected filename"
    );
  }
}
