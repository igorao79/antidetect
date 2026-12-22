//! Sessions an earlier run of the app left running (fork).
//!
//! A browser and its worker outlive the app, but what the app knew of them
//! was in memory only: after a restart the kill switch did not watch their
//! route, and a session it had cut waited for a reconnect that never came.
//! Every cleanup pass looks for such sessions, so they are taken over within
//! seconds of a start.

use super::*;
use crate::local_ports::PortClaim;
use crate::proxy_reconnect::{CutSession, WorkerStart};
use crate::proxy_storage::ProxyConfig;

/// The proxy settings a worker was started with, from its upstream address.
/// `None` for an address that is not one.
fn settings_of_upstream(upstream_url: &str) -> Option<ProxySettings> {
  let url = url::Url::parse(upstream_url).ok()?;
  let (username, password) = crate::proxy_server::upstream_userpass(&url);
  Some(ProxySettings {
    proxy_type: url.scheme().to_string(),
    host: crate::proxy_storage::bare_host(url.host_str()?).to_string(),
    port: url.port_or_known_default()?,
    username: (!username.is_empty()).then_some(username),
    password: url.password().map(|_| password),
    vless_uri: None,
  })
}

fn start_of_worker(worker: &ProxyConfig, settings: ProxySettings) -> WorkerStart {
  WorkerStart {
    settings,
    bypass_rules: worker.bypass_rules.clone(),
    blocklist_file: worker.blocklist_file.clone(),
    dns_allowlist_mode: worker.dns_allowlist_mode,
    dns_server: worker.dns_server.clone(),
    record_domains: worker.record_domains,
    local_protocol: worker.local_protocol_or_default(),
  }
}

/// A cut session of an earlier run, with what it takes to bring it back.
#[derive(Debug)]
struct ResumableSession {
  profile_id: String,
  session: CutSession,
  start: WorkerStart,
  launch_exit: Option<crate::proxy_reconnect::LaunchExit>,
}

impl ResumableSession {
  fn of_claim(claim: PortClaim) -> Option<Self> {
    if !claim.browser_is_alive() {
      return None;
    }
    let worker = claim.cut?;
    let settings = settings_of_upstream(&worker.upstream_url)?;
    Some(Self {
      profile_id: worker.profile_id.clone()?,
      session: CutSession {
        browser_pid: claim.browser_pid,
        local_port: claim.port,
        upstream: (
          settings.proxy_type.clone(),
          settings.host.clone(),
          settings.port,
        ),
      },
      launch_exit: worker.launch_exit.clone(),
      start: start_of_worker(&worker, settings),
    })
  }
}

impl ProxyManager {
  /// Take over the sessions of an earlier run. The caller holds the worker
  /// lifecycle lock. Whether a running one was taken over.
  pub(super) async fn adopt_running_sessions(
    &self,
    app_handle: &tauri::AppHandle,
    workers: &[ProxyConfig],
  ) -> bool {
    let adopted = self.adopt_workers(workers);
    if adopted {
      ensure_route_health_monitor(app_handle);
    }
    for claim in crate::local_ports::claims() {
      let Some(cut) = ResumableSession::of_claim(claim) else {
        continue;
      };
      if crate::proxy_reconnect::has_start(&cut.profile_id)
        || self.resolve_proxy_id_for_profile(&cut.profile_id).is_some()
      {
        continue;
      }
      ensure_route_health_monitor(app_handle);
      crate::local_ports::hold(cut.session.local_port).await;
      crate::proxy_reconnect::resume(
        app_handle.clone(),
        &cut.profile_id,
        cut.session,
        cut.start,
        cut.launch_exit,
      );
    }
    adopted
  }

  fn adopt_workers(&self, workers: &[ProxyConfig]) -> bool {
    // A profile whose proxy was changed while it ran may have two records; its
    // browser uses the newer worker.
    let mut newest_first: Vec<&ProxyConfig> = workers.iter().collect();
    newest_first
      .sort_by_cached_key(|worker| crate::proxy_storage::proxy_config_age_secs(&worker.id));
    let mut adopted = false;
    for worker in newest_first {
      adopted |= self.adopt_worker(worker);
    }
    adopted
  }

