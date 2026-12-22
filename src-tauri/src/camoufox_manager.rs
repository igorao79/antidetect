use crate::browser_runner::BrowserRunner;
use crate::camoufox::{CamoufoxConfigBuilder, GeoIPOption, ScreenConstraints};
use crate::profile::BrowserProfile;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use tauri::AppHandle;
use tokio::process::Command as TokioCommand;
use tokio::sync::Mutex as AsyncMutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CamoufoxConfig {
  pub proxy: Option<String>,
  pub screen_max_width: Option<u32>,
  pub screen_max_height: Option<u32>,
  pub screen_min_width: Option<u32>,
  pub screen_min_height: Option<u32>,
  pub geoip: Option<serde_json::Value>, // Can be String or bool
  pub block_images: Option<bool>,
  pub block_webrtc: Option<bool>,
  pub block_webgl: Option<bool>,
  pub fingerprint: Option<String>, // JSON string of the complete fingerprint config
  pub randomize_fingerprint_on_launch: Option<bool>, // Generate new fingerprint on every launch
  pub os: Option<String>, // Operating system for fingerprint generation: "windows", "macos", or "linux"
  /// The language of the browser's own interface (fork). Unset follows the
  /// profile's locale; see `interface_language`.
  #[serde(default)]
  pub interface_language: Option<String>,
  /// The language sites see (fork): a tag such as `ru-RU`, `proxy` to follow
  /// the exit's country at every launch, or unset (`system`) for the language
  /// of the computer it launches on. See `interface_language`.
  #[serde(default)]
  pub language: Option<String>,
}

impl Default for CamoufoxConfig {
  fn default() -> Self {
    Self {
      proxy: None,
      screen_max_width: None,
      screen_max_height: None,
      screen_min_width: None,
      screen_min_height: None,
      geoip: Some(serde_json::Value::Bool(true)),
      block_images: None,
      block_webrtc: None,
      block_webgl: None,
      fingerprint: None,
      randomize_fingerprint_on_launch: None,
      os: None,
      interface_language: None,
      language: None,
    }
  }
}

impl CamoufoxConfig {
  /// Whether every launch locates the profile at its exit, rather than the user
  /// having turned automatic location off or named an address.
  pub fn location_follows_exit(&self) -> bool {
    matches!(self.geoip, None | Some(serde_json::Value::Bool(true)))
  }
}

/// A profile whose location is set from the exit at every launch, so there is
/// no stored location the exit could disagree with: every Fury profile, and a
/// Camoufox one unless automatic location is off (no config is the default).
pub fn profile_location_follows_exit(profile: &crate::profile::BrowserProfile) -> bool {
  match profile.browser.as_str() {
    "fury" => true,
    "camoufox" => profile
      .camoufox_config
      .as_ref()
      .is_none_or(CamoufoxConfig::location_follows_exit),
    _ => false,
  }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(non_snake_case)]
pub struct CamoufoxLaunchResult {
  pub id: String,
  #[serde(alias = "process_id")]
  pub processId: Option<u32>,
  #[serde(alias = "profile_path")]
  pub profilePath: Option<String>,
  pub url: Option<String>,
  pub cdp_port: Option<u16>,
}

#[derive(Debug)]
struct CamoufoxInstance {
  #[allow(dead_code)]
  id: String,
  process_id: Option<u32>,
  profile_path: Option<String>,
  url: Option<String>,
  cdp_port: Option<u16>,
}

struct CamoufoxManagerInner {
  instances: HashMap<String, CamoufoxInstance>,
}

pub struct CamoufoxManager {
  inner: Arc<AsyncMutex<CamoufoxManagerInner>>,
}

