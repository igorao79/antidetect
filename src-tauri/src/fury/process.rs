//! Starting, finding and stopping a Fury core.
//!
//! The switches follow Fury's own launcher (`agent/src/launcher.rs` at the
//! pinned release), adapted to Owl's local proxy worker. The config never
//! appears in argv: it travels as an inherited open file (`--fury-fp-fd=3` on
//! Unix, a handle on Windows; `fury_platform::Carrier`). A browser's process
//! is found again by its `--user-data-dir`, which also works after the app
//! restarts.

use std::path::Path;
use std::process::Stdio;

/// Chromium features every launch turns off, in one `--disable-features`
/// (Chromium keeps only the last such switch).
///
/// `DeviceBoundSessions` and `KeychainKeyProviderUserDataDirProtection` are
/// Fury's: the first ties a login to one machine's TPM, the second made
/// Chromium 158 delete every cookie of a non-default user data dir on a Mac.
/// The spare renderers and the preloaded toolbar pages cost each profile some
/// 40 MB before anything needs them. The rest keep speculative loads and name
/// lookups inside the profile's proxy.
#[cfg(target_os = "macos")]
const DISABLED_FEATURES: &str = "DeviceBoundSessions,KeychainKeyProviderUserDataDirProtection,DialMediaRouteProvider,DnsOverHttps,AsyncDns,Prefetch,PrefetchProxy,SpeculationRulesPrefetchFuture,NoStatePrefetch,SpareRendererForSitePerProcess,MultipleSpareRPHs,PreloadTopChromeWebUI";
#[cfg(not(target_os = "macos"))]
const DISABLED_FEATURES: &str = "DeviceBoundSessions,DialMediaRouteProvider,DnsOverHttps,AsyncDns,Prefetch,PrefetchProxy,SpeculationRulesPrefetchFuture,NoStatePrefetch,SpareRendererForSitePerProcess,MultipleSpareRPHs,PreloadTopChromeWebUI";

/// Fury's: a TPM-bound Google session cannot move with the profile, and the
/// last session goes on. Without the second, cookies that end with the session,
/// where many logins live, would be gone at the next launch. It reopens the
/// tabs too, whatever the switches say (`forget_open_tabs`).
const ENABLED_FEATURES: &str =
  "BoundSessionCredentialsKillSwitch,SessionRestoreInfobar:continue_session/true";

/// Turned off with "Save traffic": the model behind suggestions in an address
/// bar that is offline, 5 MB for every new profile.
const SAVER_DISABLED_FEATURES: &str =
  "OmniboxOnDeviceHeadProviderIncognito,OmniboxOnDeviceHeadProviderNonIncognito";

/// Everything a launch needs besides the config.
pub struct LaunchRequest<'a> {
  pub executable: &'a Path,
  pub profile_path: &'a str,
  pub profile_id: &'a str,
  pub config: &'a serde_json::Value,
  pub ui_locale: &'a str,
  /// The local proxy worker, e.g. `socks5://127.0.0.1:1234`.
  pub proxy_url: &'a str,
  pub urls: &'a [String],
  pub restore: bool,
  pub remote_debugging_port: u16,
  pub headless: bool,
  pub ephemeral: bool,
  pub save_traffic: bool,
  pub extension_paths: &'a [String],
}

/// A headless window has no monitor to read, so it is given the persona's
/// screen (`--screen-info`, Fury's `headless_screen_info`).
fn headless_screen_info(config: &serde_json::Value) -> Option<String> {
  let screen = &config["screen"];
  let n = |key: &str| screen[key].as_u64().map(|v| v as u32);
  let (width, height) = (n("width")?, n("height")?);
  let depth = n("colorDepth").unwrap_or(24);
  let (avail_width, avail_height) = (
    n("availWidth").unwrap_or(width),
    n("availHeight").unwrap_or(height),
  );
  let reserved = height.saturating_sub(avail_height);
  let top = n("availTop").unwrap_or(0).min(reserved);
  let ratio = screen["devicePixelRatio"].as_f64().unwrap_or(1.0);
  Some(format!(
    "{{{width}x{height} devicePixelRatio={ratio} colorDepth={depth} workAreaTop={top} workAreaBottom={} workAreaRight={}}}",
    reserved - top,
    width.saturating_sub(avail_width)
  ))
}