  /// Track one worker of a running browser as if this run had started it.
  fn adopt_worker(&self, worker: &ProxyConfig) -> bool {
    let (Some(profile_id), Some(browser_pid), Some(local_port)) = (
      worker.profile_id.as_deref(),
      worker.browser_pid,
      worker.local_port,
    ) else {
      return false;
    };
    let serves_a_browser = worker
      .pid
      .is_some_and(crate::proxy_storage::is_process_running)
      && crate::proxy_storage::browser_owner_is_alive(worker);
    if !serves_a_browser {
      return false;
    }
    let settings = match worker.upstream_url.as_str() {
      "DIRECT" => None,
      upstream_url => match settings_of_upstream(upstream_url) {
        Some(settings) => Some(settings),
        None => return false,
      },
    };

    {
      let mut proxies = self.active_proxies.lock().unwrap();
      let known = proxies.contains_key(&browser_pid)
        || proxies
          .values()
          .any(|info| info.id == worker.id || info.profile_id.as_deref() == Some(profile_id));
      if known {
        return false;
      }
      let direct = || "DIRECT".to_string();
      proxies.insert(
        browser_pid,
        ProxyInfo {
          id: worker.id.clone(),
          local_url: worker.local_url.clone().unwrap_or_default(),
          upstream_host: settings.as_ref().map_or_else(direct, |s| s.host.clone()),
          upstream_port: settings.as_ref().map_or(0, |s| s.port),
          upstream_type: settings
            .as_ref()
            .map_or_else(direct, |s| s.proxy_type.clone()),
          local_port,
          profile_id: Some(profile_id.to_string()),
          blocklist_file: worker.blocklist_file.clone(),
          dns_server: worker.dns_server.clone(),
        },
      );
    }
    self
      .profile_active_proxy_ids
      .lock()
      .unwrap()
      .insert(profile_id.to_string(), worker.id.clone());
    if let Some(settings) = settings {
      self
        .profile_proxies
        .lock()
        .unwrap()
        .insert(profile_id.to_string(), settings.clone());
      let start = start_of_worker(worker, settings);
      crate::proxy_reconnect::remember_start(profile_id, local_port, true, start);
      if let Some(exit) = worker.launch_exit.clone() {
        crate::proxy_reconnect::restore_launch_exit(local_port, exit);
      }
    }
    log::info!(
      "Session of an earlier run taken over profile={profile_id} proxy_worker={} browser_pid={browser_pid} port={local_port}",
      worker.id
    );
    true
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::proxy_reconnect::{ExitPlace, LaunchExit};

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

  /// A worker record as an earlier run leaves it. This test process stands in
  /// for the worker and for the browser.
  fn running_worker(profile_id: &str, port: u16) -> ProxyConfig {
    let me = std::process::id();
    let mut worker = ProxyConfig::new(
      crate::proxy_storage::generate_proxy_id(),
      "socks5://us%40er:p%3Ass@198.51.100.7:1080".to_string(),
      Some(port),
    )
    .with_profile_id(Some(profile_id.to_string()))
    .with_bypass_rules(vec!["intranet.example".to_string()])
    .with_local_protocol(Some("http".to_string()));
    worker.pid = Some(me);
    worker.browser_pid = Some(me);
    worker.browser_pid_start_time = crate::proxy_storage::process_start_time(me);
    worker.launch_exit = Some(launch_exit());
    worker
  }

  fn launch_exit() -> LaunchExit {
    LaunchExit::Follows(ExitPlace {
      timezone: "Europe/Berlin".to_string(),
      country: Some("DE".to_string()),
    })
  }

  #[test]
  fn a_running_session_is_watched_again_after_a_restart() {
    let _folder = worker_folder();
    let profile = "adopted-profile";
    let manager = ProxyManager::new();
    let worker = running_worker(profile, 42001);

    assert!(manager.adopt_workers(std::slice::from_ref(&worker)));

    assert_eq!(manager.routed_profiles(), [profile]);
    let session = manager.session_of_worker(&worker.id).expect("a session");
    assert_eq!(session.browser_pid, std::process::id());
    assert_eq!(session.local_port, 42001);
    assert_eq!(
      session.upstream,
      ("socks5".to_string(), "198.51.100.7".to_string(), 1080)
    );
    assert!(crate::proxy_reconnect::has_start(profile));
    assert_eq!(
      crate::proxy_reconnect::launch_exit_of_port(42001),
      Some(launch_exit())
    );
    assert!(
      !manager.adopt_workers(std::slice::from_ref(&worker)),
      "one session is taken over once"
    );
    crate::proxy_reconnect::forget(profile, Some(42001));
  }

  #[test]
  fn a_worker_whose_browser_or_process_is_gone_is_left_alone() {
    let _folder = worker_folder();
    let manager = ProxyManager::new();
    let mut without_browser = running_worker("gone-browser", 42011);
    without_browser.browser_pid_start_time = Some(1);
    let mut without_worker = running_worker("gone-worker", 42012);
    without_worker.pid = None;

    assert!(!manager.adopt_workers(&[without_browser, without_worker]));
    assert!(manager.routed_profiles().is_empty());
  }

  #[test]
  fn the_login_of_an_upstream_is_read_back_as_it_was_written() {
    let settings = settings_of_upstream("socks5://us%40er:p%3Ass@198.51.100.7:1080").unwrap();
    assert_eq!(settings.username.as_deref(), Some("us@er"));
    assert_eq!(settings.password.as_deref(), Some("p:ss"));
    let v6 = settings_of_upstream("http://[2001:db8::7]:80").unwrap();
    assert_eq!((v6.host.as_str(), v6.port), ("2001:db8::7", 80));
    assert_eq!((v6.username, v6.password), (None, None));
    assert!(settings_of_upstream("not an address").is_none());
  }

  #[test]
  fn a_cut_session_can_be_brought_back_after_a_restart() {
    let _folder = worker_folder();
    let worker = running_worker("cut-profile", 42021);
    crate::proxy_storage::save_proxy_config(&worker).unwrap();
    crate::local_ports::claim_cut_session(&worker.id).unwrap();
    crate::proxy_storage::delete_proxy_config(&worker.id);

    let claim = crate::local_ports::claims().remove(0);
    let cut = ResumableSession::of_claim(claim).expect("a session to bring back");

    assert_eq!(cut.profile_id, "cut-profile");
    assert_eq!(cut.session.local_port, 42021);
    assert_eq!(cut.launch_exit, Some(launch_exit()));
    assert_eq!(cut.start.settings.password.as_deref(), Some("p:ss"));
    assert_eq!(cut.start.bypass_rules, ["intranet.example"]);
  }

  #[test]
  fn a_stopped_profile_is_not_brought_back() {
    let _folder = worker_folder();
    crate::local_ports::claim_for_running_browser(&running_worker("stopped", 42031));
    let claim = crate::local_ports::claims().remove(0);
    assert!(ResumableSession::of_claim(claim).is_none());
  }
}
