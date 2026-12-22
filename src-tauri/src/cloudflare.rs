//! Cloudflare account generation through the app (fork).
//!
//! One run: a proxy from the proxy generator, a mailbox from mailhub, a
//! Camoufox profile driven over WebDriver BiDi by `scripts/cloudflare-signup`,
//! then the account (email, password, API key and token) is kept in one file of
//! the app's data directory, sealed with the vault key. The pipeline itself
//! lives in that script, which a release does not carry: the page is offered
//! only where the script is found (`cloudflare_available`). This module owns
//! its settings, its process and the account list.

use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use tauri::AppHandle;

const ACCOUNTS_FILE: &str = "cloudflare_accounts.dat";
const ACCOUNTS_MAGIC: &[u8; 6] = b"OWLCFA";
/// The unsealed list of builds up to 0.34.7, taken over on the first read.
const PLAIN_ACCOUNTS_FILE: &str = "cloudflare_accounts.json";
const REPORT_PREFIX: &str = "report-";
const SETTINGS_FILE: &str = "cloudflare_settings.json";
const SECRET_FILE: &str = "cloudflare_mailhub_secret";
const SECRET_MAGIC: &[u8; 6] = b"OWLCFH";
const PROGRESS_EVENT: &str = "cloudflare-progress";

static LOCK: Mutex<()> = Mutex::new(());
static RUNNING: AtomicBool = AtomicBool::new(false);

fn code(code: &str) -> String {
  crate::backend_error(code)
}

fn detail(code: &str, err: impl std::fmt::Display) -> String {
  crate::backend_error_with_detail(code, err)
}

fn now_secs() -> u64 {
  std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map(|d| d.as_secs())
    .unwrap_or_default()
}

fn data_dir() -> PathBuf {
  crate::app_dirs::data_subdir().join("cloudflare")
}

fn ensure_dir() -> Result<PathBuf, String> {
  let dir = data_dir();
  std::fs::create_dir_all(&dir).map_err(|e| detail("CLOUDFLARE_IO_FAILED", e))?;
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
      .map_err(|e| detail("CLOUDFLARE_IO_FAILED", e))?;
  }
  Ok(dir)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
  pub mailhub_key: String,
  pub proxy_uuid: Option<String>,
  pub script_path: Option<String>,
  pub country: Option<String>,
  pub ttl_minutes: Option<u32>,
  pub domain: Option<String>,
  /// How many generated proxies one run may try before giving up.
  pub attempts: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
  pub mailhub_key: String,
  pub has_secret: bool,
  pub proxy_uuid: Option<String>,
  pub script_path: Option<String>,
  pub country: Option<String>,
  pub ttl_minutes: Option<u32>,
  pub domain: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
  pub id: String,
  pub email: String,
  pub password: String,
  /// queued | running | verified | token | failed
  pub status: String,
  #[serde(default)]
  pub api_key: Option<String>,
  #[serde(default)]
  pub api_token: Option<String>,
  #[serde(default)]
  pub account_id: Option<String>,
  #[serde(default)]
  pub proxy_id: Option<String>,
  #[serde(default)]
  pub error: Option<String>,
  #[serde(default)]
  pub steps: Vec<String>,
  pub created_at: u64,
  #[serde(default)]
  pub finished_at: Option<u64>,
}

impl Account {
  /// Take over what a report holds and this account does not know yet.
  fn keep_from(&mut self, report: &Report) {
    let fill = |own: &mut Option<String>, reported: &Option<String>| {
      if own.is_none() {
        own.clone_from(reported);
      }
    };
    if self.email.is_empty() {
      self.email = report.email.clone().unwrap_or_default();
    }
    if self.password.is_empty() {
      self.password = report.password.clone().unwrap_or_default();
    }
    fill(&mut self.api_key, &report.api_key);
    fill(&mut self.api_token, &report.api_token);
    fill(&mut self.account_id, &report.account_id);
  }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct AccountFile {
  #[serde(default)]
  accounts: Vec<Account>,
}

fn read_settings() -> Result<Settings, String> {
  let path = data_dir().join(SETTINGS_FILE);
  let text = match std::fs::read_to_string(&path) {
    Ok(text) => text,
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Settings::default()),
    Err(e) => return Err(detail("CLOUDFLARE_SETTINGS_FAILED", e)),
  };
  serde_json::from_str(&text).map_err(|e| detail("CLOUDFLARE_SETTINGS_FAILED", e))
}