/// The keychain password `--use-mock-keychain` gives Chromium on macOS. Fury
/// seals its cookies with it, so reading them back needs the same one.
pub const MOCK_KEYCHAIN_PASSWORD: &[u8] = b"mock_password";

fn launch_args(request: &LaunchRequest) -> Vec<String> {
  let disabled_features = if request.save_traffic {
    format!("{DISABLED_FEATURES},{SAVER_DISABLED_FEATURES}")
  } else {
    DISABLED_FEATURES.to_string()
  };
  let mut args = vec![
    format!("--user-data-dir={}", request.profile_path),
    format!("--remote-debugging-port={}", request.remote_debugging_port),
    "--remote-debugging-address=127.0.0.1".to_string(),
    format!("--proxy-server={}", request.proxy_url),
    // No implicit loopback bypass: a page probing local ports goes through
    // the proxy like everything else.
    "--proxy-bypass-list=<-loopback>".to_string(),
    // On macOS Chromium keeps the cache of a profile under Application Support
    // in Library/Caches instead, where clearing and deleting it do not reach.
    format!("--disk-cache-dir={}", request.profile_path),
    "--no-first-run".to_string(),
    "--no-default-browser-check".to_string(),
    "--disable-background-mode".to_string(),
    "--disable-background-networking".to_string(),
    // Downloads of its own parts stay on the browser's network stack, and so
    // on the profile's proxy.
    "--component-updater=disable-background-downloads".to_string(),
    "--disable-domain-reliability".to_string(),
    "--disable-breakpad".to_string(),
    "--safebrowsing-disable-auto-update".to_string(),
    "--disable-quic".to_string(),
    "--dns-prefetch-disable".to_string(),
    "--disable-field-trial-config".to_string(),
    "--hide-crash-restore-bubble".to_string(),
    "--use-mock-keychain".to_string(),
    "--password-store=basic".to_string(),
    format!("--lang={}", request.ui_locale),
    format!("--enable-features={ENABLED_FEATURES}"),
    format!("--disable-features={disabled_features}"),
  ];
  // Started elevated on Windows, Chromium restarts itself through Explorer
  // without the inherited config and stops.
  if cfg!(windows) {
    args.push("--do-not-de-elevate".to_string());
  }
  if super::lookups::settings_are_overruled() {
    args.push(super::lookups::NO_LOOKUPS.to_string());
  }
  if request.headless {
    args.push("--headless=new".to_string());
    if let Some(info) = headless_screen_info(request.config) {
      args.push(format!("--screen-info={info}"));
    }
  }
  if request.ephemeral {
    args.push("--disk-cache-size=1".to_string());
    args.push("--disable-sync".to_string());
  }
  if !request.extension_paths.is_empty() {
    let list = request.extension_paths.join(",");
    args.push(format!("--disable-extensions-except={list}"));
    args.push(format!("--load-extension={list}"));
  }
  if request.restore {
    args.push("--restore-last-session".into());
  }
  args.extend_from_slice(request.urls);
  args
}

/// Drops the list of open tabs, so that a launch that is not to reopen them
/// does not. The session's cookies stay, and so do the recently closed tabs.
fn forget_open_tabs(profile_path: &Path) {
  let Ok(entries) = std::fs::read_dir(profile_path.join("Default/Sessions")) else {
    return;
  };
  for entry in entries.flatten() {
    if !entry.file_name().to_string_lossy().starts_with("Session_") {
      continue;
    }
    if let Err(e) = std::fs::remove_file(entry.path()) {
      log::warn!("Open tabs of the last Fury session not dropped err=\"{e}\"");
    }
  }
}