/// Ask the Camoufox listening for WebDriver BiDi on `port` to quit the way a
/// person quitting it would, so it writes its session, cookies and storage
/// before it exits. False when it cannot be asked: the endpoint is gone, an
/// automation client holds the one session Firefox allows, or the browser was
/// started without `--remote-allow-system-access`.
///
/// BiDi's own `browser.close` does not quit Firefox: it closes the tabs one by
/// one, which the session then records, and on macOS the browser stays running
/// without windows. So the quit is asked of the browser's parent process.
pub async fn close_over_bidi(port: u16) -> bool {
  use futures_util::{SinkExt, StreamExt};
  use tokio_tungstenite::tungstenite::Message;
  const STEP: std::time::Duration = std::time::Duration::from_secs(3);

  let endpoint = format!("ws://127.0.0.1:{port}/session");
  let Ok(Ok((mut socket, _))) =
    tokio::time::timeout(STEP, tokio_tungstenite::connect_async(endpoint)).await
  else {
    return false;
  };
  let mut call = async |id: u64, method: &str, params: serde_json::Value| {
    let command = serde_json::json!({ "id": id, "method": method, "params": params });
    socket.send(Message::text(command.to_string())).await.ok()?;
    let answer = tokio::time::timeout(STEP, async {
      while let Some(Ok(message)) = socket.next().await {
        let Message::Text(text) = message else {
          continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(text.as_str()) else {
          continue;
        };
        if value["id"] == id {
          return (value["type"] == "success").then(|| value["result"].clone());
        }
      }
      // The browser closing the socket as it quits answers the quit.
      Some(serde_json::Value::Null)
    })
    .await;
    answer.ok().flatten()
  };
  if call(1, "session.new", serde_json::json!({ "capabilities": {} }))
    .await
    .is_none()
  {
    return false;
  }
  let Some(window) = call(
    2,
    "browsingContext.getTree",
    serde_json::json!({ "moz:scope": "chrome", "maxDepth": 0 }),
  )
  .await
  .and_then(|tree| tree["contexts"][0]["context"].as_str().map(str::to_owned)) else {
    let _ = call(3, "session.end", serde_json::json!({})).await;
    return false;
  };
  call(
    3,
    "script.evaluate",
    serde_json::json!({
      "expression": "Services.startup.quit(Ci.nsIAppStartup.eForceQuit)",
      "target": { "context": window },
      "awaitPromise": false,
    }),
  )
  .await
  .is_some()
}

/// Hand the session a clean quit saved to Firefox as the one to recover.
/// After a clean quit Firefox reopens the tabs and session cookies but drops
/// their session storage, which it only brings back when it resumes a crashed
/// session; the clean file is the newest state, so it becomes the recovery one.
fn resume_as_recovery(profile_path: &std::path::Path) {
  let clean = profile_path.join("sessionstore.jsonlz4");
  if !clean.exists() {
    return;
  }
  let backups = profile_path.join("sessionstore-backups");
  let moved = std::fs::create_dir_all(&backups)
    .and_then(|()| std::fs::rename(&clean, backups.join("recovery.jsonlz4")));
  if let Err(e) = moved {
    log::warn!("Could not hand the saved session to session restore: {e}");
  }
}

/// The `user.js` prefs that make a persistent profile reopen its session.
/// camoufox.cfg restores every tab at launch; `restore_on_demand` loads only the
/// one in front, since the rest all went through the profile's one proxy at once
/// and providers answered with 429s that left pages blank. `restore_tabs_lazily`
/// stays off as camoufox.cfg has it: on, WebDriver BiDi sees only the loaded tabs.
const SESSION_RESTORE_PREFS: [(&str, &str); 7] = [
  ("browser.startup.page", "3"),
  ("privacy.clearOnShutdown.openWindows", "false"),
  ("browser.sessionstore.resume_from_crash", "true"),
  ("browser.sessionstore.max_resumed_crashes", "9999"),
  ("browser.sessionstore.privacy_level", "0"),
  ("browser.sessionstore.interval", "5000"),
  ("browser.sessionstore.restore_on_demand", "true"),
];

/// Firefox's password manager, which camoufox.cfg switches off with the rest of
/// Librewolf's form prefs: a persistent profile offers to save a login when it
/// is entered and fills it in when the site asks again. Ephemeral profiles keep
/// `signon.rememberSignons` false.
const PASSWORD_PREFS: [(&str, &str); 3] = [
  ("signon.rememberSignons", "true"),
  ("signon.autofillForms", "true"),
  ("signon.formlessCapture.enabled", "true"),
];

/// Firefox's own scrolling values. The remote agent Owl starts every browser
/// with (`--remote-debugging-port`) sets its test suite's values where a pref
/// has no user value, and `apz.content_response_timeout` 60000 made a wheel
/// over a page with a wheel listener wait up to a minute for a busy page, as
/// one just brought back from the background is, instead of 400 ms.
const SCROLL_PREFS: [(&str, &str); 3] = [
  ("apz.content_response_timeout", "400"),
  ("apz.axis_lock.mode", "2"),
  ("mousewheel.allow_scrolling_more_than_one_page", "false"),
];

impl CamoufoxManager {
  fn new() -> Self {
    Self {
      inner: Arc::new(AsyncMutex::new(CamoufoxManagerInner {
        instances: HashMap::new(),
      })),
    }
  }

  pub fn instance() -> &'static CamoufoxManager {
    &CAMOUFOX_LAUNCHER
  }

  async fn find_free_port() -> Result<u16, Box<dyn std::error::Error + Send + Sync>> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    drop(listener);
    Ok(port)
  }

  #[allow(dead_code)]
  pub async fn get_cdp_port(&self, profile_path: &str) -> Option<u16> {
    let inner = self.inner.lock().await;
    let target_path = std::path::Path::new(profile_path)
      .canonicalize()
      .unwrap_or_else(|_| std::path::Path::new(profile_path).to_path_buf());

    for instance in inner.instances.values() {
      if let Some(path) = &instance.profile_path {
        let instance_path = std::path::Path::new(path)
          .canonicalize()
          .unwrap_or_else(|_| std::path::Path::new(path).to_path_buf());
        if instance_path == target_path {
          return instance.cdp_port;
        }
      }
    }
    None
  }

  pub fn get_profiles_dir(&self) -> PathBuf {
    crate::app_dirs::profiles_dir()
  }

  /// Generate Camoufox fingerprint configuration during profile creation
  pub async fn generate_fingerprint_config(
    &self,
    _app_handle: &AppHandle,
    profile: &crate::profile::BrowserProfile,
    config: &CamoufoxConfig,
  ) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    // Get executable path
    let executable_path = BrowserRunner::instance()
      .get_browser_executable_path(profile)
      .map_err(|e| format!("Failed to get Camoufox executable path: {e}"))?;

    // Build the config using CamoufoxConfigBuilder
    let mut builder = CamoufoxConfigBuilder::new()
      .block_images(config.block_images.unwrap_or(false))
      .block_webrtc(config.block_webrtc.unwrap_or(false))
      .block_webgl(config.block_webgl.unwrap_or(false));

    // Set operating system
    if let Some(os) = &config.os {
      builder = builder.operating_system(os);
    }

    // Build screen constraints if provided
    if config.screen_min_width.is_some()
      || config.screen_max_width.is_some()
      || config.screen_min_height.is_some()
      || config.screen_max_height.is_some()
    {
      let screen_constraints = ScreenConstraints {
        min_width: config.screen_min_width,
        max_width: config.screen_max_width,
        min_height: config.screen_min_height,
        max_height: config.screen_max_height,
      };
      builder = builder.screen_constraints(screen_constraints);
    }

    // Parse proxy if provided
    if let Some(proxy_str) = &config.proxy {
      let proxy_config = crate::camoufox::ProxyConfig::from_url(proxy_str)
        .map_err(|e| format!("Failed to parse proxy URL: {e}"))?;
      builder = builder.proxy(proxy_config);
    }

    // Set Firefox version from executable
    if let Some(version) = crate::camoufox::config::get_firefox_version(&executable_path) {
      builder = builder.ff_version(version);
    }

    // Handle geoip option
    if let Some(geoip_value) = &config.geoip {
      match geoip_value {
        serde_json::Value::Bool(true) => {
          // Auto-detect IP (through proxy if set)
          builder = builder.geoip(GeoIPOption::Auto);
        }
        serde_json::Value::String(ip) => {
          // Use specific IP
          builder = builder.geoip(GeoIPOption::IP(ip.clone()));
        }
        _ => {
          // geoip: false or other values - don't apply geolocation
        }
      }
    }

    // Build the config (async to handle geoip)
    let launch_config = builder
      .build_async()
      .await
      .map_err(|e| format!("Failed to build Camoufox config: {e}"))?;

    // Return the fingerprint config as JSON
    let config_json = serde_json::to_string(&launch_config.fingerprint_config)
      .map_err(|e| format!("Failed to serialize config: {e}"))?;

    Ok(config_json)
  }

  /// Launch Camoufox browser by directly spawning the process
  #[allow(clippy::too_many_arguments)]
  pub async fn launch_camoufox(
    &self,
    _app_handle: &AppHandle,
    profile: &crate::profile::BrowserProfile,
    profile_path: &str,
    executable_path: &std::path::Path,
    config: &CamoufoxConfig,
    urls: &[String],
    remote_debugging_port: Option<u16>,
    headless: bool,
  ) -> Result<CamoufoxLaunchResult, Box<dyn std::error::Error + Send + Sync>> {
    let custom_config = if let Some(existing_fingerprint) = &config.fingerprint {
      log::info!("Using existing fingerprint from profile metadata");
      existing_fingerprint.clone()
    } else {
      return Err("No fingerprint provided".into());
    };

    // Parse the fingerprint config JSON
    let mut fingerprint_config: HashMap<String, serde_json::Value> =
      serde_json::from_str(&custom_config)
        .map_err(|e| format!("Failed to parse fingerprint config: {e}"))?;

    // Strip `window.history.length` even when present in a previously-saved
    // fingerprint. Newer Camoufox clamps the docShell session history to the
    // spoofed value, which disables the toolbar back/forward buttons. See
    // the matching note in camoufox/config.rs.
    fingerprint_config.remove("window.history.length");
    crate::camoufox::config::ensure_noise_seeds(&mut fingerprint_config, &profile.id.to_string());
    crate::interface_language::apply_profile_language(
      &mut fingerprint_config,
      crate::interface_language::resolve_profile_language(config.language.as_deref()).as_deref(),
    );

    // Convert to environment variables using CAMOU_CONFIG chunking
    let mut env_vars = crate::camoufox::env_vars::config_to_env_vars(&fingerprint_config)
      .map_err(|e| format!("Failed to convert config to env vars: {e}"))?;
    env_vars.extend(crate::interface_language::camoufox_env(
      &fingerprint_config,
      config.interface_language.as_deref(),
    ));

    // The identity the browser shows for this profile (window title and Dock
    // badge) and the chrome color live in the profile it is about to open. For
    // an ephemeral or password-protected profile that is the temporary or
    // decrypted directory passed in, never the stored one.
    crate::camoufox::profile_identity::write_profile_identity(
      profile,
      std::path::Path::new(profile_path),
    );

    // Build command arguments
    // Note: We intentionally do NOT use -no-remote to allow opening URLs in existing instances
    // via Firefox's remote messaging mechanism. This enables "open in new tab" functionality
    // when Donut is set as the default browser.
    let mut args = vec![
      "-profile".to_string(),
      std::path::Path::new(profile_path)
        .canonicalize()
        .unwrap_or_else(|_| std::path::Path::new(profile_path).to_path_buf())
        .to_string_lossy()
        .to_string(),
    ];

    let cdp_port = match remote_debugging_port {
      Some(p) => p,
      None => Self::find_free_port().await?,
    };
    args.push(format!("--remote-debugging-port={cdp_port}"));
    // Lets a stop ask the browser to quit (`close_over_bidi`).
    args.push("--remote-allow-system-access".to_string());

    // Add URL if provided
    for url in urls {
      args.push("-new-tab".to_string());
      args.push(url.to_string());
    }

    // Add headless flag when requested via the API or via the CAMOUFOX_HEADLESS
    // env var (used by integration tests)
    if headless || std::env::var("CAMOUFOX_HEADLESS").is_ok() {
      args.push("--headless".to_string());
    }

    log::info!(
      "Launching Camoufox: {:?} pages={}",
      executable_path,
      urls.len()
    );

    // Spawn the browser process. Camoufox prints NSS/PSM and proxy failures
    // to stderr (e.g. cert errors, CONNECT failures) and the user otherwise
    // sees only an opaque "Secure Connection Failed" page — capture stderr
    // to a per-launch file so diagnostics survive without a TTY.
    let stderr_log_path = std::env::temp_dir().join(format!("camoufox-stderr-{}.log", profile.id));
    let mut command = TokioCommand::new(executable_path);
    command
      .args(&args)
      .stdin(Stdio::null())
      .stdout(Stdio::null());

    match std::fs::File::create(&stderr_log_path) {
      Ok(file) => {
        log::info!(
          "Camoufox stderr will be logged to: {}",
          stderr_log_path.display()
        );
        command.stderr(Stdio::from(file));
      }
      Err(e) => {
        log::warn!(
          "Failed to open Camoufox stderr log {}: {e}",
          stderr_log_path.display()
        );
        command.stderr(Stdio::null());
      }
    }

    // Add environment variables
    for (key, value) in &env_vars {
      command.env(key, value);
    }

    // Handle fontconfig on Linux
    if cfg!(target_os = "linux") {
      let target_os = config.os.as_deref().unwrap_or("linux");
      if let Some(fontconfig_path) =
        crate::camoufox::env_vars::get_fontconfig_env(target_os, executable_path)
      {
        command.env("FONTCONFIG_PATH", fontconfig_path);
      }
    }

    let mut child = command
      .spawn()
      .map_err(|e| format!("Failed to spawn Camoufox process: {e}"))?;

    let process_id = child.id();
    let instance_id = format!("camoufox_{}", process_id.unwrap_or(0));

    log::info!("Camoufox launched with PID: {:?}", process_id);

    // Watch the child so its exit status (signal / non-zero code) lands in
    // the log. Without this, all we see is "PID X is no longer running" via
    // the periodic sysinfo poll, with no clue why it died.
    let watch_profile_path = profile_path.to_string();
    tokio::spawn(async move {
      match child.wait().await {
        Ok(status) => {
          if status.success() {
            log::info!(
              "Camoufox PID {:?} for {} exited cleanly (status=0)",
              process_id,
              watch_profile_path
            );
          } else {
            log::warn!(
              "Camoufox PID {:?} for {} exited abnormally: {}",
              process_id,
              watch_profile_path,
              status
            );
          }
        }
        Err(e) => {
          log::warn!("Failed to await Camoufox PID {:?} exit: {}", process_id, e);
        }
      }
    });

    // Store the instance
    let instance = CamoufoxInstance {
      id: instance_id.clone(),
      process_id,
      profile_path: Some(profile_path.to_string()),
      url: urls.first().cloned(),
      cdp_port: Some(cdp_port),
    };

    let launch_result = CamoufoxLaunchResult {
      id: instance_id.clone(),
      processId: process_id,
      profilePath: Some(profile_path.to_string()),
      url: urls.first().cloned(),
      cdp_port: Some(cdp_port),
    };

    {
      let mut inner = self.inner.lock().await;
      inner.instances.insert(instance_id, instance);
    }

    Ok(launch_result)
  }

  /// Stop a Camoufox process by ID
  pub async fn stop_camoufox(
    &self,
    _app_handle: &AppHandle,
    id: &str,
  ) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    // Get the process ID from our tracking
    let process_id = {
      let inner = self.inner.lock().await;
      inner
        .instances
        .get(id)
        .and_then(|instance| instance.process_id)
    };

    if let Some(pid) = process_id {
      // Kill the process
      let success = self.kill_process(pid);

      if success {
        // Remove from our tracking
        let mut inner = self.inner.lock().await;
        inner.instances.remove(id);
        log::info!("Stopped Camoufox instance {} (PID: {})", id, pid);
      }

      Ok(success)
    } else {
      // No process ID found, just remove from tracking
      let mut inner = self.inner.lock().await;
      inner.instances.remove(id);
      Ok(true)
    }
  }

  /// Forget an instance whose browser has already exited.
  pub async fn forget_instance(&self, id: &str) {
    self.inner.lock().await.instances.remove(id);
  }

  /// Kill a process by PID
  fn kill_process(&self, pid: u32) -> bool {
    #[cfg(unix)]
    {
      use std::os::unix::process::ExitStatusExt;
      let result = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status();

      match result {
        Ok(status) => status.success() || status.signal() == Some(0),
        Err(e) => {
          log::warn!("Failed to kill process {}: {}", pid, e);
          false
        }
      }
    }

    #[cfg(windows)]
    {
      use std::os::windows::process::CommandExt;
      const CREATE_NO_WINDOW: u32 = 0x08000000;
      let result = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();

      match result {
        Ok(status) => status.success(),
        Err(e) => {
          log::warn!("Failed to kill process {}: {}", pid, e);
          false
        }
      }
    }
  }

  /// Find Camoufox server by profile path (for integration with browser_runner)
  /// This method first checks in-memory instances, then scans system processes
  /// to detect Camoufox instances that may have been started before the app restarted.
  pub async fn find_camoufox_by_profile(
    &self,
    profile_path: &str,
  ) -> Result<Option<CamoufoxLaunchResult>, Box<dyn std::error::Error + Send + Sync>> {
    // First clean up any dead instances
    self.cleanup_dead_instances().await?;

    // Convert paths to canonical form for comparison
    let target_path = std::path::Path::new(profile_path)
      .canonicalize()
      .unwrap_or_else(|_| std::path::Path::new(profile_path).to_path_buf());

    // Check in-memory instances first
    {
      let inner = self.inner.lock().await;

      for (id, instance) in inner.instances.iter() {
        if let Some(instance_profile_path) = &instance.profile_path {
          let instance_path = std::path::Path::new(instance_profile_path)
            .canonicalize()
            .unwrap_or_else(|_| std::path::Path::new(instance_profile_path).to_path_buf());

          if instance_path == target_path {
            // Verify the server is actually running by checking the process
            if let Some(process_id) = instance.process_id {
              if self.is_server_running(process_id).await {
                // Found running Camoufox instance
                return Ok(Some(CamoufoxLaunchResult {
                  id: id.clone(),
                  processId: instance.process_id,
                  profilePath: instance.profile_path.clone(),
                  url: instance.url.clone(),
                  cdp_port: instance.cdp_port,
                }));
              }
            }
          }
        }
      }
    }

    // If not found in in-memory instances, scan system processes
    // This handles the case where the app was restarted but Camoufox is still running
    if let Some((pid, found_profile_path, cdp_port)) =
      self.find_camoufox_process_by_profile(&target_path)
    {
      log::info!(
        "Found running Camoufox process (PID: {}) for profile path via system scan",
        pid
      );

      // Register this instance in our tracking
      let instance_id = format!("recovered_{}", pid);
      let mut inner = self.inner.lock().await;
      inner.instances.insert(
        instance_id.clone(),
        CamoufoxInstance {
          id: instance_id.clone(),
          process_id: Some(pid),
          profile_path: Some(found_profile_path.clone()),
          url: None,
          cdp_port,
        },
      );

      return Ok(Some(CamoufoxLaunchResult {
        id: instance_id,
        processId: Some(pid),
        profilePath: Some(found_profile_path),
        url: None,
        cdp_port,
      }));
    }

    Ok(None)
  }

  /// Scan system processes to find a Camoufox process using a specific profile path
  fn find_camoufox_process_by_profile(
    &self,
    target_path: &std::path::Path,
  ) -> Option<(u32, String, Option<u16>)> {
    use sysinfo::{ProcessRefreshKind, RefreshKind};

    let system = crate::proxy_storage::process_table(
      RefreshKind::nothing().with_processes(ProcessRefreshKind::everything()),
    );

    let target_path_str = target_path.to_string_lossy();

    for (pid, process) in system.processes() {
      let cmd = process.cmd();
      if cmd.is_empty() {
        continue;
      }

      // Check if this is a Camoufox/Firefox process
      let exe_name = process.name().to_string_lossy().to_lowercase();
      let is_firefox_like = exe_name.contains("firefox")
        || exe_name.contains("camoufox")
        || exe_name.contains("firefox-bin");

      if !is_firefox_like || is_firefox_child_process(cmd) {
        continue;
      }

      let mut matched = false;
      let mut found_profile_path = None;
      let mut cdp_port: Option<u16> = None;

      // Check if the command line contains our profile path
      for (i, arg) in cmd.iter().enumerate() {
        if let Some(arg_str) = arg.to_str() {
          // Check for -profile argument followed by our path
          if arg_str == "-profile" && i + 1 < cmd.len() {
            if let Some(next_arg) = cmd.get(i + 1).and_then(|a| a.to_str()) {
              let cmd_path = std::path::Path::new(next_arg)
                .canonicalize()
                .unwrap_or_else(|_| std::path::Path::new(next_arg).to_path_buf());

              if cmd_path == target_path {
                matched = true;
                found_profile_path = Some(next_arg.to_string());
              }
            }
          }

          // Also check if the argument contains the profile path directly
          if !matched && arg_str.contains(&*target_path_str) {
            matched = true;
            found_profile_path = Some(target_path_str.to_string());
          }

          if let Some(port_val) = arg_str.strip_prefix("--remote-debugging-port=") {
            cdp_port = port_val.parse().ok();
          }
        }
      }

      if matched {
        if let Some(profile_path) = found_profile_path {
          return Some((pid.as_u32(), profile_path, cdp_port));
        }
      }
    }

    None
  }

  /// Check if servers are still alive and clean up dead instances
  pub async fn cleanup_dead_instances(
    &self,
  ) -> Result<Vec<String>, Box<dyn std::error::Error + Send + Sync>> {
    let mut dead_instances = Vec::new();
    let mut instances_to_remove = Vec::new();

    {
      let inner = self.inner.lock().await;

      for (id, instance) in inner.instances.iter() {
        if let Some(process_id) = instance.process_id {
          if !self.is_server_running(process_id).await {
            log::info!(
              "Camoufox instance {} (PID {}) is no longer running; profile_path={:?}",
              id,
              process_id,
              instance.profile_path
            );
            dead_instances.push(id.clone());
            instances_to_remove.push(id.clone());
          }
        } else {
          log::info!("Camoufox instance {} has no PID, marking as dead", id);
          dead_instances.push(id.clone());
          instances_to_remove.push(id.clone());
        }
      }
    }

    if !instances_to_remove.is_empty() {
      let mut inner = self.inner.lock().await;
      for id in &instances_to_remove {
        inner.instances.remove(id);
      }
    }

    Ok(dead_instances)
  }

  /// Check if a Camoufox server is running with the given process ID
  async fn is_server_running(&self, process_id: u32) -> bool {
    // Check if the process is still running
    use sysinfo::{Pid, ProcessRefreshKind, RefreshKind};

    let system = crate::proxy_storage::process_table(
      RefreshKind::nothing().with_processes(ProcessRefreshKind::everything()),
    );
    if let Some(process) = system.process(Pid::from(process_id as usize)) {
      // Check if this is actually a Camoufox process by looking at the command line
      let cmd = process.cmd();
      let is_camoufox = cmd.iter().any(|arg| {
        let arg_str = arg.to_str().unwrap_or("");
        arg_str.contains("camoufox-worker") || arg_str.contains("camoufox")
      });

      if is_camoufox {
        // Found running Camoufox process
        return true;
      }
    }

    false
  }
}

