//! Local ports of running browsers (fork).
//!
//! A browser keeps the port of its local worker for as long as it runs, also
//! while nothing answers there: after the kill switch cut the session, and in
//! the seconds between a profile's stop and the end of its browser. A port the
//! system hands out again in that time would connect the browser to another
//! profile's worker, and so to another profile's proxy.
//!
//! So a worker that goes before its browser leaves a claim on the port, a file
//! beside the worker records, and no worker is given a claimed port. Files,
//! because the port is picked in the short-lived `donut-proxy proxy start`, not
//! in the app, and because a claim must outlive a restart of the app. The app
//! also listens on the port of a cut session and closes every connection, so
//! no other program can take it either.

use std::collections::{HashMap, HashSet};
use std::io;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::proxy_storage::ProxyConfig;

const CLAIM_EXTENSION: &str = "claim";
/// Free ports looked at before giving up. The system rarely offers a reserved
/// one, and never the same one twice while the earlier offers are held.
const MAX_PORT_OFFERS: usize = 64;
/// A worker that was just stopped may need a moment to let its port go.
const HOLD_ATTEMPTS: u32 = 40;
const HOLD_RETRY_PAUSE: Duration = Duration::from_millis(50);
/// How often a start looks whether the worker it spawned has come up.
pub(crate) const READY_POLL_INTERVAL: Duration = Duration::from_millis(10);
const ACCEPT_ERROR_PAUSE: Duration = Duration::from_millis(200);

/// A local port that belongs to a running browser and has no worker.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PortClaim {
  pub port: u16,
  pub browser_pid: u32,
  #[serde(default)]
  pub browser_pid_start_time: Option<u64>,
  /// The worker of a session the kill switch cut, so the session can come back
  /// after a restart of the app too. `None` when the profile was stopped.
  #[serde(default)]
  pub cut: Option<ProxyConfig>,
}

impl PortClaim {
  /// The claim a worker leaves behind: `None` when its browser is gone.
  fn of_worker(worker: &ProxyConfig, cut: bool) -> Option<Self> {
    let port = worker.local_port.filter(|port| *port != 0)?;
    if !crate::proxy_storage::browser_owner_is_alive(worker) {
      return None;
    }
    Some(Self {
      port,
      browser_pid: worker.browser_pid?,
      browser_pid_start_time: worker.browser_pid_start_time,
      cut: cut.then(|| worker.clone()),
    })
  }

  pub fn browser_is_alive(&self) -> bool {
    match self.browser_pid_start_time {
      Some(start) => crate::proxy_storage::process_identity_matches(self.browser_pid, Some(start)),
      None => crate::proxy_storage::is_process_running(self.browser_pid),
    }
  }

  fn is_of_the_same_browser(&self, other: &Self) -> bool {
    self.browser_pid == other.browser_pid
      && self.browser_pid_start_time == other.browser_pid_start_time
  }
}

fn claim_path(port: u16) -> PathBuf {
  crate::proxy_storage::get_storage_dir().join(format!("port-{port}.{CLAIM_EXTENSION}"))
}

fn save_claim(claim: &PortClaim) -> io::Result<()> {
  std::fs::create_dir_all(crate::proxy_storage::get_storage_dir())?;
  // Holds the proxy's credentials, as the worker record it is made from does.
  crate::app_dirs::write_owner_only(&claim_path(claim.port), &serde_json::to_vec(claim)?)
}

