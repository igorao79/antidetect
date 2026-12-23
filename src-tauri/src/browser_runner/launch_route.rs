//! The one live question a launch puts to its route (fork).
//!
//! A launch used to ask the same proxy up to three times before a window
//! appeared: a check before the launch, the refusal of a dead route, and the
//! lookup of the exit's address. The address, measured through the launch's
//! own local proxy, answers all of it: a route that gives one is alive. The
//! route itself is asked only when the address is slow to come or does not
//! come at all.
//!
//! The local proxy follows the profile's bypass rules. When one of them covers
//! the lookup, the address is asked for through a worker of its own.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use crate::browser::ProxySettings;
use crate::profile::BrowserProfile;

/// How long the measurement runs alone. A proxy on another continent answers
/// within it; one that does not is also asked whether it works at all, so a
/// dead route is not found out only when the measurement gives up.
const MEASUREMENT_HEAD_START: Duration = Duration::from_secs(2);
/// How long the address of a launch's exit may take.
const EXIT_TIMEOUT: Duration = Duration::from_secs(8);
const HOOK_TIMEOUT: Duration = Duration::from_secs(5);

/// The exit measured by the launch each profile is in, until it is used.
static LAUNCH_EXITS: LazyLock<Mutex<HashMap<uuid::Uuid, String>>> = LazyLock::new(Default::default);

fn launch_exits() -> std::sync::MutexGuard<'static, HashMap<uuid::Uuid, String>> {
  LAUNCH_EXITS
    .lock()
    .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The exit this launch has measured. Given once, so it never answers for a
/// later launch.
pub(crate) fn take_measured_exit(profile_id: &uuid::Uuid) -> Option<String> {
  launch_exits().remove(profile_id)
}

/// `measuring` answers `Some` when the route carried it, which proves the
/// route; `route_check` is asked only when it does not.
pub(super) async fn with_route_check<T>(
  measuring: impl Future<Output = Result<Option<T>, String>>,
  route_check: impl Future<Output = Result<(), String>>,
) -> Result<Option<T>, String> {
  with_route_check_after(MEASUREMENT_HEAD_START, measuring, route_check).await
}

async fn with_route_check_after<T>(
  head_start: Duration,
  measuring: impl Future<Output = Result<Option<T>, String>>,
  route_check: impl Future<Output = Result<(), String>>,
) -> Result<Option<T>, String> {
  tokio::pin!(measuring);
  tokio::pin!(route_check);
  let measured = tokio::select! {
    biased;
    measured = &mut measuring => measured?,
    () = tokio::time::sleep(head_start) => {
      tokio::select! {
        biased;
        measured = &mut measuring => measured?,
        checked = &mut route_check => {
          checked?;
          return measuring.await;
        }
      }
    }
  };
  if measured.is_none() {
    route_check.await?;
  }
  Ok(measured)
}

/// The address `profile`'s launch comes out at, or `None` when nothing told it
/// within `timeout`.
///
/// It is asked for through the launch's local proxy, always by name, so of the
/// profile's bypass rules only those that match a name can send the question
/// around the route.
pub(super) async fn launch_exit(
  profile: &BrowserProfile,
  local_proxy: &ProxySettings,
  timeout: Duration,
) -> Option<String> {
  let local_url = crate::proxy_manager::ProxyManager::build_probe_proxy_url(local_proxy);
  let through_local_proxy = async {
    let lookup = crate::ip_utils::fetch_public_ip(Some(&local_url));
    tokio::time::timeout(timeout, lookup).await.ok()?.ok()
  };
  let through_own_worker = crate::proxy_reconnect::exit_of_session(profile.id.to_string(), timeout);
  exit_past_bypass_rules(profile, through_local_proxy, through_own_worker).await
}

/// Only one of the two is ever started. Where a bypass rule covers the lookup,
/// the local proxy would answer with this computer's own address, which is
/// worse than no answer: the browser would show this computer's place.
async fn exit_past_bypass_rules(
  profile: &BrowserProfile,
  through_local_proxy: impl Future<Output = Option<String>>,
  through_own_worker: impl Future<Output = Option<String>>,
) -> Option<String> {
  let routed = profile.proxy_id.is_some() || profile.vpn_id.is_some();
  if routed && crate::ip_utils::lookup_is_bypassed(&profile.proxy_bypass_rules) {
    through_own_worker.await
  } else {
    through_local_proxy.await
  }
}