/// A running Fury main process.
#[derive(Debug, Clone, PartialEq)]
pub struct FuryProcess {
  pub pid: u32,
  pub cdp_port: Option<u16>,
}

pub async fn launch(request: LaunchRequest<'_>) -> Result<FuryProcess, String> {
  let json = serde_json::to_vec(request.config).map_err(|e| e.to_string())?;
  // Kept until the spawn returns: the child gets the file only while it is open.
  let carrier = fury_platform::Carrier::new(&json, 3)
    .map_err(|e| format!("could not hand the config to Fury: {e}"))?;

  if !request.restore {
    forget_open_tabs(Path::new(request.profile_path));
  }
  let mut args = launch_args(&request);
  // Among the switches, before the start page.
  let slot = args.len() - request.urls.len();
  args.insert(slot, carrier.switch("fury-fp"));
  let mut command = std::process::Command::new(request.executable);
  command
    .args(&args)
    .stdin(Stdio::null())
    .stdout(Stdio::null());
  command.stderr(crate::diagnostics::browser_stderr(
    "fury",
    request.profile_id,
  ));
  carrier.attach(&mut command);

  let mut child = tokio::process::Command::from(command)
    .spawn()
    .map_err(|e| format!("Failed to spawn Fury: {e}"))?;
  drop(carrier);
  let pid = child
    .id()
    .ok_or("Fury did not report a process identifier")?;
  log::info!(
    "Fury spawned pid={pid} profile={} cdp_port={}",
    request.profile_id,
    request.remote_debugging_port
  );

  let profile_id = request.profile_id.to_string();
  tokio::spawn(async move {
    match child.wait().await {
      Ok(status) if status.success() => {
        log::info!("Fury exited pid={pid} profile={profile_id} status=0")
      }
      Ok(status) => log::warn!("Fury exited pid={pid} profile={profile_id} status=\"{status}\""),
      Err(e) => log::warn!("Fury wait failed pid={pid} err=\"{e}\""),
    }
  });

  Ok(FuryProcess {
    pid,
    cdp_port: Some(request.remote_debugging_port),
  })
}

/// The DevTools port of `cmd` when it is the main browser process of
/// `profile_path`: it names the profile as its user data dir and is not one
/// of Chromium's `--type=` helpers.
fn main_process_cdp_port(cmd: &[&str], profile_path: &str) -> Option<Option<u16>> {
  let user_data_dir = format!("--user-data-dir={profile_path}");
  if !cmd.contains(&user_data_dir.as_str()) || cmd.iter().any(|arg| arg.starts_with("--type=")) {
    return None;
  }
  Some(
    cmd
      .iter()
      .find_map(|arg| arg.strip_prefix("--remote-debugging-port="))
      .and_then(|port| port.parse().ok()),
  )
}

/// The running Fury of `profile_path`, asking for the PID the profile remembers
/// first: walking every process for every open profile is what made many open
/// profiles slow.
pub fn find_running(profile_path: &str, stored_pid: Option<u32>) -> Option<FuryProcess> {
  let remembered = stored_pid.and_then(|pid| {
    let cmd = crate::proxy_storage::process_command_line(pid)?;
    let cmd: Vec<&str> = cmd.iter().map(String::as_str).collect();
    main_process_cdp_port(&cmd, profile_path).map(|cdp_port| FuryProcess { pid, cdp_port })
  });
  remembered.or_else(|| find_by_profile(profile_path))
}