fn read_claim(path: &std::path::Path) -> Option<PortClaim> {
  serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Every claim on disk, those of browsers that are gone included.
pub fn claims() -> Vec<PortClaim> {
  let Ok(entries) = std::fs::read_dir(crate::proxy_storage::get_storage_dir()) else {
    return Vec::new();
  };
  entries
    .flatten()
    .map(|entry| entry.path())
    .filter(|path| path.extension().is_some_and(|ext| ext == CLAIM_EXTENSION))
    .filter_map(|path| read_claim(&path))
    .collect()
}

/// Claim the port of a worker about to be stopped while its browser runs. A
/// claim the kill switch already left for that browser stays as it is.
pub fn claim_for_running_browser(worker: &ProxyConfig) {
  let Some(claim) = PortClaim::of_worker(worker, false) else {
    return;
  };
  let already_claimed =
    read_claim(&claim_path(claim.port)).is_some_and(|old| old.is_of_the_same_browser(&claim));
  if already_claimed {
    return;
  }
  if let Err(e) = save_claim(&claim) {
    log::warn!("Port claim write failed port={} err=\"{e}\"", claim.port);
  }
}

/// Claim the port of a session the kill switch is about to cut. The port, when
/// a browser still runs behind it.
pub fn claim_cut_session(proxy_id: &str) -> Option<u16> {
  let worker = crate::proxy_storage::get_proxy_config(proxy_id)?;
  let claim = PortClaim::of_worker(&worker, true)?;
  if let Err(e) = save_claim(&claim) {
    log::warn!("Port claim write failed port={} err=\"{e}\"", claim.port);
  }
  Some(claim.port)
}

/// The port has a worker again, or no browser any more.
pub fn release_claim(port: u16) {
  let path = claim_path(port);
  if let Err(e) = std::fs::remove_file(path) {
    if e.kind() != io::ErrorKind::NotFound {
      log::warn!("Port claim removal failed port={port} err=\"{e}\"");
    }
  }
}

/// The local port behind a worker's upstream, when that is a tunnel on this
/// computer (a VPN or Xray worker).
fn local_tunnel_port(upstream_url: &str) -> Option<u16> {
  let url = url::Url::parse(upstream_url).ok()?;
  let host = crate::proxy_storage::bare_host(url.host_str()?);
  let is_local = host.eq_ignore_ascii_case("localhost")
    || host
      .parse::<std::net::IpAddr>()
      .is_ok_and(|ip| ip.is_loopback());
  url.port().filter(|_| is_local)
}

/// Ports no new worker may listen on: those of every worker on record, of the
/// tunnels they dial, and of browsers that still point at a port without one.
fn reserved_ports() -> HashSet<u16> {
  let workers = crate::proxy_storage::list_proxy_configs();
  let tunnels = workers
    .iter()
    .filter_map(|worker| local_tunnel_port(&worker.upstream_url))
    .collect::<Vec<_>>();
  let vpns = crate::vpn_worker_storage::list_vpn_worker_configs();
  let xrays = crate::xray_worker_storage::list_xray_worker_configs();
  workers
    .iter()
    .filter_map(|worker| worker.local_port)
    .chain(tunnels)
    .chain(vpns.iter().filter_map(|worker| worker.local_port))
    .chain(xrays.iter().map(|worker| worker.local_port))
    .chain(claims().iter().map(|claim| claim.port))
    .collect()
}

/// A free local port for a new worker, never one a running browser still uses.
pub fn pick_free_port() -> io::Result<u16> {
  pick_port_outside(&reserved_ports(), || {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    Ok((port, listener))
  })
}

fn pick_port_outside<L>(
  reserved: &HashSet<u16>,
  mut offer: impl FnMut() -> io::Result<(u16, L)>,
) -> io::Result<u16> {
  // Refused offers stay open until a port is found, so the system cannot
  // offer the same one again.
  let mut refused = Vec::new();
  for _ in 0..MAX_PORT_OFFERS {
    let (port, listener) = offer()?;
    if !reserved.contains(&port) {
      return Ok(port);
    }
    refused.push(listener);
  }
  Err(io::Error::new(
    io::ErrorKind::AddrInUse,
    "every free local port offered belongs to a running browser",
  ))
}

static HELD: LazyLock<Mutex<HashMap<u16, tokio::task::JoinHandle<()>>>> =
  LazyLock::new(Default::default);

fn held() -> MutexGuard<'static, HashMap<u16, tokio::task::JoinHandle<()>>> {
  HELD.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Listen on the port of a cut session and close every connection, so the
/// browser is refused at once and no other program can answer it.
pub async fn hold(port: u16) -> bool {
  if held().contains_key(&port) {
    return true;
  }
  let mut last_error = None;
  for _ in 0..HOLD_ATTEMPTS {
    match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
      Ok(listener) => {
        held().insert(port, tokio::spawn(refuse_every_connection(listener)));
        return true;
      }
      Err(e) => last_error = Some(e),
    }
    tokio::time::sleep(HOLD_RETRY_PAUSE).await;
  }
  if let Some(e) = last_error {
    log::warn!("Cut session's port not held port={port} err=\"{e}\"");
  }
  false
}

