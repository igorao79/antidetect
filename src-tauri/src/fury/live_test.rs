//! Launches a real Fury core, headless, and reads what a page sees.
//!
//! Ignored by default: it needs a core on disk. Run it with
//! `OWL_FURY_CORE=/path/to/Fury.app cargo test --lib fury::live_test -- --ignored --nocapture`
//! (on Windows, the folder holding `chrome.exe`).

use super::config::{launch_config, ExitPlace, FuryConfig};
use super::process::{self, LaunchRequest};
use crate::cookie_manager::{CookieManager, CookieWriteMode, UnifiedCookie};
use crate::profile::manager::ProfileManager;
use crate::profile::BrowserProfile;
use crate::traffic_bench::{self, Bench};
use futures_util::{SinkExt, StreamExt};
use std::path::PathBuf;
use std::time::Duration;

const PROBE: &str = r#"(() => {
  const c = document.createElement('canvas');
  c.width = 220; c.height = 40;
  const g = c.getContext('2d');
  g.textBaseline = 'top'; g.font = '16px Arial'; g.fillStyle = '#f60';
  g.fillRect(0, 0, 220, 40); g.fillStyle = '#069'; g.fillText('Owl Fury 1.0 😀', 4, 8);
  const gl = document.createElement('canvas').getContext('webgl');
  const dbg = gl && gl.getExtension('WEBGL_debug_renderer_info');
  return JSON.stringify({
    userAgent: navigator.userAgent,
    platform: navigator.platform,
    languages: navigator.languages,
    timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,
    locale: Intl.DateTimeFormat().resolvedOptions().locale,
    screen: [screen.width, screen.height],
    cores: navigator.hardwareConcurrency,
    webdriver: navigator.webdriver,
    gpu: dbg ? gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL) : null,
    canvas: c.toDataURL().length + ':' + c.toDataURL().slice(-48),
  });
})()"#;

fn executable() -> Option<PathBuf> {
  let core = PathBuf::from(std::env::var_os("OWL_FURY_CORE")?);
  Some(if cfg!(target_os = "macos") {
    core.join("Contents/MacOS/Fury")
  } else {
    core.join("chrome.exe")
  })
}