fn write_settings(settings: &Settings) -> Result<(), String> {
  let dir = ensure_dir()?;
  let text =
    serde_json::to_string_pretty(settings).map_err(|e| detail("CLOUDFLARE_SETTINGS_FAILED", e))?;
  crate::app_dirs::write_owner_only(&dir.join(SETTINGS_FILE), text.as_bytes())
    .map_err(|e| detail("CLOUDFLARE_SETTINGS_FAILED", e))
}

fn read_secret() -> Result<Option<String>, String> {
  crate::vault::open(&data_dir().join(SECRET_FILE), SECRET_MAGIC)
}

fn write_secret(secret: &str) -> Result<(), String> {
  ensure_dir()?;
  crate::vault::seal(&data_dir().join(SECRET_FILE), SECRET_MAGIC, secret)
}

/// The stored accounts. What an earlier build left unsealed, its list and the
/// reports of its runs, is taken over first and then removed.
fn read_accounts() -> Result<Vec<Account>, String> {
  let failed = |e: String| detail("CLOUDFLARE_ACCOUNTS_FAILED", e);
  let path = data_dir().join(ACCOUNTS_FILE);
  let mut accounts = match crate::vault::open(&path, ACCOUNTS_MAGIC).map_err(failed)? {
    Some(text) => {
      serde_json::from_str::<AccountFile>(&text)
        .map_err(|e| failed(e.to_string()))?
        .accounts
    }
    // Not an empty list: the next write would replace what is there.
    None if path.exists() => return Err(failed("the file is damaged".to_string())),
    None => Vec::new(),
  };

  let plain = data_dir().join(PLAIN_ACCOUNTS_FILE);
  let unsealed = match std::fs::read_to_string(&plain) {
    Ok(text) => {
      serde_json::from_str::<AccountFile>(&text)
        .map_err(|e| failed(e.to_string()))?
        .accounts
    }
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
    Err(e) => return Err(failed(e.to_string())),
  };
  accounts.extend(
    unsealed
      .into_iter()
      .filter(|account| !accounts.iter().any(|known| known.id == account.id))
      .collect::<Vec<_>>(),
  );
  let reports = if RUNNING.load(Ordering::SeqCst) {
    Vec::new()
  } else {
    report_files(None)
  };
  for (id, path) in &reports {
    let account = accounts.iter_mut().find(|account| account.id == *id);
    if let (Some(account), Some(report)) = (account, read_report(path)) {
      account.keep_from(&report);
    }
  }
  if plain.exists() || !reports.is_empty() {
    write_accounts(&accounts)?;
    let left = reports.into_iter().map(|(_, path)| path).chain([plain]);
    for path in left {
      remove_unsealed(&path);
    }
  }
  Ok(accounts)
}

fn write_accounts(accounts: &[Account]) -> Result<(), String> {
  let dir = ensure_dir()?;
  let text = serde_json::to_string(&AccountFile {
    accounts: accounts.to_vec(),
  })
  .map_err(|e| detail("CLOUDFLARE_ACCOUNTS_FAILED", e))?;
  crate::vault::seal(&dir.join(ACCOUNTS_FILE), ACCOUNTS_MAGIC, &text)
    .map_err(|e| detail("CLOUDFLARE_ACCOUNTS_FAILED", e))
}

fn remove_unsealed(path: &Path) {
  match std::fs::remove_file(path) {
    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
      log::warn!("Unsealed Cloudflare file not removed err=\"{e}\"")
    }
    _ => {}
  }
}

/// The reports of finished or interrupted runs as `(account id, path)`, of one
/// account or of all.
fn report_files(account_id: Option<&str>) -> Vec<(String, PathBuf)> {
  std::fs::read_dir(data_dir())
    .into_iter()
    .flatten()
    .flatten()
    .filter_map(|entry| {
      let name = entry.file_name().into_string().ok()?;
      let run = name.strip_prefix(REPORT_PREFIX)?.strip_suffix(".json")?;
      let (id, _attempt) = run.rsplit_once("-a")?;
      Some((id.to_string(), entry.path()))
    })
    .filter(|(id, _)| account_id.is_none_or(|wanted| wanted == id))
    .collect()
}