async fn refuse_every_connection(listener: tokio::net::TcpListener) {
  loop {
    match listener.accept().await {
      // Reset rather than closed: a closed connection would keep the port
      // busy for a while after the listener has gone.
      Ok((stream, _)) => drop(stream.set_zero_linger()),
      Err(_) => tokio::time::sleep(ACCEPT_ERROR_PAUSE).await,
    }
  }
}

/// Stop listening on a held port. It is free again when this returns.
pub async fn let_go(port: u16) {
  let task = held().remove(&port);
  if let Some(task) = task {
    task.abort();
    let _ = task.await;
  }
}

/// Drop the claims of browsers that are gone, and stop holding their ports.
pub async fn release_ports_of_gone_browsers() {
  let (alive, gone): (Vec<_>, Vec<_>) = claims().into_iter().partition(PortClaim::browser_is_alive);
  for claim in gone {
    release_claim(claim.port);
  }
  let claimed: HashSet<u16> = alive.iter().map(|claim| claim.port).collect();
  let unclaimed: Vec<u16> = held()
    .keys()
    .filter(|port| !claimed.contains(port))
    .copied()
    .collect();
  for port in unclaimed {
    let_go(port).await;
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use tokio::io::AsyncReadExt;

  struct Folder {
    _dir: tempfile::TempDir,
    _guard: crate::app_dirs::TestDirGuard,
  }

  fn worker_folder() -> Folder {
    let dir = tempfile::tempdir().unwrap();
    let guard = crate::app_dirs::set_test_cache_dir(dir.path().to_path_buf());
    Folder {
      _dir: dir,
      _guard: guard,
    }
  }

  /// A worker whose browser is this very test process.
  fn worker_of_a_running_browser(port: u16) -> ProxyConfig {
    let mut worker = ProxyConfig::new(
      crate::proxy_storage::generate_proxy_id(),
      "socks5://user:secret@198.51.100.7:1080".to_string(),
      Some(port),
    )
    .with_profile_id(Some("profile-1".to_string()));
    worker.browser_pid = Some(std::process::id());
    worker.browser_pid_start_time = crate::proxy_storage::process_start_time(std::process::id());
    worker
  }

  fn worker_of_a_gone_browser(port: u16) -> ProxyConfig {
    let mut worker = worker_of_a_running_browser(port);
    worker.browser_pid_start_time = Some(1);
    worker
  }

  /// Offers the given ports in order, as the system would.
  fn offers(ports: &[u16]) -> impl FnMut() -> io::Result<(u16, ())> + '_ {
    let mut next = ports.iter();
    move || {
      next
        .next()
        .map(|port| (*port, ()))
        .ok_or_else(|| io::Error::other("no more ports"))
    }
  }

  #[test]
  fn a_port_of_a_running_browser_is_never_given_to_a_new_worker() {
    let _folder = worker_folder();
    claim_for_running_browser(&worker_of_a_running_browser(41001));

    let reserved = reserved_ports();
    let picked = pick_port_outside(&reserved, offers(&[41001, 41002])).unwrap();

    assert_eq!(picked, 41002);
  }

  #[test]
  fn ports_of_workers_and_of_the_tunnels_they_dial_are_reserved() {
    let _folder = worker_folder();
    let mut worker = worker_of_a_running_browser(41011);
    worker.upstream_url = "socks5://127.0.0.1:41012".to_string();
    crate::proxy_storage::save_proxy_config(&worker).unwrap();
    let mut remote = worker_of_a_running_browser(41013);
    remote.upstream_url = "http://203.0.113.9:41014".to_string();
    crate::proxy_storage::save_proxy_config(&remote).unwrap();

    let reserved = reserved_ports();

    assert_eq!(reserved, HashSet::from([41011, 41012, 41013]));
  }

  #[test]
  fn picking_gives_up_instead_of_taking_a_reserved_port() {
    let reserved = HashSet::from([41021]);
    let picked = pick_port_outside(&reserved, || Ok((41021, ())));
    assert_eq!(picked.unwrap_err().kind(), io::ErrorKind::AddrInUse);
  }

  #[test]
  fn a_picked_port_can_be_listened_on() {
    let _folder = worker_folder();
    let port = pick_free_port().unwrap();
    assert!(TcpListener::bind(("127.0.0.1", port)).is_ok());
  }

  #[test]
  fn a_worker_of_a_gone_browser_claims_nothing() {
    let _folder = worker_folder();
    claim_for_running_browser(&worker_of_a_gone_browser(41031));
    assert!(claims().is_empty());
  }

  #[test]
  fn a_stop_keeps_what_the_kill_switch_wrote_down() {
    let _folder = worker_folder();
    let worker = worker_of_a_running_browser(41041);
    crate::proxy_storage::save_proxy_config(&worker).unwrap();

    assert_eq!(claim_cut_session(&worker.id), Some(41041));
    claim_for_running_browser(&worker);

    let claims = claims();
    assert_eq!(claims.len(), 1);
    let cut = claims[0].cut.as_ref().expect("the cut session's worker");
    assert_eq!(cut.upstream_url, worker.upstream_url);
  }

  #[cfg(unix)]
  #[test]
  fn a_claim_is_readable_by_its_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let _folder = worker_folder();
    claim_for_running_browser(&worker_of_a_running_browser(41051));
    let mode = std::fs::metadata(claim_path(41051))
      .unwrap()
      .permissions()
      .mode();
    assert_eq!(mode & 0o777, 0o600);
  }

  #[tokio::test]
  #[serial_test::serial(held_ports)]
  async fn a_held_port_answers_nobody_and_can_be_taken_back() {
    let port = TcpListener::bind(("127.0.0.1", 0))
      .unwrap()
      .local_addr()
      .unwrap()
      .port();

    assert!(hold(port).await);
    assert!(TcpListener::bind(("127.0.0.1", port)).is_err());
    for _ in 0..3 {
      if let Ok(mut stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
        let mut answer = Vec::new();
        let read = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut answer))
          .await
          .expect("closed at once");
        assert!(read.is_err() || answer.is_empty());
      }
    }

    let_go(port).await;
    assert!(TcpListener::bind(("127.0.0.1", port)).is_ok());
  }

  #[tokio::test]
  #[serial_test::serial(held_ports)]
  async fn a_port_is_let_go_when_its_browser_is_gone() {
    let _folder = worker_folder();
    let port = pick_free_port().unwrap();
    let mut claim = PortClaim::of_worker(&worker_of_a_running_browser(port), true).unwrap();
    save_claim(&claim).unwrap();
    assert!(hold(port).await);

    release_ports_of_gone_browsers().await;
    assert_eq!(claims().len(), 1, "the browser still runs");
    assert!(TcpListener::bind(("127.0.0.1", port)).is_err());

    claim.browser_pid_start_time = Some(1);
    save_claim(&claim).unwrap();
    release_ports_of_gone_browsers().await;
    assert!(claims().is_empty());
    assert!(TcpListener::bind(("127.0.0.1", port)).is_ok());
  }
}
