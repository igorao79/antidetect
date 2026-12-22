//! The one live question a launch puts to its route (fork).
//!
//! A launch used to ask the same proxy up to three times before a window
//! appeared: a check before the launch, the refusal of a dead route, and the
//! lookup of the exit's address. The address, measured through the launch's
//! own local proxy, answers all of it: a route that gives one is alive. The
//! route itself is asked only when the address is slow to come or does not
//! come at all.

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

/// Prove the route of a launch whose place follows its exit, by measuring the
/// exit through the launch's own local proxy. The address is kept for the
/// engine, which places the profile by it.
pub(super) async fn prove_by_exit(
  profile: &BrowserProfile,
  local_proxy: &ProxySettings,
) -> Result<(), String> {
  launch_exits().remove(&profile.id);
  if profile.proxy_id.is_none() && profile.vpn_id.is_none() {
    return Ok(());
  }
  let started = std::time::Instant::now();
  let local_url = crate::proxy_manager::ProxyManager::build_probe_proxy_url(local_proxy);
  let measuring = async {
    let lookup = crate::ip_utils::fetch_public_ip(Some(&local_url));
    let measured = tokio::time::timeout(EXIT_TIMEOUT, lookup).await;
    Ok(measured.ok().and_then(Result::ok))
  };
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