fn read_report(path: &Path) -> Option<Report> {
  serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn update_account(id: &str, edit: impl FnOnce(&mut Account)) -> Result<Account, String> {
  let _guard = LOCK
    .lock()
    .map_err(|e| detail("CLOUDFLARE_ACCOUNTS_FAILED", e))?;
  let mut accounts = read_accounts()?;
  let account = accounts
    .iter_mut()
    .find(|account| account.id == id)
    .ok_or_else(|| code("CLOUDFLARE_ACCOUNT_NOT_FOUND"))?;
  edit(account);
  let updated = account.clone();
  write_accounts(&accounts)?;
  Ok(updated)
}

/// The Node binary the pipeline runs on. A GUI app does not inherit the
/// shell's PATH, so the login shell is asked first.
fn node_binary() -> Result<PathBuf, String> {
  if let Ok(path) = std::env::var("OWL_NODE") {
    let path = PathBuf::from(path);
    if path.is_file() {
      return Ok(path);
    }
  }
  for candidate in [
    "/opt/homebrew/bin/node",
    "/usr/local/bin/node",
    "/usr/bin/node",
  ] {
    let path = PathBuf::from(candidate);
    if path.is_file() {
      return Ok(path);
    }
  }
  let output = Command::new("/bin/zsh")
    .args(["-lc", "command -v node"])
    .output()
    .map_err(|e| detail("CLOUDFLARE_NODE_MISSING", e))?;
  let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
  if path.is_empty() {
    return Err(code("CLOUDFLARE_NODE_MISSING"));
  }
  Ok(PathBuf::from(path))
}

/// The pipeline script. A development build finds it in the repository; an
/// installed one where a person put the `cloudflare-signup` folder (or a link
/// to it), in this module's data folder.
fn script_path(settings: &Settings) -> Result<PathBuf, String> {
  let mut candidates = vec![data_dir().join("cloudflare-signup/signup.mjs")];
  if let Some(path) = settings
    .script_path
    .as_deref()
    .map(str::trim)
    .filter(|path| !path.is_empty())
  {
    candidates.push(PathBuf::from(path));
  }
  if let Ok(path) = std::env::var("OWL_CF_SCRIPT") {
    candidates.push(PathBuf::from(path));
  }
  #[cfg(debug_assertions)]
  if let Some(repository) = Path::new(env!("CARGO_MANIFEST_DIR")).parent() {
    candidates.push(repository.join("scripts/cloudflare-signup/signup.mjs"));
  }
  candidates
    .into_iter()
    .find(|path| path.is_file())
    .ok_or_else(|| code("CLOUDFLARE_SCRIPT_MISSING"))
}

fn status_from_line(line: &str) -> Option<&'static str> {
  let lower = line.to_lowercase();
  if lower.contains("mailbox:") {
    Some("mailbox")
  } else if lower.contains("proxy:") {
    Some("proxy")
  } else if lower.contains("profile:") {
    Some("profile")
  } else if lower.contains("browser:") {
    Some("browser")
  } else if lower.contains("turnstile:") {
    Some("signup")
  } else if lower.contains("submit:") {
    Some("submitted")
  } else if lower.contains("verification link") || lower.contains("email verification") {
    Some("email")
  } else if lower.contains("api key:") || lower.contains("api token") {
    Some("token")
  } else if lower.starts_with("done") || lower.contains("failed:") {
    Some("finished")
  } else {
    None
  }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
  #[serde(default)]
  email: Option<String>,
  #[serde(default)]
  password: Option<String>,
  #[serde(default)]
  outcome: Option<String>,
  #[serde(default)]
  api_key: Option<String>,
  #[serde(default)]
  api_token: Option<String>,
  #[serde(default)]
  account_id: Option<String>,
  #[serde(default)]
  error: Option<String>,
}

const MAILHUB_BASE: &str = "https://telemanager.online/mailhub";