/// The running Fury of `profile_path`, if any.
pub fn find_by_profile(profile_path: &str) -> Option<FuryProcess> {
  use sysinfo::{ProcessRefreshKind, RefreshKind, UpdateKind};
  let system = crate::proxy_storage::process_table(
    RefreshKind::nothing().with_processes(
      ProcessRefreshKind::nothing()
        .with_cmd(UpdateKind::OnlyIfNotSet)
        .without_tasks(),
    ),
  );
  system.processes().iter().find_map(|(pid, process)| {
    let cmd: Vec<&str> = process.cmd().iter().filter_map(|a| a.to_str()).collect();
    main_process_cdp_port(&cmd, profile_path).map(|cdp_port| FuryProcess {
      pid: pid.as_u32(),
      cdp_port,
    })
  })
}

fn devtools_client(timeout_secs: u64) -> Result<reqwest::Client, String> {
  reqwest::Client::builder()
    .no_proxy()
    .timeout(std::time::Duration::from_secs(timeout_secs))
    .build()
    .map_err(|e| e.to_string())
}

/// Ask the browser to shut itself down with `Browser.close`, so it writes its
/// cookies and session first. The browser may drop the socket before it
/// answers; the caller watches the process, not the reply.
pub async fn close_gracefully(cdp_port: u16) -> Result<(), String> {
  use futures_util::{SinkExt, StreamExt};

  let version: serde_json::Value = devtools_client(3)?
    .get(format!("http://127.0.0.1:{cdp_port}/json/version"))
    .send()
    .await
    .map_err(|e| format!("DevTools endpoint did not answer: {e}"))?
    .json()
    .await
    .map_err(|e| e.to_string())?;
  let ws_url = version["webSocketDebuggerUrl"]
    .as_str()
    .ok_or("the browser reported no webSocketDebuggerUrl")?;

  let (mut socket, _) = tokio_tungstenite::connect_async(ws_url)
    .await
    .map_err(|e| format!("could not open the DevTools socket: {e}"))?;
  socket
    .send(tokio_tungstenite::tungstenite::Message::text(
      r#"{"id":1,"method":"Browser.close"}"#,
    ))
    .await
    .map_err(|e| format!("could not send Browser.close: {e}"))?;
  let _ = tokio::time::timeout(std::time::Duration::from_secs(2), socket.next()).await;
  Ok(())
}