async fn page_socket(
  port: u16,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
  let client = reqwest::Client::builder().no_proxy().build().unwrap();
  for _ in 0..60 {
    if let Ok(response) = client
      .get(format!("http://127.0.0.1:{port}/json/list"))
      .send()
      .await
    {
      if let Ok(targets) = response.json::<Vec<serde_json::Value>>().await {
        if let Some(ws) = targets
          .iter()
          .find(|t| t["type"] == "page")
          .and_then(|t| t["webSocketDebuggerUrl"].as_str())
        {
          return tokio_tungstenite::connect_async(ws).await.unwrap().0;
        }
      }
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
  panic!("Fury's DevTools endpoint never listed a page");
}

async fn cdp(port: u16, method: &str, params: serde_json::Value) -> serde_json::Value {
  let reply = ask(port, method, params).await;
  assert!(reply["error"].is_null(), "{method} failed: {reply}");
  reply["result"].clone()
}

/// Waits for `address` to be the page in the tab. Asked while it is still on
/// its way, the blank page before it takes the answer along when it goes.
async fn loaded(port: u16, address: &str) {
  let params = serde_json::json!({
    "expression": "document.readyState === 'complete' && location.href", "returnByValue": true,
  });
  for _ in 0..60 {
    let reply = ask(port, "Runtime.evaluate", params.clone()).await;
    if reply["result"]["result"]["value"] == address {
      return;
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
  panic!("{address} never loaded");
}

async fn ask(port: u16, method: &str, params: serde_json::Value) -> serde_json::Value {
  let mut socket = page_socket(port).await;
  let call = serde_json::json!({ "id": 1, "method": method, "params": params });
  socket
    .send(tokio_tungstenite::tungstenite::Message::text(
      call.to_string(),
    ))
    .await
    .unwrap();
  while let Some(Ok(message)) = socket.next().await {
    let Ok(reply) = serde_json::from_str::<serde_json::Value>(message.to_text().unwrap_or(""))
    else {
      continue;
    };
    if reply["id"] == 1 {
      return reply;
    }
  }
  panic!("the page socket closed before {method} answered");
}

async fn probe(port: u16) -> serde_json::Value {
  let params = serde_json::json!({ "expression": PROBE, "returnByValue": true });
  let result = cdp(port, "Runtime.evaluate", params).await;
  let text = result["result"]["value"]
    .as_str()
    .unwrap_or_else(|| panic!("probe failed: {result}"));
  serde_json::from_str(text).unwrap()
}

/// A running headless core and its DevTools port.
async fn start(config: &FuryConfig, profile_path: &str, place: &ExitPlace) -> (u16, u32) {
  // Nothing listens there: about:blank needs no network.
  let urls = ["about:blank".to_string()];
  start_with(
    config,
    profile_path,
    place,
    "socks5://127.0.0.1:9",
    false,
    &urls,
  )
  .await
}

async fn start_with(
  config: &FuryConfig,
  profile_path: &str,
  place: &ExitPlace,
  proxy_url: &str,
  restore: bool,
  urls: &[String],
) -> (u16, u32) {
  let executable = executable().unwrap();
  let version = super::browser::core_version(&executable).expect("core version");
  let launch = launch_config(config, place, &version).expect("launch config");
  super::settings::write(std::path::Path::new(profile_path), config).expect("settings");
  let port = std::net::TcpListener::bind("127.0.0.1:0")
    .unwrap()
    .local_addr()
    .unwrap()
    .port();
  let running = process::launch(LaunchRequest {
    executable: &executable,
    profile_path,
    profile_id: "live-test",
    config: &launch.core,
    ui_locale: &launch.ui_locale,
    proxy_url,
    urls,
    restore,
    remote_debugging_port: port,
    headless: true,
    ephemeral: false,
    save_traffic: config.save_traffic.unwrap_or(false),
    extension_paths: &[],
  })
  .await
  .expect("launch");
  (port, running.pid)
}

async fn stop(port: u16, profile_path: &str) {
  process::close_gracefully(port)
    .await
    .expect("Browser.close");
  for _ in 0..40 {
    if process::find_by_profile(profile_path).is_none() {
      return;
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
  panic!("Fury did not exit after Browser.close");
}

async fn run_once(config: &FuryConfig, profile_path: &str, place: &ExitPlace) -> serde_json::Value {
  let (port, pid) = start(config, profile_path, place).await;
  let seen = probe(port).await;
  assert_eq!(
    process::find_by_profile(profile_path).map(|found| found.pid),
    Some(pid),
    "the running core is found again by its profile folder"
  );
  stop(port, profile_path).await;
  seen
}

const COOKIE_HOST: &str = ".example.test";

/// The browser's own view of its cookies, as `name=value`.
async fn browser_cookies(port: u16) -> Vec<String> {
  let result = cdp(port, "Network.getAllCookies", serde_json::json!({})).await;
  let mut cookies: Vec<String> = result["cookies"]
    .as_array()
    .expect("cookies")
    .iter()
    .map(|c| {
      format!(
        "{}={}",
        c["name"].as_str().unwrap(),
        c["value"].as_str().unwrap()
      )
    })
    .collect();
  cookies.sort();
  cookies
}

fn owl_cookies(profile_id: &str) -> Vec<String> {
  let mut cookies: Vec<String> = CookieManager::read_cookies(profile_id)
    .expect("read cookies")
    .domains
    .into_iter()
    .flat_map(|domain| domain.cookies)
    .map(|c| format!("{}={}", c.name, c.value))
    .collect();
  cookies.sort();
  cookies
}

fn owl_writes(db_path: &std::path::Path, name: &str, value: &str) {
  let cookie = UnifiedCookie {
    name: name.to_string(),
    value: value.to_string(),
    domain: COOKIE_HOST.to_string(),
    path: "/".to_string(),
    expires: 2_000_000_000,
    is_secure: true,
    is_http_only: true,
    same_site: 0,
    creation_time: 1_700_000_000,
    last_accessed: 1_700_000_000,
  };
  CookieManager::write_chrome_cookies(db_path, &[cookie], CookieWriteMode::Merge).expect("write");
}

#[tokio::test]
#[serial_test::serial]
#[ignore = "needs a Fury core: set OWL_FURY_CORE"]
async fn a_core_and_owl_read_the_cookies_each_other_wrote() {
  // Owl opens what Fury sealed on macOS only.
  if !cfg!(target_os = "macos") {
    return;
  }
  let Some(_) = executable() else {
    panic!("set OWL_FURY_CORE");
  };
  let data = tempfile::tempdir().unwrap();
  let _guard = crate::app_dirs::set_test_data_dir(data.path().to_path_buf());
  let profile = BrowserProfile {
    id: uuid::Uuid::new_v4(),
    name: "live cookies".to_string(),
    browser: "fury".to_string(),
    ..Default::default()
  };
  let manager = ProfileManager::instance();
  manager.save_profile(&profile).unwrap();
  let id = profile.id.to_string();
  let dir = profile.get_profile_data_path(&manager.get_profiles_dir());
  let path = dir.to_string_lossy().to_string();
  let db_path = CookieManager::wayfern_cookie_path(&dir);
  let config = FuryConfig::new_profile();
  let place = ExitPlace {
    timezone: Some("Europe/Berlin".to_string()),
    locale: Some("de-DE".to_string()),
    coordinates: Some((52.52, 13.40)),
    ip: Some("203.0.113.7".to_string()),
  };

  // Imported into a profile that never ran, the way Owl creates its store.
  CookieManager::create_empty_chrome_cookies_db(&db_path).unwrap();
  owl_writes(&db_path, "imported", "from-owl");

  let (port, _) = start(&config, &path, &place).await;
  assert_eq!(browser_cookies(port).await, ["imported=from-owl"]);
  let params = serde_json::json!({
    "name": "made", "value": "by-fury", "domain": COOKIE_HOST, "path": "/",
    "secure": true, "httpOnly": true, "expires": 2_000_000_000u64,
  });
  cdp(port, "Network.setCookie", params).await;
  stop(port, &path).await;

  assert_eq!(owl_cookies(&id), ["imported=from-owl", "made=by-fury"]);

  // Over a row the core itself sealed.
  owl_writes(&db_path, "made", "over-owl");

  let (port, _) = start(&config, &path, &place).await;
  let seen = browser_cookies(port).await;
  stop(port, &path).await;
  assert_eq!(seen, ["imported=from-owl", "made=over-owl"]);
}

#[tokio::test]
#[ignore = "needs a Fury core: set OWL_FURY_CORE"]
async fn a_profile_shows_its_own_machine_and_keeps_it_across_launches() {
  let Some(_) = executable() else {
    panic!("set OWL_FURY_CORE");
  };
  let place = ExitPlace {
    timezone: Some("Europe/Berlin".to_string()),
    locale: Some("de-DE".to_string()),
    coordinates: Some((52.52, 13.40)),
    ip: Some("203.0.113.7".to_string()),
  };
  // One follows the exit's country, the other speaks this computer's language.
  let first = FuryConfig {
    language: Some("proxy".to_string()),
    ..FuryConfig::new_profile()
  };
  let second = FuryConfig::new_profile();
  let dir_a = tempfile::tempdir().unwrap();
  let dir_b = tempfile::tempdir().unwrap();
  let path_a = dir_a.path().to_string_lossy().to_string();
  let path_b = dir_b.path().to_string_lossy().to_string();

  let a1 = run_once(&first, &path_a, &place).await;
  let a2 = run_once(&first, &path_a, &place).await;
  let b = run_once(&second, &path_b, &place).await;
  println!("A  {a1}\nA' {a2}\nB  {b}");

  assert_eq!(a1["timeZone"], "Europe/Berlin");
  assert_eq!(a1["languages"][0], "de-DE");
  assert_eq!(
    b["languages"][0].as_str(),
    crate::interface_language::resolve_profile_language(None).as_deref()
  );
  assert_eq!(a1["webdriver"], false);
  assert_eq!(a1, a2, "a profile is the same machine at every launch");
  assert_ne!(a1["canvas"], b["canvas"], "two profiles draw differently");
}

/// A SOCKS5 proxy that answers every connection as a web site whose page may be
/// cached. Returns its port.
async fn site_behind_a_proxy() -> u16 {
  use tokio::io::{AsyncReadExt, AsyncWriteExt};
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let port = listener.local_addr().unwrap().port();
  tokio::spawn(async move {
    while let Ok((mut socket, _)) = listener.accept().await {
      tokio::spawn(async move {
        let mut bytes = [0; 4096];
        let _ = socket.read(&mut bytes).await;
        let _ = socket.write_all(&[5, 0]).await;
        let _ = socket.read(&mut bytes).await;
        let _ = socket.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await;
        let _ = socket.read(&mut bytes).await;
        let body = format!("<!doctype html><title>p</title>{}", "cached ".repeat(400));
        let answer = format!(
          "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nCache-Control: max-age=86400\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
          body.len()
        );
        let _ = socket.write_all(answer.as_bytes()).await;
      });
    }
  });
  port
}

/// The addresses of the open tabs.
async fn tabs(port: u16) -> Vec<String> {
  let client = reqwest::Client::builder().no_proxy().build().unwrap();
  let list = client
    .get(format!("http://127.0.0.1:{port}/json/list"))
    .send()
    .await
    .unwrap();
  let targets: Vec<serde_json::Value> = list.json().await.unwrap();
  targets
    .iter()
    .filter(|t| t["type"] == "page")
    .map(|t| t["url"].as_str().unwrap_or_default().to_string())
    .collect()
}

/// What Chromium's own network log says it looked up or connected to itself.
fn went_out_directly(net_log: &std::path::Path) -> Vec<String> {
  let text = std::fs::read_to_string(net_log).unwrap();
  let log: serde_json::Value = serde_json::from_str(&text).unwrap();
  let types = &log["constants"]["logEventTypes"];
  let number = |name: &str| types[name].as_u64();
  let connect = number("TCP_CONNECT_ATTEMPT").expect("a known event name");
  let by_the_system = number("HOST_RESOLVER_SYSTEM_TASK").expect("a known event name");
  // A secure one is DNS over HTTPS, which connects over TCP or not at all.
  let by_the_core = number("HOST_RESOLVER_DNS_TASK").expect("a known event name");
  log["events"]
    .as_array()
    .unwrap()
    .iter()
    .filter(|event| {
      let kind = event["type"].as_u64().unwrap();
      let address = event["params"]["address"].as_str();
      kind == by_the_system
        || (kind == by_the_core && event["params"]["secure"] == false)
        // Port 1 is where the lookups are pointed: nothing may try even that.
        || (kind == connect
          && address.is_some_and(|a| !a.starts_with("127.0.0.1:") || a == "127.0.0.1:1"))
    })
    .map(|event| event["params"].to_string())
    .collect()
}

const WEBRTC: &str = r#"(async () => {
  const pc = new RTCPeerConnection({ iceServers: [
    { urls: 'stun:stun.owl-live-test.invalid:3478' },
    { urls: 'turn:turn.owl-live-test.invalid:3478', username: 'u', credential: 'p' },
  ] });
  pc.createDataChannel('x');
  const seen = [];
  pc.onicecandidate = (e) => e.candidate && seen.push(e.candidate.candidate);
  await pc.setLocalDescription(await pc.createOffer());
  await new Promise((r) => setTimeout(r, 6000));
  return JSON.stringify(seen);
})()"#;

#[tokio::test]
#[ignore = "needs a Fury core: set OWL_FURY_CORE"]
async fn a_core_looks_nothing_up_itself_and_keeps_its_cache_and_session_in_the_profile() {
  let config = FuryConfig::new_profile();
  let place = ExitPlace {
    timezone: Some("Europe/Berlin".to_string()),
    ip: Some("203.0.113.7".to_string()),
    ..Default::default()
  };
  let dir = tempfile::tempdir().unwrap();
  let path = dir.path().join("profile").to_string_lossy().to_string();
  let net_log = dir.path().join("net.json");
  let proxy = format!("socks5://127.0.0.1:{}", site_behind_a_proxy().await);
  let run = |restore: bool, urls: Vec<String>| {
    let (config, path, place, proxy) = (&config, &path, &place, &proxy);
    async move {
      start_with(config, path, place, proxy, restore, &urls)
        .await
        .0
    }
  };

  let log = format!("--log-net-log={}", net_log.display());
  let port = run(false, vec![log, "http://shop.test/first".to_string()]).await;
  loaded(port, "http://shop.test/first").await;
  let params = serde_json::json!({
    "expression": WEBRTC, "returnByValue": true, "awaitPromise": true,
  });
  let answer = cdp(port, "Runtime.evaluate", params).await;
  let candidates = answer["result"]["value"]
    .as_str()
    .unwrap_or_default()
    .to_string();
  println!("candidates {candidates}");
  stop(port, &path).await;

  assert_eq!(went_out_directly(&net_log), Vec::<String>::new());
  let candidates: Vec<String> = serde_json::from_str(&candidates).unwrap();
  assert!(candidates.iter().any(|c| c.contains("203.0.113.7")));
  assert!(candidates.iter().any(|c| c.contains(".local ")));
  assert!(candidates
    .iter()
    .all(|c| c.contains("203.0.113.7") || c.contains(".local ")));
  let cache = std::path::Path::new(&path).join("Default/Cache/Cache_Data");
  assert!(std::fs::read_dir(&cache).is_ok_and(|mut files| files.next().is_some()));

  let port = run(true, vec!["http://shop.test/link".to_string()]).await;
  page_socket(port).await;
  tokio::time::sleep(Duration::from_secs(3)).await;
  let joined = tabs(port).await;
  // A login that ends with the session.
  let params = serde_json::json!({ "expression": "document.cookie = 'login=1'" });
  cdp(port, "Runtime.evaluate", params).await;
  stop(port, &path).await;
  println!("restored with a link {joined:?}");
  for page in ["/first", "/link"] {
    assert!(joined.iter().any(|url| url.ends_with(page)), "{joined:?}");
  }

  let port = run(false, vec!["about:blank".to_string()]).await;
  page_socket(port).await;
  tokio::time::sleep(Duration::from_secs(3)).await;
  let blank = tabs(port).await;
  stop(port, &path).await;
  println!("without restoring {blank:?}");
  assert_eq!(blank, ["about:blank"]);

  let port = run(false, vec!["http://shop.test/later".to_string()]).await;
  loaded(port, "http://shop.test/later").await;
  let params = serde_json::json!({ "expression": "document.cookie", "returnByValue": true });
  let cookies = cdp(port, "Runtime.evaluate", params).await;
  let later = tabs(port).await;
  stop(port, &path).await;
  assert_eq!(later, ["http://shop.test/later"]);
  assert_eq!(cookies["result"]["value"], "login=1", "the login stays");
}

async fn evaluate(port: u16, expression: &str, by_the_person: bool) -> serde_json::Value {
  let params = serde_json::json!({
    "expression": expression, "returnByValue": true, "awaitPromise": true,
    "userGesture": by_the_person,
  });
  cdp(port, "Runtime.evaluate", params).await["result"]["value"].clone()
}

/// What a launch downloads with the switches off, on and without pictures, and
/// that a switch turned off again brings the pictures back.
#[tokio::test]
#[serial_test::serial]
#[ignore = "needs a Fury core and media: set OWL_FURY_CORE and OWL_TRAFFIC_MEDIA"]
async fn what_the_traffic_switches_save() {
  let version = super::browser::core_version(&executable().expect("set OWL_FURY_CORE"))
    .expect("core version")
    .full;
  let bench = Bench::start().await;
  let proxy = format!("socks5://127.0.0.1:{}", bench.port);
  let place = ExitPlace::default();
  let blank = ["about:blank".to_string()];
  let home = || serde_json::json!({ "url": traffic_bench::HOME });
  for (setting, save_traffic, block_images) in traffic_bench::cases() {
    for run in 1..=traffic_bench::runs() {
      let dir = tempfile::tempdir().unwrap();
      let path = dir.path().to_string_lossy().to_string();
      let config = FuryConfig {
        save_traffic: Some(save_traffic),
        block_images: Some(block_images),
        ..FuryConfig::new_profile()
      };
      let (port, _) = start_with(&config, &path, &place, &proxy, false, &blank).await;
      let idle = bench.idle().await;
      cdp(port, "Page.navigate", home()).await;
      let page = bench.page().await;
      let players = evaluate(port, traffic_bench::PLAYERS, false).await;
      let pictures = evaluate(port, traffic_bench::PICTURES_SHOWN, false).await;
      println!(
        "fury {version} | {setting} | run {run}\n  idle {}\n  page {}\n  {players}",
        traffic_bench::shown(&idle),
        traffic_bench::shown(&page),
      );
      let expected = if block_images {
        0
      } else {
        traffic_bench::PICTURES
      };
      assert_eq!(pictures, expected, "{setting}");
      let played = evaluate(port, traffic_bench::PRESS_PLAY, true).await;
      assert_eq!(played, true, "{setting}");
      stop(port, &path).await;

      if block_images && run == 1 {
        let config = FuryConfig {
          save_traffic: None,
          block_images: None,
          ..config
        };
        let (port, _) = start_with(&config, &path, &place, &proxy, false, &blank).await;
        cdp(port, "Page.navigate", home()).await;
        bench.page().await;
        let pictures = evaluate(port, traffic_bench::PICTURES_SHOWN, false).await;
        stop(port, &path).await;
        assert_eq!(pictures, traffic_bench::PICTURES, "after switching it off");
      }
    }
  }
}

/// The module a new profile is given works without a download: nothing but the
/// test's own site answers here.
#[cfg(target_os = "macos")]
#[tokio::test]
#[serial_test::serial]
#[ignore = "needs a Fury core: set OWL_FURY_CORE and OWL_WIDEVINE, a folder with a Widevine module"]
async fn a_new_profile_plays_protected_video_with_the_module_of_another() {
  const ASK: &str = "Promise.race([navigator.requestMediaKeySystemAccess('com.widevine.alpha', \
    [{ initDataTypes: ['cenc'], videoCapabilities: [{ contentType: 'video/mp4; codecs=\"avc1.42E01E\"' }] }]) \
    .then(access => access.createMediaKeys()).then(() => 'works', e => e.name), \
    new Promise(r => setTimeout(r, 20000, 'waits'))])";
  let cache = tempfile::tempdir().unwrap();
  let _guard = crate::app_dirs::set_test_cache_dir(cache.path().to_path_buf());
  let given = PathBuf::from(std::env::var_os("OWL_WIDEVINE").expect("OWL_WIDEVINE"));
  let manifest = std::fs::read_to_string(given.join("manifest.json")).unwrap();
  let manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
  let version = manifest["version"].as_str().unwrap();

  let first = tempfile::tempdir().unwrap();
  let folder = first.path().join("WidevineCdm");
  std::fs::create_dir_all(&folder).unwrap();
  let copied = std::process::Command::new("/bin/cp")
    .arg("-R")
    .arg(&given)
    .arg(folder.join(version))
    .status()
    .unwrap();
  assert!(copied.success());

  let without = tempfile::tempdir().unwrap();
  let with = tempfile::tempdir().unwrap();
  let handed = crate::protected_video::hand_on("fury", first.path(), with.path());
  assert_eq!(handed.as_deref(), Some(version));

  let config = FuryConfig::default().completed();
  let place = ExitPlace::default();
  let proxy = format!("socks5://127.0.0.1:{}", site_behind_a_proxy().await);
  let urls = ["http://localhost/".to_string()];
  let mut answers = Vec::new();
  for profile in [&without, &with] {
    let path = profile.path().to_string_lossy().to_string();
    let (port, _) = start_with(&config, &path, &place, &proxy, false, &urls).await;
    loaded(port, "http://localhost/").await;
    let answer = evaluate(port, ASK, false).await;
    println!("protected video: {answer}");
    answers.push(answer);
    stop(port, &path).await;
  }
  assert_ne!(answers[0], "works", "the first one has no module");
  assert_eq!(answers[1], "works");
}