/// Whether a command line belongs to one of Firefox's own child processes
/// (content, GPU, socket, utility). They carry the profile path too, so only
/// the absence of these markers identifies the browser's main process, the one
/// that owns the debug port and that stopping the profile must terminate.
fn is_firefox_child_process(cmd: &[std::ffi::OsString]) -> bool {
  cmd.iter().any(|arg| {
    matches!(
      arg.to_str(),
      Some("-contentproc" | "-parentBuildID" | "-parentPid")
    )
  })
}

impl CamoufoxManager {
  #[allow(clippy::too_many_arguments)]
  pub async fn launch_camoufox_profile(
    &self,
    app_handle: AppHandle,
    profile: BrowserProfile,
    config: CamoufoxConfig,
    startup: crate::profile::startup::Startup,
    override_profile_path: Option<std::path::PathBuf>,
    remote_debugging_port: Option<u16>,
    headless: bool,
  ) -> Result<CamoufoxLaunchResult, String> {
    // Get profile path
    let profile_path = if let Some(ref override_path) = override_profile_path {
      override_path.clone()
    } else {
      let profiles_dir = self.get_profiles_dir();
      profile.get_profile_data_path(&profiles_dir)
    };
    let profile_path_str = profile_path.to_string_lossy();

    // Check if there's already a running instance for this profile
    if let Ok(Some(existing)) = self.find_camoufox_by_profile(&profile_path_str).await {
      // If there's an existing instance, stop it first to avoid conflicts
      let _ = self.stop_camoufox(&app_handle, &existing.id).await;
    }

    // Clean up any dead instances before launching
    let _ = self.cleanup_dead_instances().await;

    // macOS gets a separate app bundle per profile so its Dock tile and menu
    // name are the profile's, not a shared "Camoufox". Patch the shared build
    // before cloning it, under the lock that prepares clones: every resource
    // then belongs to the copy the module signs, no hook can invalidate the
    // clone's resource seal after that, and no clone copies a half-patched build.
    let source_executable = BrowserRunner::instance()
      .get_browser_executable_path(&profile)
      .map_err(|e| format!("Failed to get Camoufox executable path: {e}"))?;
    let profile_for_app = profile.clone();
    let source_for_app = source_executable.clone();
    let executable_path = match tokio::task::spawn_blocking(move || {
      crate::camoufox::profile_app::prepare_profile_app(&profile_for_app, &source_for_app, || {
        crate::camoufox::search::ensure_search_engines(&source_for_app);
        crate::camoufox::bookmarks::install(&source_for_app);
        crate::camoufox::last_window::ensure_quit_with_last_window(&source_for_app);
        crate::camoufox::profile_identity::ensure_profile_identity_hook(&source_for_app);
        #[cfg(target_os = "macos")]
        crate::camoufox::bundled_fonts::shadow_installed_fonts(&source_for_app);
      })
    })
    .await
    {
      Ok(Ok(path)) => path,
      Ok(Err(e)) => {
        log::warn!(
          "Per-profile app unavailable, using Camoufox.app profile={} err=\"{e}\"",
          profile.id
        );
        source_executable
      }
      Err(e) => {
        log::warn!(
          "Per-profile app task failed, using Camoufox.app profile={} err=\"{e}\"",
          profile.id
        );
        source_executable
      }
    };

    // For ephemeral profiles, write Firefox prefs to minimize disk writes
    if override_profile_path.is_some() {
      let user_js_path = profile_path.join("user.js");
      let prefs = concat!(
        "user_pref(\"browser.cache.disk.enable\", false);\n",
        "user_pref(\"browser.cache.memory.enable\", true);\n",
        "user_pref(\"browser.sessionstore.resume_from_crash\", false);\n",
        "user_pref(\"browser.sessionstore.max_tabs_undo\", 0);\n",
        "user_pref(\"browser.sessionstore.max_windows_undo\", 0);\n",
        "user_pref(\"places.history.enabled\", false);\n",
        "user_pref(\"browser.formfill.enable\", false);\n",
        "user_pref(\"signon.rememberSignons\", false);\n",
        "user_pref(\"browser.bookmarks.max_backups\", 0);\n",
        "user_pref(\"browser.shell.checkDefaultBrowser\", false);\n",
        "user_pref(\"toolkit.crashreporter.enabled\", false);\n",
        "user_pref(\"browser.pagethumbnails.capturing_disabled\", true);\n",
        "user_pref(\"browser.download.manager.addToRecentDocs\", false);\n",
      );
      if let Err(e) = std::fs::write(&user_js_path, prefs) {
        log::warn!("Failed to write ephemeral user.js: {e}");
      }
    }

    // Patch user.js with Camoufox-specific overrides on every launch. This
    // always runs (not gated on the proxy being set) because Camoufox's
    // bundled camoufox.cfg ships defaults that break basic browser features
    // and we need to override them per-profile.
    {
      let user_js_path = profile_path.join("user.js");
      let mut prefs = String::new();

      // Preserve existing user.js lines, but strip any keys we're about to
      // re-emit so they never duplicate.
      let mut managed_keys = vec![
        "network.proxy.",
        "network.http.http3.enable",
        "network.http.http3.enabled",
        "xpinstall.signatures.required",
        "extensions.startupScanScopes",
        "browser.sessionhistory.max_entries",
        "browser.sessionhistory.max_total_viewers",
        "layers.gpu-process.enabled",
        "toolkit.legacyUserProfileCustomizations.stylesheets",
      ];
      managed_keys.extend(SCROLL_PREFS.iter().map(|(key, _)| *key));
      let restores_session = override_profile_path.is_none();
      if restores_session {
        managed_keys.extend(SESSION_RESTORE_PREFS.iter().map(|(key, _)| *key));
        managed_keys.extend(PASSWORD_PREFS.iter().map(|(key, _)| *key));
      }
      if let Ok(existing) = std::fs::read_to_string(&user_js_path) {
        for line in existing.lines() {
          if !managed_keys.iter().any(|k| line.contains(k)) {
            prefs.push_str(line);
            prefs.push('\n');
          }
        }
      }

      // Camoufox's bundled camoufox.cfg sets these to 0, which makes
      // docShell remember zero prior pages and leaves the toolbar
      // back/forward buttons permanently disabled no matter how much
      // the user navigates. Restore Firefox defaults.
      prefs.push_str(
        "user_pref(\"browser.sessionhistory.max_entries\", 50);\n\
         user_pref(\"browser.sessionhistory.max_total_viewers\", -1);\n",
      );
      for (key, value) in SCROLL_PREFS {
        prefs.push_str(&format!("user_pref(\"{key}\", {value});\n"));
      }

      // A profile reopens the tabs it had, with their session storage and
      // session cookies, as a regular browser that restores its session does.
      // camoufox.cfg starts on a blank page and drops the session instead.
      // The session is resumed as a crashed one (see `resume_as_recovery`),
      // which is also what a stop that had to fall back to a kill leaves,
      // without the restore prompt. Ephemeral profiles keep their own
      // no-history prefs written above.
      if restores_session {
        for (key, value) in SESSION_RESTORE_PREFS {
          let value = match (startup.restore, key) {
            (false, "browser.startup.page") => "0",
            (false, "browser.sessionstore.resume_from_crash") => "false",
            _ => value,
          };
          prefs.push_str(&format!("user_pref(\"{key}\", {value});\n"));
        }
        if startup.restore {
          resume_as_recovery(&profile_path);
        }
        for (key, value) in PASSWORD_PREFS {
          prefs.push_str(&format!("user_pref(\"{key}\", {value});\n"));
        }
      }

      // Required for sideloaded extensions:
      // - signatures.required=false accepts unsigned .xpi (Camoufox is built
      //   without MOZ_REQUIRE_SIGNING so this is honored).
      // - startupScanScopes=1 rescans SCOPE_PROFILE on each launch so newly
      //   dropped .xpi files in <profile>/extensions/ get registered.
      prefs.push_str(
        "user_pref(\"xpinstall.signatures.required\", false);\n\
         user_pref(\"extensions.startupScanScopes\", 1);\n",
      );

      // Firefox only applies the profile's chrome/userChrome.css when this is
      // on. The file carries the profile color block; `write_profile_identity`
      // writes it before every launch.
      prefs.push_str("user_pref(\"toolkit.legacyUserProfileCustomizations.stylesheets\", true);\n");

      // On macOS WebRender draws in a GPU process, where the fonts Camoufox
      // carries (activated in the parent and content processes only) are
      // looked up by name among the system's. A profile posing as another OS
      // shapes Chinese and Japanese with bundled fonts this Mac lacks, so the
      // GPU process drew other fonts' glyphs. Drawing in the parent process,
      // which has them, renders them; the page sees no difference.
      if cfg!(target_os = "macos") {
        prefs.push_str("user_pref(\"layers.gpu-process.enabled\", false);\n");
      }

      // Disable HTTP/3 / QUIC. Camoufox always sits behind the local
      // donut-proxy, and Firefox-150's QUIC stack bypasses configured HTTP
      // proxies and goes direct UDP to the remote host. With an upstream
      // proxy that's the only allowed egress, that traffic silently fails
      // and pages won't load. (Chromium suppresses QUIC under a proxy on
      // its own, so Wayfern doesn't need the equivalent toggle.) Both
      // pref names are emitted because they've been renamed across FF
      // versions and either could be the active one at runtime.
      prefs.push_str(
        "user_pref(\"network.http.http3.enable\", false);\n\
         user_pref(\"network.http.http3.enabled\", false);\n",
      );

      if let Some(proxy_str) = &config.proxy {
        if let Ok(parsed) = url::Url::parse(proxy_str) {
          let host = parsed.host_str().unwrap_or("127.0.0.1");
          let port = parsed.port().unwrap_or(8080);
          let scheme = parsed.scheme();

          if scheme == "socks5" || scheme == "socks4" {
            prefs.push_str(&format!(
              "user_pref(\"network.proxy.type\", 1);\n\
               user_pref(\"network.proxy.socks\", \"{host}\");\n\
               user_pref(\"network.proxy.socks_port\", {port});\n\
               user_pref(\"network.proxy.socks_version\", {});\n\
               user_pref(\"network.proxy.socks_remote_dns\", true);\n",
              if scheme == "socks5" { 5 } else { 4 }
            ));
          } else {
            // HTTP/HTTPS proxy
            prefs.push_str(&format!(
              "user_pref(\"network.proxy.type\", 1);\n\
               user_pref(\"network.proxy.http\", \"{host}\");\n\
               user_pref(\"network.proxy.http_port\", {port});\n\
               user_pref(\"network.proxy.ssl\", \"{host}\");\n\
               user_pref(\"network.proxy.ssl_port\", {port});\n\
               user_pref(\"network.proxy.no_proxies_on\", \"\");\n"
            ));
          }
          // A proxy that does not answer fails the request; Firefox never
          // goes direct instead (the kill switch's cut relies on that).
          prefs.push_str("user_pref(\"network.proxy.failover_direct\", false);\n");
        }
      }

      if let Err(e) = std::fs::write(&user_js_path, prefs) {
        log::warn!("Failed to write user.js: {e}");
      }
    }

    crate::camoufox::bookmarks::prepare(&profile, &profile_path)?;
    self
      .launch_camoufox(
        &app_handle,
        &profile,
        &profile_path_str,
        &executable_path,
        &config,
        &startup.urls,
        remote_debugging_port,
        headless,
      )
      .await
      .map_err(|e| format!("Failed to launch Camoufox: {e}"))
  }
}

