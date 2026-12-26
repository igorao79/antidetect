//! Launches a real Camoufox, headless, with the preferences and hooks of a
//! launch from Owl.
//!
//! Ignored by default: it needs a build on disk, and it writes Owl's hooks into
//! it, so give it a copy. Run it with
//! `OWL_CAMOUFOX_APP=/path/to/Camoufox.app cargo test --lib camoufox::live_test -- --ignored --nocapture --test-threads=1`.

use super::user_prefs::{DeviceSwitches, LaunchPrefs, LocalProxy};
use crate::traffic_bench::{self, Bench};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn executable() -> PathBuf {
  let app = std::env::var_os("OWL_CAMOUFOX_APP").expect("OWL_CAMOUFOX_APP");
  let executable = PathBuf::from(app).join("Contents/MacOS/camoufox");
  super::last_window::ensure_quit_with_last_window(&executable);
  super::quit::ensure_quit_on_request(&executable);
  executable
}

/// One request a listener saw: its target and its cookies.
type Seen = Arc<Mutex<Vec<(String, String)>>>;

/// Answers every request itself, as a proxy or as a site: `/login/<n>` sets a
/// session cookie and a lasting one to `n`, `/logout` takes both away.
async fn listener() -> (u16, Seen) {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let port = listener.local_addr().unwrap().port();
  let seen = Seen::default();
  let record = seen.clone();
  tokio::spawn(async move {
    while let Ok((mut socket, _)) = listener.accept().await {
      let record = record.clone();
      tokio::spawn(async move {
        let mut head = Vec::new();
        let mut chunk = [0; 4096];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
          match socket.read(&mut chunk).await {
            Ok(n) if n > 0 => head.extend_from_slice(&chunk[..n]),
            _ => return,
          }
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let target = head.split(' ').nth(1).unwrap_or_default().to_string();
        let cookies = head
          .lines()
          .find_map(|line| line.strip_prefix("Cookie: "))
          .unwrap_or_default()
          .to_string();
        record.lock().unwrap().push((target.clone(), cookies));
        if head.starts_with("CONNECT") {
          let _ = socket.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
          return;
        }
        let login = if target.ends_with("/logout") {
          ["sid", "keep"]
            .map(|name| format!("Set-Cookie: {name}=; Path=/; Max-Age=0\r\n"))
            .concat()
        } else if let Some((_, n)) = target.split_once("/login/") {
          format!("Set-Cookie: sid={n}; Path=/\r\nSet-Cookie: keep={n}; Path=/; Max-Age=86400\r\n")
        } else {
          String::new()
        };
        let body = if target.ends_with("/version") {
          head
            .lines()
            .find_map(|line| line.strip_prefix("User-Agent: "))
            .unwrap_or_default()
        } else {
          "<!doctype html><title>shop</title><p>shop"
        };
        let answer = format!(
          "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{login}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
          body.len()
        );
        let _ = socket.write_all(answer.as_bytes()).await;
      });
    }
  });
  (port, seen)
}

struct Browser {
  port: u16,
  child: tokio::process::Child,
  socket:
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
  next_id: u64,
}

fn persona(executable: &Path) -> HashMap<String, Value> {
  let mut builder = super::CamoufoxConfigBuilder::new().operating_system("macos");
  if let Some(version) = super::config::get_firefox_version(executable) {
    builder = builder.ff_version(version);
  }
  builder.build().unwrap().fingerprint_config
}

impl Browser {
  async fn start(
    executable: &Path,
    persona: &HashMap<String, Value>,
    profile: &Path,
    proxy: u16,
    urls: &[&str],
  ) -> Self {
    let switches = DeviceSwitches::default();
    Self::start_with(executable, persona, profile, proxy, true, switches, urls).await
  }

