//! Launches a real Fury core, headless, and reads what a page sees.
//!
//! Ignored by default: it needs a core on disk. Run it with
//! `OWL_FURY_CORE=/path/to/Fury.app cargo test --lib fury::live_test -- --ignored --nocapture`
//! (on Windows, the folder holding `chrome.exe`).

use super::config::{launch_config, ExitPlace, FuryConfig};
use super::process::{self, LaunchRequest};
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

async fn probe(port: u16) -> serde_json::Value {
  let mut socket = page_socket(port).await;
  let call = serde_json::json!({
    "id": 1,
    "method": "Runtime.evaluate",
    "params": { "expression": PROBE, "returnByValue": true },
  });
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
      let text = reply["result"]["result"]["value"]
        .as_str()
        .unwrap_or_else(|| panic!("probe failed: {reply}"));
      return serde_json::from_str(text).unwrap();
    }
  }
  panic!("the page socket closed before the probe answered");
}

async fn run_once(config: &FuryConfig, profile_path: &str, place: &ExitPlace) -> serde_json::Value {
  let executable = executable().unwrap();
  let version = super::browser::core_version(&executable).expect("core version");
  let launch = launch_config(config, place, &version).expect("launch config");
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
    // Nothing listens there: about:blank needs no network.
    proxy_url: "socks5://127.0.0.1:9",
    url: Some("about:blank"),
    remote_debugging_port: port,
    headless: true,
    ephemeral: false,
    extension_paths: &[],
  })
  .await
  .expect("launch");

  let seen = probe(port).await;
  assert_eq!(
    process::find_by_profile(profile_path).map(|found| found.pid),
    Some(running.pid),
    "the running core is found again by its profile folder"
  );

  process::close_gracefully(port)
    .await
    .expect("Browser.close");
  for _ in 0..40 {
    if process::find_by_profile(profile_path).is_none() {
      return seen;
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
  panic!("Fury did not exit after Browser.close");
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
