use crate::browser_runner::BrowserRunner;
use crate::camoufox::user_prefs::{DeviceSwitches, LaunchPrefs, LocalProxy};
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
  /// Download less: videos wait for a click on the page (fork). See
  /// `camoufox::user_prefs`.
  #[serde(default)]
  pub save_traffic: Option<bool>,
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
      save_traffic: None,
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
    let mut builder =
      CamoufoxConfigBuilder::new().block_webrtc(config.block_webrtc.unwrap_or(false));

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
    proxy: Option<&LocalProxy>,
    urls: &[String],
    remote_debugging_port: Option<u16>,
    headless: bool,
  ) -> Result<CamoufoxLaunchResult, Box<dyn std::error::Error + Send + Sync>> {
    let Some(custom_config) = config.fingerprint.clone() else {
      return Err("No fingerprint provided".into());
    };

    // Parse the fingerprint config JSON
    let fingerprint_config: HashMap<String, serde_json::Value> =
      serde_json::from_str(&custom_config)
        .map_err(|e| format!("Failed to parse fingerprint config: {e}"))?;

    let mut fingerprint_config = crate::camoufox::fingerprint_keys::known_only(fingerprint_config);
    crate::engine_version::prepare_camoufox(
      &mut fingerprint_config,
      executable_path,
      std::path::Path::new(profile_path),
    )?;
    crate::camoufox::config::ensure_noise_seeds(&mut fingerprint_config, &profile.id.to_string());
    crate::interface_language::apply_profile_language(
      &mut fingerprint_config,
      crate::interface_language::resolve_profile_language(config.language.as_deref()).as_deref(),
    );

    // Convert to environment variables using CAMOU_CONFIG chunking
    let mut env_vars = crate::camoufox::env_vars::config_to_env_vars(&fingerprint_config)
      .map_err(|e| format!("Failed to convert config to env vars: {e}"))?;
    // The proxy goes this way too, so it holds whatever became of `user.js`.
    let mut startup_prefs = crate::interface_language::camoufox_prefs(
      &fingerprint_config,
      config.interface_language.as_deref(),
    );
    startup_prefs.extend(proxy.into_iter().flat_map(LocalProxy::prefs));
    env_vars.extend(crate::camoufox::env_vars::startup_prefs_env(startup_prefs));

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

    // Spawn the browser process. Camoufox prints NSS/PSM and proxy failures
    // to stderr (e.g. cert errors, CONNECT failures) and the user otherwise
    // sees only an opaque "Secure Connection Failed" page — capture stderr
    // to a per-launch file so diagnostics survive without a TTY.
    let mut command = TokioCommand::new(executable_path);
    command
      .args(&args)
      .stdin(Stdio::null())
      .stdout(Stdio::null())
      .stderr(crate::diagnostics::browser_stderr(
        "camoufox",
        &profile.id.to_string(),
      ));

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

    log::info!(
      "Camoufox spawned pid={} profile={} port={cdp_port} pages={}",
      process_id.unwrap_or_default(),
      profile.id,
      urls.len()
    );

    // Watch the child so its exit status (signal / non-zero code) lands in
    // the log. Without this, all we see is "PID X is no longer running" via
    // the periodic sysinfo poll, with no clue why it died.
    let profile_id = profile.id;
    tokio::spawn(async move {
      let pid = process_id.unwrap_or_default();
      match child.wait().await {
        Ok(status) if status.success() => {
          log::info!("Camoufox exited pid={pid} profile={profile_id} status=0")
        }
        Ok(status) => {
          log::warn!("Camoufox exited pid={pid} profile={profile_id} status=\"{status}\"")
        }
        Err(e) => log::warn!("Camoufox wait failed pid={pid} profile={profile_id} err=\"{e}\""),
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
    // Convert paths to canonical form for comparison
    let canonical = |path: &str| {
      std::path::Path::new(path)
        .canonicalize()
        .unwrap_or_else(|_| std::path::PathBuf::from(path))
    };
    let target_path = canonical(profile_path);

    // The instances this app knows first, each checked by its own PID: this
    // runs for every open profile every few seconds. Copied out, so no lookup
    // holds the list against the others.
    let tracked: Vec<CamoufoxLaunchResult> = {
      let inner = self.inner.lock().await;
      let results = inner
        .instances
        .iter()
        .map(|(id, instance)| CamoufoxLaunchResult {
          id: id.clone(),
          processId: instance.process_id,
          profilePath: instance.profile_path.clone(),
          url: instance.url.clone(),
          cdp_port: instance.cdp_port,
        });
      results.collect()
    };
    for instance in tracked {
      let same_profile = instance
        .profilePath
        .as_deref()
        .is_some_and(|path| path == profile_path || canonical(path) == target_path);
      if !same_profile {
        continue;
      }
      if instance.processId.is_some_and(is_camoufox_process) {
        return Ok(Some(instance));
      }
      self.forget_instance(&instance.id).await;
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
        || crate::api_client::camoufox::is_build_executable(&exe_name)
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
    let tracked: Vec<(String, Option<u32>)> = {
      let inner = self.inner.lock().await;
      let pids = inner.instances.iter();
      pids
        .map(|(id, instance)| (id.clone(), instance.process_id))
        .collect()
    };
    let dead: Vec<(String, Option<u32>)> = tracked
      .into_iter()
      .filter(|(_, pid)| !pid.is_some_and(is_camoufox_process))
      .collect();
    let mut inner = self.inner.lock().await;
    for (id, pid) in &dead {
      log::info!("Camoufox no longer running id={id} pid={pid:?}");
      inner.instances.remove(id);
    }
    Ok(dead.into_iter().map(|(id, _)| id).collect())
  }
}

/// Whether `pid` runs a Camoufox, read for that PID alone.
fn is_camoufox_process(pid: u32) -> bool {
  crate::proxy_storage::process_command_line(pid)
    .is_some_and(|cmd| cmd.iter().any(|arg| arg.contains("camoufox")))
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
        crate::camoufox::quit::ensure_quit_on_request(&source_for_app);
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

    // The proxy this launch was given has to reach the browser: one Firefox
    // could not be pointed at is an error, never a launch without it.
    let proxy = config
      .proxy
      .as_deref()
      .map(|url| {
        LocalProxy::parse(url).ok_or_else(|| {
          crate::backend_error_with_detail(
            "INTERNAL_ERROR",
            "the local proxy has no usable address",
          )
        })
      })
      .transpose()?;
    let prefs = LaunchPrefs {
      in_memory: override_profile_path.is_some(),
      restore: startup.restore,
      proxy: proxy.clone(),
      switches: DeviceSwitches {
        block_images: config.block_images.unwrap_or(false),
        block_webrtc: config.block_webrtc.unwrap_or(false),
        block_webgl: config.block_webgl.unwrap_or(false),
        save_traffic: config.save_traffic.unwrap_or(false),
      },
    };
    prefs.write(&profile_path)?;
    if !prefs.in_memory {
      crate::camoufox::session_files::hand_over(&profile_path, prefs.restore);
    }

    // Bookmarks are a convenience: a list that cannot be handed over never
    // keeps a profile from starting.
    if let Err(e) = crate::camoufox::bookmarks::prepare(&profile, &profile_path) {
      log::warn!(
        "Camoufox bookmarks not applied profile={} err=\"{e}\"",
        profile.id
      );
    }
    self
      .launch_camoufox(
        &app_handle,
        &profile,
        &profile_path_str,
        &executable_path,
        &config,
        proxy.as_ref(),
        &startup.urls,
        remote_debugging_port,
        headless,
      )
      .await
      .map_err(|e| crate::wrap_backend_error(e, "Failed to launch Camoufox"))
  }
}

// Global singleton instance
static CAMOUFOX_LAUNCHER: std::sync::LazyLock<CamoufoxManager> =
  std::sync::LazyLock::new(CamoufoxManager::new);

#[cfg(test)]
mod tests {
  use super::*;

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

  /// Stand-ins for running browsers: small processes whose command line names
  /// Camoufox, each tracked as the browser of its own profile folder.
  #[cfg(unix)]
  fn tracked_browsers(
    manager: &CamoufoxManager,
    folder: &std::path::Path,
    count: usize,
  ) -> Vec<(std::process::Child, String)> {
    use std::os::unix::process::CommandExt;
    let mut inner = manager.inner.try_lock().unwrap();
    (0..count)
      .map(|n| {
        let child = std::process::Command::new("/bin/sleep")
          .arg0("camoufox")
          .arg("60")
          .spawn()
          .unwrap();
        let profile = folder.join(format!("profile-{n}"));
        std::fs::create_dir_all(&profile).unwrap();
        let profile = profile.to_string_lossy().into_owned();
        let id = format!("instance-{n}");
        inner.instances.insert(
          id.clone(),
          CamoufoxInstance {
            id,
            process_id: Some(child.id()),
            profile_path: Some(profile.clone()),
            url: None,
            cdp_port: Some(9000 + n as u16),
          },
        );
        (child, profile)
      })
      .collect()
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn each_profile_is_found_by_its_own_process_and_forgotten_with_it() {
    let folder = tempfile::tempdir().unwrap();
    let manager = CamoufoxManager::new();
    let mut browsers = tracked_browsers(&manager, folder.path(), 3);
    for (child, profile) in &browsers {
      let found = manager.find_camoufox_by_profile(profile).await.unwrap();
      assert_eq!(found.unwrap().processId, Some(child.id()));
    }

    let (mut closed, profile) = browsers.remove(1);
    closed.kill().unwrap();
    closed.wait().unwrap();
    assert!(manager
      .find_camoufox_by_profile(&profile)
      .await
      .unwrap()
      .is_none());
    let left = manager.inner.lock().await.instances.len();
    for (mut child, _) in browsers {
      let _ = child.kill();
      let _ = child.wait();
    }
    assert_eq!(left, 2, "only the closed browser is forgotten");
  }

  /// What one pass of the status loop costs. Prints; run it by name with
  /// `--ignored --nocapture`.
  #[cfg(unix)]
  #[tokio::test]
  #[ignore = "a measurement"]
  async fn bench_status_pass() {
    let folder = tempfile::tempdir().unwrap();
    for count in [10, 20, 50] {
      let manager = CamoufoxManager::new();
      let browsers = tracked_browsers(&manager, folder.path(), count);
      let started = std::time::Instant::now();
      for (_, profile) in &browsers {
        assert!(manager
          .find_camoufox_by_profile(profile)
          .await
          .unwrap()
          .is_some());
      }
      let now = started.elapsed();
      // What the pass did before: every process, once per known instance and
      // once more for the profile's own, for every profile.
      let started = std::time::Instant::now();
      const SCANS: u32 = 5;
      for _ in 0..SCANS {
        std::hint::black_box(crate::proxy_storage::process_table(
          sysinfo::RefreshKind::nothing().with_processes(sysinfo::ProcessRefreshKind::everything()),
        ));
      }
      let scan = started.elapsed() / SCANS;
      let before = scan * (count * (count + 1)) as u32;
      println!("open={count} pass={now:?} scan={scan:?} before~={before:?}");
      for (mut child, _) in browsers {
        let _ = child.kill();
        let _ = child.wait();
      }
    }
  }
}