  async fn start_with(
    executable: &Path,
    persona: &HashMap<String, Value>,
    profile: &Path,
    proxy: u16,
    restore: bool,
    switches: DeviceSwitches,
    urls: &[&str],
  ) -> Self {
    super::session_files::hand_over(profile, restore);
    let proxy = LocalProxy::parse(&format!("http://127.0.0.1:{proxy}")).unwrap();
    let mut startup = crate::interface_language::camoufox_prefs(persona, None);
    startup.extend(proxy.prefs());
    let prefs = LaunchPrefs {
      restore,
      proxy: Some(proxy),
      switches,
      ..Default::default()
    };
    prefs.write(profile).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
      .unwrap()
      .local_addr()
      .unwrap()
      .port();
    let child = tokio::process::Command::new(executable)
      .arg("-profile")
      .arg(profile)
      .arg(format!("--remote-debugging-port={port}"))
      .arg("--headless")
      .args(urls.iter().flat_map(|url| ["-new-tab", *url]))
      .envs(super::env_vars::config_to_env_vars(persona).unwrap())
      .envs(super::env_vars::startup_prefs_env(startup))
      .stdout(std::process::Stdio::null())
      .stderr(std::process::Stdio::null())
      .kill_on_drop(true)
      .spawn()
      .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let socket = loop {
      match tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/session")).await {
        Ok((socket, _)) => break socket,
        Err(e) => assert!(Instant::now() < deadline, "no BiDi connection: {e}"),
      }
      tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let mut browser = Self {
      port,
      child,
      socket,
      next_id: 1,
    };
    browser
      .call("session.new", json!({ "capabilities": {} }))
      .await;
    browser
  }

  async fn call(&mut self, method: &str, params: Value) -> Value {
    let id = self.next_id;
    self.next_id += 1;
    let command = json!({ "id": id, "method": method, "params": params }).to_string();
    let answer = async {
      self.socket.send(command.into()).await.unwrap();
      while let Some(Ok(message)) = self.socket.next().await {
        let answer: Value =
          serde_json::from_str(message.to_text().unwrap_or_default()).unwrap_or_default();
        if answer["id"] == id {
          return answer;
        }
      }
      panic!("the session closed before {method} answered");
    };
    tokio::time::timeout(Duration::from_secs(40), answer)
      .await
      .unwrap_or_else(|_| panic!("{method} timed out"))
  }

  /// The open tabs: context id and address.
  async fn tabs(&mut self) -> Vec<(String, String)> {
    let tree = self.call("browsingContext.getTree", json!({})).await;
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    tree["result"]["contexts"]
      .as_array()
      .unwrap_or_else(|| panic!("no tabs: {tree}"))
      .iter()
      .map(|tab| (text(&tab["context"]), text(&tab["url"])))
      .collect()
  }

  /// Wait until the tabs' addresses contain each of `parts`.
  async fn wait_for_tabs(&mut self, parts: &[&str]) -> Vec<(String, String)> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
      let tabs = self.tabs().await;
      if parts
        .iter()
        .all(|part| tabs.iter().any(|(_, url)| url.contains(part)))
      {
        return tabs;
      }
      assert!(Instant::now() < deadline, "{parts:?} not in {tabs:?}");
      tokio::time::sleep(Duration::from_millis(200)).await;
    }
  }

  async fn open(&mut self, url: &str) -> String {
    let tab = self
      .call("browsingContext.create", json!({ "type": "tab" }))
      .await;
    let context = tab["result"]["context"].as_str().unwrap().to_string();
    self.go(&context, url).await;
    context
  }

  async fn go(&mut self, context: &str, url: &str) {
    let params = json!({ "context": context, "url": url, "wait": "complete" });
    self.call("browsingContext.navigate", params).await;
  }

  async fn evaluate(&mut self, context: &str, expression: &str) -> Value {
    let params = json!({
      "expression": expression,
      "target": { "context": context },
      "awaitPromise": true,
    });
    self.call("script.evaluate", params).await["result"]["result"]["value"].clone()
  }

  /// Stop as Owl does, with this automation session still open. Returns how
  /// long the browser took to exit.
  async fn quit(mut self) -> Duration {
    let asked = Instant::now();
    assert!(super::quit::request_quit(self.port).await);
    let status = tokio::time::timeout(Duration::from_secs(10), self.child.wait())
      .await
      .expect("the browser did not exit within 10 s")
      .unwrap();
    assert!(status.success(), "{status}");
    asked.elapsed()
  }
}