// Global singleton instance
static CAMOUFOX_LAUNCHER: std::sync::LazyLock<CamoufoxManager> =
  std::sync::LazyLock::new(CamoufoxManager::new);

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_persistent_profile_saves_and_fills_logins() {
    let value = |key: &str| {
      PASSWORD_PREFS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| *v)
    };
    assert_eq!(value("signon.rememberSignons"), Some("true"));
    assert_eq!(value("signon.autofillForms"), Some("true"));
  }

  #[test]
  fn firefox_helpers_are_not_mistaken_for_the_browser() {
    let os = |args: &[&str]| -> Vec<std::ffi::OsString> { args.iter().map(Into::into).collect() };
    assert!(!is_firefox_child_process(&os(&[
      "/Apps/Camoufox.app/Contents/MacOS/camoufox",
      "-profile",
      "/profiles/p1/profile",
      "--remote-debugging-port=50007",
    ])));
    assert!(is_firefox_child_process(&os(&[
      "Camoufox GPU Helper",
      "-parentBuildID",
      "20261006020952",
      "-sbAppPath",
      "/Apps/Camoufox.app",
    ])));
    assert!(is_firefox_child_process(&os(&[
      "plugin-container",
      "-contentproc",
      "-profile",
      "/profiles/p1/profile",
    ])));
  }

  #[test]
  fn test_default_config() {
    let default_config = CamoufoxConfig::default();

    // Verify defaults
    assert_eq!(default_config.geoip, Some(serde_json::Value::Bool(true)));
    // Unset is this computer's language, also for a profile stored before
    // the field existed.
    assert_eq!(default_config.language, None);
    let stored: CamoufoxConfig = serde_json::from_str(r#"{"geoip":true}"#).unwrap();
    assert_eq!(stored.language, None);
    assert_eq!(default_config.proxy, None);
    assert_eq!(default_config.fingerprint, None);
    assert_eq!(default_config.randomize_fingerprint_on_launch, None);
    assert_eq!(default_config.os, None);
  }

  #[test]
  fn only_automatic_location_on_camoufox_follows_the_exit() {
    let profile =
      |browser: &str, geoip: Option<Option<serde_json::Value>>| crate::profile::BrowserProfile {
        browser: browser.into(),
        camoufox_config: geoip.map(|geoip| CamoufoxConfig {
          geoip,
          ..Default::default()
        }),
        ..Default::default()
      };
    let on = serde_json::Value::Bool(true);
    let off = serde_json::Value::Bool(false);
    let address = serde_json::Value::String("203.0.113.7".into());

    assert!(profile_location_follows_exit(&profile("camoufox", None)));
    assert!(profile_location_follows_exit(&profile(
      "camoufox",
      Some(None)
    )));
    assert!(profile_location_follows_exit(&profile(
      "camoufox",
      Some(Some(on.clone()))
    )));
    assert!(!profile_location_follows_exit(&profile(
      "camoufox",
      Some(Some(off))
    )));
    assert!(!profile_location_follows_exit(&profile(
      "camoufox",
      Some(Some(address))
    )));
    assert!(profile_location_follows_exit(&profile("fury", None)));
    assert!(!profile_location_follows_exit(&profile("wayfern", None)));
    assert!(!profile_location_follows_exit(&profile(
      "wayfern",
      Some(Some(on))
    )));
  }
}