/// Asks mailhub whether this key pair signs correctly, so a wrong secret is
/// refused at Save instead of failing every later run with INVALID_SIGNATURE.
async fn verify_mailhub_pair(key: &str, secret: &str) -> Result<(), String> {
  let timestamp = std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map(|d| d.as_millis())
    .unwrap_or_default();
  let mut query = serde_json::Map::new();
  query.insert(
    "_timestamp".to_string(),
    serde_json::Value::String(timestamp.to_string()),
  );
  let payload = serde_json::json!({
    "v": 2,
    "method": "GET",
    "path": "/api/v1/domains",
    "query": query,
    "body": serde_json::Map::<String, serde_json::Value>::new(),
  });
  let signature = crate::proxy_generator::client::sign(secret, &payload);
  let response = reqwest::Client::new()
    .get(format!(
      "{MAILHUB_BASE}/api/v1/domains?_timestamp={timestamp}"
    ))
    .header("X-Store-Key", key)
    .header("X-Signature", signature)
    .send()
    .await
    .map_err(|e| detail("CLOUDFLARE_MAILHUB_UNREACHABLE", e))?;
  if response.status().is_success() {
    Ok(())
  } else {
    Err(code("CLOUDFLARE_KEY_INVALID"))
  }
}

/// Whether this machine has the script the page needs.
#[tauri::command]
pub fn cloudflare_available() -> bool {
  read_settings().is_ok_and(|settings| script_path(&settings).is_ok())
}

#[tauri::command]
pub fn cloudflare_settings() -> Result<SettingsView, String> {
  let settings = read_settings()?;
  let secret = read_secret()?;
  Ok(SettingsView {
    mailhub_key: settings.mailhub_key,
    has_secret: secret.map(|s| !s.is_empty()).unwrap_or(false),
    proxy_uuid: settings.proxy_uuid,
    script_path: settings.script_path,
    country: settings.country,
    ttl_minutes: settings.ttl_minutes,
    domain: settings.domain,
  })
}

#[tauri::command]
pub async fn cloudflare_save_settings(
  mailhub_key: String,
  mailhub_secret: Option<String>,
  proxy_uuid: Option<String>,
  script_path: Option<String>,
  country: Option<String>,
  ttl_minutes: Option<u32>,
  domain: Option<String>,
) -> Result<SettingsView, String> {
  let mut settings = read_settings()?;
  settings.mailhub_key = mailhub_key.trim().to_string();
  settings.proxy_uuid = proxy_uuid
    .map(|v| v.trim().to_string())
    .filter(|v| !v.is_empty());
  // The window chooses no program to run in an installed build; a path set
  // before stays.
  if cfg!(debug_assertions) {
    settings.script_path = script_path
      .map(|v| v.trim().to_string())
      .filter(|v| !v.is_empty());
  }
  settings.country = country
    .map(|v| v.trim().to_lowercase())
    .filter(|v| !v.is_empty());
  settings.ttl_minutes = ttl_minutes.filter(|v| *v > 0);
  settings.domain = domain
    .map(|v| v.trim().to_string())
    .filter(|v| !v.is_empty());

  let provided = mailhub_secret
    .as_deref()
    .map(str::trim)
    .filter(|secret| !secret.is_empty());
  if let Some(secret) = provided {
    let looks_like_secret = secret.len() == 64 && secret.chars().all(|c| c.is_ascii_hexdigit());
    if !looks_like_secret {
      return Err(code("CLOUDFLARE_SECRET_INVALID"));
    }
  }
  let secret = match provided {
    Some(secret) => Some(secret.to_string()),
    None => read_secret()?,
  };
  if !settings.mailhub_key.is_empty() {
    if let Some(secret) = secret.as_deref() {
      verify_mailhub_pair(&settings.mailhub_key, secret).await?;
    }
  }
  write_settings(&settings)?;
  if let Some(secret) = secret {
    write_secret(&secret)?;
  }
  cloudflare_settings()
}

#[tauri::command]
pub fn cloudflare_accounts() -> Result<Vec<Account>, String> {
  let _guard = LOCK
    .lock()
    .map_err(|e| detail("CLOUDFLARE_ACCOUNTS_FAILED", e))?;
  read_accounts()
}