/// Exercise the launch path of a stored profile after an engine upgrade.
#[tokio::test]
#[ignore = "needs OWL_CAMOUFOX_APP"]
async fn a_page_and_its_request_name_the_installed_firefox() {
  let executable = executable();
  let major = super::config::get_firefox_version(&executable).unwrap();
  let (proxy, _) = listener().await;
  let profile = tempfile::tempdir().unwrap();
  let mut stored = persona(&executable);
  let ua = stored["navigator.userAgent"].as_str().unwrap();
  let old = super::config::replace_ff_version(ua, major - 1);
  stored.insert("navigator.userAgent".into(), json!(old));
  let mut device = super::fingerprint_keys::for_launch(stored, &executable, "test");
  crate::engine_version::prepare_camoufox(&mut device, &executable, profile.path()).unwrap();
  let mut browser = Browser::start(&executable, &device, profile.path(), proxy, &[]).await;
  let tab = browser.open("http://shop.test/version").await;
  let agent = browser.evaluate(&tab, "navigator.userAgent").await;
  let header = browser.evaluate(&tab, "document.body.textContent").await;
  browser.quit().await;
  assert_eq!(agent, header);
  let ua = agent.as_str().unwrap();
  assert!(ua.contains(&format!("Firefox/{major}.0")), "{ua}");
  assert!(ua.contains(&format!("rv:{major}.0")), "{ua}");
}

/// Each round logs in, opens a second tab and stops about a second later; the
/// next one has to find all of it.
#[tokio::test]
#[ignore = "needs OWL_CAMOUFOX_APP"]
async fn a_stop_keeps_the_last_seconds() {
  let executable = executable();
  let persona = persona(&executable);
  let (proxy, seen) = listener().await;
  let dir = tempfile::tempdir().unwrap();
  let profile = dir.path().join("profile");
  std::fs::create_dir(&profile).unwrap();
  let rounds: u32 = std::env::var("OWL_STOPS")
    .ok()
    .and_then(|n| n.parse().ok())
    .unwrap_or(12);

  let mut exits = Vec::new();
  for round in 0..=rounds {
    let mut browser = Browser::start(&executable, &persona, &profile, proxy, &[]).await;
    if round > 0 {
      let last = round - 1;
      let second = format!("second/{last}");
      let tabs = browser
        .wait_for_tabs(&[&format!("login/{last}"), &second])
        .await;
      let (context, _) = tabs.iter().find(|(_, url)| url.contains(&second)).unwrap();
      let context = context.clone();
      seen.lock().unwrap().clear();
      browser.go(&context, "http://shop.test/check").await;
      let cookies = seen
        .lock()
        .unwrap()
        .iter()
        .find(|(target, _)| target.ends_with("/check"))
        .map(|(_, cookies)| cookies.clone())
        .unwrap_or_default();
      assert!(
        cookies.contains(&format!("sid={last}")),
        "{round}: {cookies}"
      );
      assert!(
        cookies.contains(&format!("keep={last}")),
        "{round}: {cookies}"
      );
      let kept = browser.evaluate(&context, "localStorage.draft").await;
      assert_eq!(kept, json!(last.to_string()), "round {round}");
      for (context, _) in tabs.iter().skip(1) {
        browser
          .call("browsingContext.close", json!({ "context": context }))
          .await;
      }
    }
    let first = browser.tabs().await[0].0.clone();
    browser
      .go(&first, &format!("http://shop.test/login/{round}"))
      .await;
    let second = browser
      .open(&format!("http://shop.test/second/{round}"))
      .await;
    browser
      .evaluate(&second, &format!("localStorage.draft = '{round}'"))
      .await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    exits.push(browser.quit().await.as_millis());
  }
  println!("stops={} exit_ms={exits:?}", exits.len());
}

/// What a page asks of this machine's own addresses reaches the proxy, which
/// decides, and the quit address takes nothing a page could send.
#[tokio::test]
#[ignore = "needs OWL_CAMOUFOX_APP"]
async fn a_page_reaches_loopback_addresses_only_through_the_proxy() {
  let executable = executable();
  let persona = persona(&executable);
  let (proxy, seen) = listener().await;
  let (service, reached) = listener().await;
  let dir = tempfile::tempdir().unwrap();
  let mut browser = Browser::start(&executable, &persona, dir.path(), proxy, &[]).await;
  let page = browser.open("http://shop.test/").await;

  for host in ["127.0.0.1", "localhost", "a.localhost", "[::1]"] {
    let ask = format!(
      "fetch('http://{host}:{service}/', {{ mode: 'no-cors' }}).then(() => 'answered', String)"
    );
    println!("{host}: {}", browser.evaluate(&page, &ask).await);
  }
  let socket = format!(
    "new Promise(r => {{ const s = new WebSocket('ws://127.0.0.1:{service}/'); s.onopen = s.onerror = e => r(e.type); }})"
  );
  println!("socket: {}", browser.evaluate(&page, &socket).await);
  browser
    .go(&page, &format!("http://127.0.0.1:{service}/page"))
    .await;

  assert_eq!(*reached.lock().unwrap(), vec![], "nothing went direct");
  let through_proxy = seen.lock().unwrap().clone();
  let own = format!("127.0.0.1:{service}");
  assert!(
    through_proxy
      .iter()
      .any(|(target, _)| target.contains(&own)),
    "{through_proxy:?}"
  );

  // Without the header the browser answers no, whoever asks.
  let quit = format!("http://127.0.0.1:{}/owl/quit", browser.port);
  let client = reqwest::Client::builder().no_proxy().build().unwrap();
  for request in [
    client.get(&quit).header("X-Owl-Quit", "1"),
    client.post(&quit),
    client.request(reqwest::Method::OPTIONS, &quit),
  ] {
    assert!(!request.send().await.unwrap().status().is_success());
  }
  browser.go(&page, "http://shop.test/still-here").await;
  browser.quit().await;
}