/// Prove the route of a launch whose place follows its exit, by measuring the
/// exit (`launch_exit`). The address is kept for the engine, which places the
/// profile by it.
pub(super) async fn prove_by_exit(
  profile: &BrowserProfile,
  local_proxy: &ProxySettings,
) -> Result<(), String> {
  launch_exits().remove(&profile.id);
  if profile.proxy_id.is_none() && profile.vpn_id.is_none() {
    return Ok(());
  }
  let started = std::time::Instant::now();
  let measuring = async { Ok(launch_exit(profile, local_proxy, EXIT_TIMEOUT).await) };
  let route_check = crate::launch_gate::enforce_route_reachable(profile);
  let exit = with_route_check(measuring, route_check).await?;
  log::info!(
    "Launch route checked profile={} exit_measured={} elapsed_ms={}",
    profile.id,
    exit.is_some(),
    started.elapsed().as_millis()
  );
  if let Some(exit) = exit {
    crate::proxy_manager::note_route_answered(
      profile.proxy_id.as_deref(),
      profile.vpn_id.as_deref(),
    );
    launch_exits().insert(profile.id, exit);
  }
  Ok(())
}

/// The client a profile's launch hook is called with. The hook belongs to the
/// profile, so its server sees the profile's address and never this
/// computer's. Only a hook on this computer is called directly: nothing leaves
/// it, as long as no redirect is followed.
pub(super) fn hook_client(
  hook: &url::Url,
  local_proxy: &ProxySettings,
) -> reqwest::Result<reqwest::Client> {
  let client = reqwest::Client::builder().timeout(HOOK_TIMEOUT).no_proxy();
  let on_this_computer = hook
    .host_str()
    .is_some_and(crate::local_destinations::names_own_computer);
  if on_this_computer {
    return client.redirect(reqwest::redirect::Policy::none()).build();
  }
  // The name is looked up at the proxy's end too.
  let scheme = match local_proxy.proxy_type.as_str() {
    "socks5" => "socks5h",
    other => other,
  };
  let url = format!("{scheme}://{}:{}", local_proxy.host, local_proxy.port);
  client.proxy(reqwest::Proxy::all(url)?).build()
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::sync::atomic::{AtomicUsize, Ordering};
  use tokio::io::{AsyncReadExt, AsyncWriteExt};

  fn dead_route() -> String {
    crate::backend_error("PROFILE_ROUTE_UNAVAILABLE")
  }

  #[tokio::test]
  async fn a_measured_exit_is_the_only_question_put_to_the_route() {
    let checks = AtomicUsize::new(0);
    let answer = with_route_check(async { Ok(Some("203.0.113.7")) }, async {
      checks.fetch_add(1, Ordering::SeqCst);
      Ok(())
    })
    .await;
    assert_eq!(answer, Ok(Some("203.0.113.7")));
    assert_eq!(checks.load(Ordering::SeqCst), 0);
  }

  #[tokio::test]
  async fn a_route_that_gives_no_address_is_asked_itself() {
    let dead = with_route_check(async { Ok(None::<()>) }, async { Err(dead_route()) }).await;
    assert_eq!(dead, Err(dead_route()));
    let alive = with_route_check(async { Ok(None::<()>) }, async { Ok(()) }).await;
    assert_eq!(alive, Ok(None));
  }

  const HEAD_START: Duration = Duration::from_millis(20);

  #[tokio::test]
  async fn a_dead_route_is_found_out_before_the_measurement_gives_up() {
    let measuring = std::future::pending::<Result<Option<()>, String>>();
    let route_check = async { Err(dead_route()) };
    let answer = with_route_check_after(HEAD_START, measuring, route_check).await;
    assert_eq!(answer, Err(dead_route()));
  }

  #[tokio::test]
  async fn a_slow_address_still_counts_when_the_route_answers() {
    let measuring = async {
      tokio::time::sleep(HEAD_START * 5).await;
      Ok(Some("203.0.113.7"))
    };
    let route_check = async { Ok(()) };
    let answer = with_route_check_after(HEAD_START, measuring, route_check).await;
    assert_eq!(answer, Ok(Some("203.0.113.7")));
  }

  const PROXY_EXIT: &str = "203.0.113.7";
  const THIS_COMPUTER: &str = "198.51.100.4";

  fn routed_profile(bypass_rules: &[&str]) -> BrowserProfile {
    BrowserProfile {
      id: uuid::Uuid::new_v4(),
      proxy_id: Some("p1".to_string()),
      proxy_bypass_rules: bypass_rules.iter().map(|rule| rule.to_string()).collect(),
      ..BrowserProfile::default()
    }
  }

  /// What a launch takes for its exit, and which of the two ways it started.
  async fn exit_of(
    profile: &BrowserProfile,
    own_worker_says: Option<&str>,
  ) -> (Option<String>, [usize; 2]) {
    let (local_proxy, own_worker) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let exit = exit_past_bypass_rules(
      profile,
      async {
        local_proxy.fetch_add(1, Ordering::SeqCst);
        Some(THIS_COMPUTER.to_string())
      },
      async {
        own_worker.fetch_add(1, Ordering::SeqCst);
        own_worker_says.map(str::to_string)
      },
    )
    .await;
    (exit, [local_proxy.into_inner(), own_worker.into_inner()])
  }

  #[tokio::test]
  async fn a_rule_that_covers_a_lookup_host_is_answered_through_a_worker_of_its_own() {
    for rule in [
      "api.ipify.org",
      "amazonaws.com",
      "*.icanhazip.com",
      r".*ip.*\.(org|io|net)",
    ] {
      let profile = routed_profile(&["intranet.example", rule]);
      let answer = exit_of(&profile, Some(PROXY_EXIT)).await;
      assert_eq!(answer, (Some(PROXY_EXIT.to_string()), [0, 1]), "{rule}");
      // No answer stays none: the local proxy's would be this computer's.
      assert_eq!(exit_of(&profile, None).await, (None, [0, 1]), "{rule}");
    }
  }

  #[tokio::test]
  async fn without_such_a_rule_the_local_proxy_answers_and_no_worker_is_started() {
    let through_local_proxy = (Some(THIS_COMPUTER.to_string()), [1, 0]);
    // A range covers hosts given as addresses, and the lookup goes by name.
    let harmless: [&[&str]; 3] = [
      &[],
      &["intranet.example", "*.api.ipify.org", r".*\.local"],
      &["10.0.0.0/8", "0.0.0.0/0", "::/0"],
    ];
    for rules in harmless {
      let answer = exit_of(&routed_profile(rules), Some(PROXY_EXIT)).await;
      assert_eq!(answer, through_local_proxy, "{rules:?}");
    }
    // A direct connection has no other way out.
    let mut direct = routed_profile(&["api.ipify.org"]);
    direct.proxy_id = None;
    assert_eq!(exit_of(&direct, None).await, through_local_proxy);
  }

  #[tokio::test]
  async fn a_socks_proxy_is_asked_for_the_lookup_host_by_name() {
    const BY_NAME: u8 = 3;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked_by = tokio::spawn(async move {
      let (mut stream, _) = listener.accept().await.unwrap();
      let mut greeting = [0; 2];
      stream.read_exact(&mut greeting).await.unwrap();
      let mut methods = vec![0; usize::from(greeting[1])];
      stream.read_exact(&mut methods).await.unwrap();
      stream.write_all(&[5, 0]).await.unwrap();
      let mut request = [0; 4];
      stream.read_exact(&mut request).await.unwrap();
      request[3]
    });
    let local_proxy = ProxySettings {
      proxy_type: "socks5".to_string(),
      ..local_proxy(port)
    };
    let profile = routed_profile(&["0.0.0.0/0"]);
    let lookup = launch_exit(&profile, &local_proxy, Duration::from_secs(5));
    let (exit, asked_by) = tokio::join!(lookup, asked_by);
    assert_eq!((exit, asked_by.unwrap()), (None, BY_NAME));
  }

  #[test]
  fn a_measured_exit_serves_one_launch() {
    let profile = uuid::Uuid::new_v4();
    launch_exits().insert(profile, "203.0.113.7".to_string());
    assert_eq!(take_measured_exit(&profile).as_deref(), Some("203.0.113.7"));
    assert_eq!(take_measured_exit(&profile), None);
  }

  /// A server that answers one request and gives back its first line.
  async fn one_request() -> (u16, tokio::task::JoinHandle<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let request = tokio::spawn(async move {
      let (mut stream, _) = listener.accept().await.unwrap();
      let mut buffer = vec![0; 2048];
      let read = stream.read(&mut buffer).await.unwrap();
      stream
        .write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n")
        .await
        .unwrap();
      let head = String::from_utf8_lossy(&buffer[..read]).into_owned();
      head.lines().next().unwrap_or_default().to_string()
    });
    (port, request)
  }

  fn local_proxy(port: u16) -> ProxySettings {
    ProxySettings {
      proxy_type: "http".to_string(),
      host: "127.0.0.1".to_string(),
      port,
      username: None,
      password: None,
      vless_uri: None,
    }
  }

  #[tokio::test]
  async fn a_launch_hook_is_called_through_the_profiles_proxy() {
    let (proxy_port, seen_by_proxy) = one_request().await;
    let hook = url::Url::parse("http://hook.example/started").unwrap();
    let client = hook_client(&hook, &local_proxy(proxy_port)).unwrap();
    client.get(hook).send().await.unwrap();
    assert_eq!(
      seen_by_proxy.await.unwrap(),
      "GET http://hook.example/started HTTP/1.1"
    );
  }

  #[tokio::test]
  async fn a_launch_hook_on_this_computer_is_called_directly() {
    let (hook_port, seen_by_hook) = one_request().await;
    let hook = url::Url::parse(&format!("http://127.0.0.1:{hook_port}/started")).unwrap();
    // Nothing listens on the proxy's port: a request through it would fail.
    let client = hook_client(&hook, &local_proxy(1)).unwrap();
    client.get(hook).send().await.unwrap();
    assert_eq!(seen_by_hook.await.unwrap(), "GET /started HTTP/1.1");
  }
}