#[tauri::command]
pub fn cloudflare_delete_account(id: String) -> Result<(), String> {
  let _guard = LOCK
    .lock()
    .map_err(|e| detail("CLOUDFLARE_ACCOUNTS_FAILED", e))?;
  let mut accounts = read_accounts()?;
  accounts.retain(|account| account.id != id);
  write_accounts(&accounts)?;
  for (_, report) in report_files(Some(&id)) {
    remove_unsealed(&report);
  }
  Ok(())
}

/// Runs one generation. The proxy comes from the generator unless the settings
/// name a stored proxy; the script then does the browser work and writes a
/// report this command turns into an account entry.
#[tauri::command]
pub async fn cloudflare_generate(app: AppHandle) -> Result<Account, String> {
  if RUNNING.swap(true, Ordering::SeqCst) {
    return Err(code("CLOUDFLARE_RUNNING"));
  }
  let result = generate_inner(&app).await;
  RUNNING.store(false, Ordering::SeqCst);
  result
}

fn read_pipe(pipe: Option<Box<dyn std::io::Read + Send>>, progress: bool, id: &str) -> Vec<String> {
  let mut lines = Vec::new();
  if let Some(pipe) = pipe {
    for line in BufReader::new(pipe).lines().map_while(Result::ok) {
      if progress {
        if let Some(status) = status_from_line(&line) {
          let _ = crate::events::emit(
            PROGRESS_EVENT,
            serde_json::json!({ "id": id, "status": status, "line": line }),
          );
        }
      }
      lines.push(line);
    }
  }
  lines
}

fn owl_base() -> String {
  if let Ok(port) = std::env::var("ANTIDETECT_LOCAL_API_PORT") {
    if !port.trim().is_empty() && port != "0" {
      return format!("http://127.0.0.1:{}", port.trim());
    }
  }
  "http://127.0.0.1:58888".to_string()
}