/// Open `url` in a new tab of a running browser over its DevTools endpoint.
pub async fn open_url(cdp_port: u16, url: &str) -> Result<(), String> {
  let endpoint = format!(
    "http://127.0.0.1:{cdp_port}/json/new?{}",
    urlencoding::encode(url)
  );
  let response = devtools_client(5)?
    .put(&endpoint)
    .send()
    .await
    .map_err(|e| format!("Fury DevTools endpoint did not answer: {e}"))?;
  if response.status().is_success() {
    Ok(())
  } else {
    Err(format!(
      "Fury refused to open the URL: HTTP {}",
      response.status().as_u16()
    ))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn request<'a>(config: &'a serde_json::Value, extensions: &'a [String]) -> LaunchRequest<'a> {
    LaunchRequest {
      executable: Path::new("/x/Fury"),
      profile_path: "/p/profile",
      profile_id: "id",
      config,
      ui_locale: "de",
      proxy_url: "socks5://127.0.0.1:4000",
      urls: &[],
      restore: false,
      remote_debugging_port: 9333,
      headless: true,
      ephemeral: false,
      save_traffic: false,
      extension_paths: extensions,
    }
  }

  #[test]
  fn session_restore_and_explicit_tabs_are_separate() {
    let config = serde_json::json!({});
    let mut launch = request(&config, &[]);
    launch.restore = true;
    assert!(launch_args(&launch)
      .iter()
      .any(|arg| arg == "--restore-last-session"));
    let sites = vec![
      "https://first.example/".to_owned(),
      "https://second.example/".to_owned(),
    ];
    launch.restore = false;
    launch.urls = &sites;
    let args = launch_args(&launch);
    assert!(!args.iter().any(|arg| arg == "--restore-last-session"));
    assert!(args.ends_with(&sites));
  }

  #[test]
  fn only_the_open_tabs_are_forgotten() {
    let profile = tempfile::tempdir().unwrap();
    forget_open_tabs(profile.path());
    let sessions = profile.path().join("Default/Sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    for name in ["Session_1", "Session_2", "Tabs_1"] {
      std::fs::write(sessions.join(name), "").unwrap();
    }

    forget_open_tabs(profile.path());

    let left: Vec<_> = std::fs::read_dir(&sessions)
      .unwrap()
      .map(|entry| entry.unwrap().file_name())
      .collect();
    assert_eq!(left, ["Tabs_1"]);
  }

  #[test]
  fn everything_goes_through_the_proxy_and_the_url_comes_last() {
    let config =
      serde_json::json!({ "screen": { "width": 1920, "height": 1080, "availHeight": 1040 } });
    let urls = vec!["https://example.com".to_string()];
    let args = launch_args(&LaunchRequest {
      urls: &urls,
      ..request(&config, &[])
    });
    assert!(args.contains(&"--proxy-server=socks5://127.0.0.1:4000".to_string()));
    assert!(args.contains(&"--proxy-bypass-list=<-loopback>".to_string()));
    assert!(args.contains(&"--disable-quic".to_string()));
    assert!(args.contains(&"--component-updater=disable-background-downloads".to_string()));
    // Shows a warning bar, so only where the settings against lookups do not hold.
    assert_eq!(
      args.iter().any(|a| a.starts_with("--host-resolver-rules")),
      crate::fury::lookups::settings_are_overruled()
    );
    assert!(args.contains(&"--lang=de".to_string()));
    assert_eq!(
      args
        .iter()
        .filter(|a| a.starts_with("--disable-features="))
        .count(),
      1
    );
    assert!(args
      .iter()
      .any(|a| a.starts_with("--screen-info={1920x1080 ")));
    assert_eq!(args.last().map(String::as_str), Some("https://example.com"));
    assert!(!args.iter().any(|a| a.contains("fury-fp")), "{args:?}");
  }

  #[test]
  fn saving_traffic_adds_to_what_every_launch_turns_off() {
    let config = serde_json::json!({});
    let disabled = |save_traffic| {
      launch_args(&LaunchRequest {
        save_traffic,
        ..request(&config, &[])
      })
      .into_iter()
      .filter(|arg| arg.starts_with("--disable-features="))
      .collect::<Vec<_>>()
    };
    let usual = disabled(false);
    let saving = disabled(true);
    assert!(!usual[0].contains("OnDeviceHead"));
    assert_eq!(saving.len(), 1, "Chromium keeps only the last such switch");
    assert_eq!(saving[0], format!("{},{SAVER_DISABLED_FEATURES}", usual[0]));
  }

  #[test]
  fn the_cache_stays_in_the_profile() {
    let config = serde_json::json!({});
    let args = launch_args(&request(&config, &[]));
    assert!(args.contains(&"--disk-cache-dir=/p/profile".to_string()));
  }

  #[test]
  fn extensions_come_as_a_pair() {
    let config = serde_json::json!({});
    let extensions = vec!["/e/a".to_string(), "/e/b".to_string()];
    let args = launch_args(&request(&config, &extensions));
    assert!(args.contains(&"--load-extension=/e/a,/e/b".to_string()));
    assert!(args.contains(&"--disable-extensions-except=/e/a,/e/b".to_string()));
  }

  #[test]
  fn only_the_main_process_of_the_profile_matches() {
    let main = [
      "Fury",
      "--user-data-dir=/p/profile",
      "--remote-debugging-port=9333",
    ];
    assert_eq!(main_process_cdp_port(&main, "/p/profile"), Some(Some(9333)));
    let helper = [
      "Fury Helper",
      "--type=renderer",
      "--user-data-dir=/p/profile",
    ];
    assert_eq!(main_process_cdp_port(&helper, "/p/profile"), None);
    assert_eq!(main_process_cdp_port(&main, "/p/other"), None);
  }
}