/// A link opened from Owl joins the tabs of the last session.
#[tokio::test]
#[ignore = "needs OWL_CAMOUFOX_APP"]
async fn a_link_joins_the_restored_session() {
  let executable = executable();
  let persona = persona(&executable);
  let (proxy, _) = listener().await;
  let dir = tempfile::tempdir().unwrap();
  let mut browser = Browser::start(&executable, &persona, dir.path(), proxy, &[]).await;
  let first = browser.tabs().await[0].0.clone();
  browser.go(&first, "http://shop.test/first").await;
  browser.open("http://shop.test/second").await;
  browser.quit().await;

  let link = ["http://shop.test/link"];
  let mut browser = Browser::start(&executable, &persona, dir.path(), proxy, &link).await;
  let tabs = browser
    .wait_for_tabs(&["test/first", "test/second", "test/link"])
    .await;
  println!("{tabs:?}");
  browser.quit().await;
}

/// A profile that starts on a blank tab or its own pages stays logged in.
#[tokio::test]
#[ignore = "needs OWL_CAMOUFOX_APP"]
async fn a_start_without_the_last_tabs_keeps_the_logins() {
  let executable = executable();
  let persona = persona(&executable);
  let (proxy, seen) = listener().await;
  let dir = tempfile::tempdir().unwrap();
  let mut browser = Browser::start(&executable, &persona, dir.path(), proxy, &[]).await;
  let first = browser.tabs().await[0].0.clone();
  browser.go(&first, "http://shop.test/login/7").await;
  browser.quit().await;

  // The site logs the person out in the third start, and it stays so.
  for (page, logged_in) in [
    ("own/1", true),
    ("own/2", true),
    ("logout", true),
    ("own/3", false),
  ] {
    let url = format!("http://shop.test/{page}");
    let own = [url.as_str()];
    let mut browser = Browser::start_with(
      &executable,
      &persona,
      dir.path(),
      proxy,
      false,
      DeviceSwitches::default(),
      &own,
    )
    .await;
    let tabs = browser.wait_for_tabs(&[page]).await;
    browser.quit().await;

    assert!(
      !tabs.iter().any(|(_, url)| url.contains("login")),
      "{tabs:?}"
    );
    let asked = seen.lock().unwrap().clone();
    let (_, cookies) = asked
      .iter()
      .find(|(target, _)| target.ends_with(page))
      .unwrap();
    println!("{page}: {cookies}");
    for cookie in ["sid=7", "keep=7"] {
      assert_eq!(cookies.contains(cookie), logged_in, "{page}: {cookies}");
    }
  }
}