async fn generate_inner(app: &AppHandle) -> Result<Account, String> {
  let settings = read_settings()?;
  if settings.mailhub_key.trim().is_empty() {
    return Err(code("CLOUDFLARE_MAILHUB_MISSING"));
  }
  let secret = read_secret()?.ok_or_else(|| code("CLOUDFLARE_MAILHUB_MISSING"))?;
  let node = node_binary()?;
  let script = script_path(&settings)?;

  // A configured stored proxy is one exit and retrying it changes nothing; a
  // generated one is a different exit every time, so a failed Turnstile gets a
  // fresh proxy and another run.
  let generated = settings.proxy_uuid.is_none();
  let attempts = if generated {
    settings.attempts.unwrap_or(4).clamp(1, 8)
  } else {
    1
  };

  let id = uuid::Uuid::new_v4().to_string();
  let account = Account {
    id: id.clone(),
    email: String::new(),
    password: String::new(),
    status: "queued".to_string(),
    api_key: None,
    api_token: None,
    account_id: None,
    proxy_id: settings.proxy_uuid.clone(),
    error: None,
    steps: Vec::new(),
    created_at: now_secs(),
    finished_at: None,
  };
  {
    let _guard = LOCK
      .lock()
      .map_err(|e| detail("CLOUDFLARE_ACCOUNTS_FAILED", e))?;
    let mut accounts = read_accounts()?;
    accounts.insert(0, account.clone());
    write_accounts(&accounts)?;
  }

  let dir = ensure_dir()?;
  let mut last_error = String::from("the script produced no report");
  let mut last_report: Option<Report> = None;
  let mut last_tail: Vec<String> = Vec::new();

  for attempt in 1..=attempts {
    let mut proxy_id = settings.proxy_uuid.clone();
    if proxy_id.is_none() {
      let request = crate::proxy_generator::GenerateRequest {
        count: 1,
        countries_mode: settings.country.clone().map(|_| "only".to_string()),
        countries: settings.country.clone().into_iter().collect(),
        ttl_minutes: settings.ttl_minutes,
        name: Some(format!(
          "cf {} a{attempt}",
          id.chars().take(6).collect::<String>()
        )),
        note: Some("cloudflare signup".to_string()),
        protocol: Default::default(),
      };
      let proxies =
        match crate::proxy_generator::proxy_generator_generate(app.clone(), request).await {
          Ok(proxies) => proxies,
          Err(error) => {
            last_error = error;
            break;
          }
        };
      proxy_id = proxies.first().map(|proxy| proxy.id.clone());
      if proxy_id.is_none() {
        last_error = crate::backend_error("CLOUDFLARE_PROXY_FAILED");
        break;
      }
      let current_proxy = proxy_id.clone();
      update_account(&id, |account| account.proxy_id = current_proxy)?;
    }
    let proxy = proxy_id.clone().unwrap_or_default();

    let report_path = dir.join(format!("{REPORT_PREFIX}{id}-a{attempt}.json"));
    // Made here, so what the script writes into it is the owner's from the
    // first byte.
    crate::app_dirs::write_owner_only(&report_path, b"")
      .map_err(|e| detail("CLOUDFLARE_IO_FAILED", e))?;
    let mut args: Vec<String> = vec![
      script.to_string_lossy().to_string(),
      "--proxy-uuid".to_string(),
      proxy,
      "--os".to_string(),
      "win".to_string(),
      "--turnstile-timeout".to_string(),
      "90".to_string(),
      "--key-rounds".to_string(),
      "2".to_string(),
      "--key-wait".to_string(),
      "60".to_string(),
      "--report".to_string(),
      report_path.to_string_lossy().to_string(),
    ];
    if let Some(domain) = settings.domain.clone() {
      args.push("--domain".to_string());
      args.push(domain);
    }

    update_account(&id, |account| account.status = "running".to_string())?;
    let _ = crate::events::emit(
      PROGRESS_EVENT,
      serde_json::json!({ "id": id, "status": "running", "line": format!("attempt {attempt}/{attempts}") }),
    );

    let mut child = Command::new(&node)
      .args(&args)
      .env("MAILHUB_KEY", settings.mailhub_key.trim())
      .env("MAILHUB_SECRET", secret.trim())
      .env("OWL_BASE", owl_base())
      .env(
        crate::local_api_access::TOKEN_ENV,
        crate::local_api_access::token_for_own_scripts().unwrap_or_default(),
      )
      .env("PATH", std::env::var("PATH").unwrap_or_default())
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .spawn()
      .map_err(|e| detail("CLOUDFLARE_SPAWN_FAILED", e))?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_id = id.clone();
    let err_id = id.clone();
    let out_thread = std::thread::spawn(move || {
      read_pipe(
        stdout.map(|pipe| Box::new(pipe) as Box<dyn std::io::Read + Send>),
        true,
        &out_id,
      )
    });
    let err_thread = std::thread::spawn(move || {
      read_pipe(
        stderr.map(|pipe| Box::new(pipe) as Box<dyn std::io::Read + Send>),
        false,
        &err_id,
      )
    });
    let mut lines = out_thread.join().unwrap_or_default();
    lines.extend(err_thread.join().unwrap_or_default());
    let _ = child.wait();

    let report = read_report(&report_path);
    if let Some(report) = &report {
      update_account(&id, |account| account.keep_from(report))?;
    }
    remove_unsealed(&report_path);
    last_tail = lines.iter().rev().take(12).rev().cloned().collect();

    match report {
      Some(report)
        if report
          .outcome
          .clone()
          .unwrap_or_default()
          .starts_with("created") =>
      {
        last_report = Some(report);
        break;
      }
      Some(report) => {
        last_error = report
          .error
          .clone()
          .unwrap_or_else(|| "the run failed".to_string());
        last_report = Some(report);
        if attempt < attempts {
          let _ = crate::events::emit(
            PROGRESS_EVENT,
            serde_json::json!({ "id": id, "status": "turnstile", "line": format!("retry {attempt}/{attempts}: {last_error}") }),
          );
        }
      }
      None => {
        last_error = format!("the script produced no report: {}", last_tail.join(" / "));
        if attempt < attempts {
          let _ = crate::events::emit(
            PROGRESS_EVENT,
            serde_json::json!({ "id": id, "status": "running", "line": format!("retry {attempt}/{attempts}") }),
          );
        }
      }
    }
  }

  let report = last_report.unwrap_or(Report {
    email: None,
    password: None,
    outcome: Some("failed".to_string()),
    api_key: None,
    api_token: None,
    account_id: None,
    error: Some(last_error.clone()),
  });
  let token_ready = report.api_token.is_some();
  let outcome = report.outcome.clone().unwrap_or_default();
  let final_status = if outcome.starts_with("created") {
    if token_ready {
      "token"
    } else {
      "verified"
    }
  } else {
    "failed"
  };
  let updated = update_account(&id, |account| {
    account.email = report.email.clone().unwrap_or_default();
    account.password = report.password.clone().unwrap_or_default();
    account.api_key = report.api_key.clone();
    account.api_token = report.api_token.clone();
    account.account_id = report.account_id.clone();
    account.status = final_status.to_string();
    account.error = report.error.clone().or_else(|| {
      if final_status == "failed" {
        Some(last_error.clone())
      } else {
        None
      }
    });
    account.steps = last_tail.clone();
    account.finished_at = Some(now_secs());
  })?;
  let _ = crate::events::emit(
    PROGRESS_EVENT,
    serde_json::json!({ "id": id, "status": final_status, "line": "finished" }),
  );
  Ok(updated)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn unsealed_account(id: &str, email: &str) -> serde_json::Value {
    serde_json::json!({
      "id": id, "email": email, "password": if email.is_empty() { "" } else { "pw-kept" },
      "status": "token", "createdAt": 1
    })
  }

  fn stored_text(dir: &Path) -> String {
    std::fs::read_dir(dir)
      .unwrap()
      .flatten()
      .map(|entry| String::from_utf8_lossy(&std::fs::read(entry.path()).unwrap()).into_owned())
      .collect()
  }

  #[test]
  fn an_unsealed_list_and_its_reports_are_taken_over_and_removed() {
    let root = tempfile::tempdir().unwrap();
    let _guard = crate::app_dirs::set_test_data_dir(root.path().to_path_buf());
    let dir = ensure_dir().unwrap();
    std::fs::write(
      dir.join(PLAIN_ACCOUNTS_FILE),
      serde_json::json!({ "accounts": [
        unsealed_account("done", "a@example.com"), unsealed_account("cut-short", "")
      ] })
      .to_string(),
    )
    .unwrap();
    // The app closed before this run's report became an account.
    std::fs::write(
      dir.join("report-cut-short-a2.json"),
      r#"{"email":"b@example.com","password":"pw-report","outcome":"created"}"#,
    )
    .unwrap();

    let accounts = cloudflare_accounts().unwrap();
    assert_eq!(accounts[0].password, "pw-kept");
    assert_eq!(accounts[1].email, "b@example.com");
    assert_eq!(accounts[1].password, "pw-report");
    let on_disk = stored_text(&dir);
    assert!(!on_disk.contains("pw-kept") && !on_disk.contains("pw-report"));
    assert!(!dir.join(PLAIN_ACCOUNTS_FILE).exists());
    assert_eq!(report_files(None), Vec::new());
    assert_eq!(cloudflare_accounts().unwrap().len(), 2);
  }

  #[test]
  fn deleting_an_account_removes_its_reports_only() {
    let root = tempfile::tempdir().unwrap();
    let _guard = crate::app_dirs::set_test_data_dir(root.path().to_path_buf());
    let dir = ensure_dir().unwrap();
    for name in [
      "report-one-a1.json",
      "report-one-a2.json",
      "report-two-a1.json",
    ] {
      std::fs::write(dir.join(name), "{}").unwrap();
    }
    let of_one = report_files(Some("one"));
    assert_eq!(of_one.len(), 2);
    assert_eq!(report_files(None).len(), 3);
  }

  #[test]
  fn a_damaged_list_is_an_error_and_not_an_empty_one() {
    let root = tempfile::tempdir().unwrap();
    let _guard = crate::app_dirs::set_test_data_dir(root.path().to_path_buf());
    let dir = ensure_dir().unwrap();
    std::fs::write(dir.join(ACCOUNTS_FILE), b"OWLCFA").unwrap();
    assert!(read_accounts()
      .unwrap_err()
      .contains("CLOUDFLARE_ACCOUNTS_FAILED"));
  }

  #[cfg(unix)]
  #[test]
  fn only_the_owner_can_open_the_folder() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let _guard = crate::app_dirs::set_test_data_dir(root.path().to_path_buf());
    let dir = ensure_dir().unwrap();
    let mode = std::fs::metadata(dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
  }
}