/// What a launch downloads with the switches off, on and without pictures.
#[tokio::test]
#[ignore = "needs OWL_CAMOUFOX_APP and OWL_TRAFFIC_MEDIA"]
async fn what_the_traffic_switches_save() {
  let executable = executable();
  let persona = persona(&executable);
  let version = super::config::get_firefox_version(&executable).unwrap_or_default();
  let bench = Bench::start().await;
  for (setting, save_traffic, block_images) in traffic_bench::cases() {
    for run in 1..=traffic_bench::runs() {
      let dir = tempfile::tempdir().unwrap();
      let switches = DeviceSwitches {
        save_traffic,
        block_images,
        ..Default::default()
      };
      let mut browser = Browser::start_with(
        &executable,
        &persona,
        dir.path(),
        bench.port,
        true,
        switches,
        &[],
      )
      .await;
      let idle = bench.idle().await;
      let tab = browser.tabs().await[0].0.clone();
      let open = json!({ "context": tab, "url": traffic_bench::HOME, "wait": "none" });
      browser.call("browsingContext.navigate", open).await;
      let page = bench.page().await;
      let players = browser.evaluate(&tab, traffic_bench::PLAYERS).await;
      let pictures = browser.evaluate(&tab, traffic_bench::PICTURES_SHOWN).await;
      println!(
        "camoufox {version} | {setting} | run {run}\n  idle {}\n  page {}\n  {players}",
        traffic_bench::shown(&idle),
        traffic_bench::shown(&page),
      );
      let expected = if block_images {
        0
      } else {
        traffic_bench::PICTURES
      };
      assert_eq!(pictures, json!(expected), "{setting}");
      if save_traffic {
        assert!(!players.to_string().contains("playing"), "{players}");
      }

      let press = json!({
        "expression": traffic_bench::PRESS_PLAY,
        "target": { "context": tab },
        "awaitPromise": true,
        "userActivation": true,
      });
      let played = browser.call("script.evaluate", press).await;
      assert_eq!(
        played["result"]["result"]["value"], true,
        "{setting}: {played}"
      );
      browser.quit().await;
    }
  }
}

/// The module a new profile is given works without a download: nothing but the
/// test's own site answers here.
#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "needs OWL_CAMOUFOX_APP and OWL_WIDEVINE, a folder with a Widevine module"]
async fn a_new_profile_plays_protected_video_with_the_module_of_another() {
  const ASK: &str = "navigator.requestMediaKeySystemAccess('com.widevine.alpha', \
    [{ initDataTypes: ['cenc'], videoCapabilities: [{ contentType: 'video/mp4; codecs=\"avc1.42E01E\"' }] }]) \
    .then(access => access.createMediaKeys()).then(() => 'works', e => e.name)";
  let cache = tempfile::tempdir().unwrap();
  let _guard = crate::app_dirs::set_test_cache_dir(cache.path().to_path_buf());
  let given = PathBuf::from(std::env::var_os("OWL_WIDEVINE").expect("OWL_WIDEVINE"));
  let manifest = std::fs::read_to_string(given.join("manifest.json")).unwrap();
  let manifest: Value = serde_json::from_str(&manifest).unwrap();
  let version = manifest["version"].as_str().unwrap();

  // As Firefox leaves it: one folder, and the preferences that describe it.
  let first = tempfile::tempdir().unwrap();
  let module = first.path().join("gmp-widevinecdm").join(version);
  std::fs::create_dir_all(&module).unwrap();
  let library = given.join("_platform_specific/mac_arm64/libwidevinecdm.dylib");
  for file in [
    given.join("manifest.json"),
    library.with_extension("dylib.sig"),
    library,
  ] {
    std::fs::copy(&file, module.join(file.file_name().unwrap())).unwrap();
  }
  let prefs = format!(
    "user_pref(\"media.gmp-widevinecdm.version\", \"{version}\");\n\
     user_pref(\"media.gmp-widevinecdm.abi\", \"aarch64-gcc3\");\n\
     user_pref(\"media.gmp-widevinecdm.hashValue\", \"0\");\n"
  );
  std::fs::write(first.path().join("prefs.js"), prefs).unwrap();

  let executable = executable();
  let persona = persona(&executable);
  let (proxy, _) = listener().await;
  let without = tempfile::tempdir().unwrap();
  let with = tempfile::tempdir().unwrap();
  let handed = crate::protected_video::hand_on("camoufox", first.path(), with.path());
  assert_eq!(handed.as_deref(), Some(version));

  let mut answers = Vec::new();
  for profile in [&without, &with] {
    let mut browser = Browser::start(&executable, &persona, profile.path(), proxy, &[]).await;
    let tab = browser.open("http://localhost/").await;
    let asked = format!("Promise.race([{ASK}, new Promise(r => setTimeout(r, 20000, 'waits'))])");
    let answer = browser.evaluate(&tab, &asked).await;
    println!("protected video: {answer}");
    answers.push(answer);
    browser.quit().await;
  }
  assert_ne!(answers[0], "works", "the first one has no module");
  assert_eq!(answers[1], "works");
}
