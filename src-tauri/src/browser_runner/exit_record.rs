//! Tells `profile::last_exit` where a browser comes out (fork), and measures
//! it when nothing on the way has: a profile with automatic location off, an
//! exit taken from an earlier check, a proxy whose provider was asked for a
//! new address. Such a measurement runs on its own, through a worker of its
//! own, so one that fails never counts against the browser's route, and
//! nothing waits for it.

use crate::profile::last_exit::{self, Learned};
use crate::profile::{BrowserProfile, ProfileManager};
use crate::proxy_manager::StoredProxy;
use crate::proxy_reconnect::{exit_of_session, EXIT_LOOKUP_TIMEOUT};
use std::future::Future;
use std::time::Duration;

/// How long a provider gets to move a proxy it was asked to.
const ROTATION_SETTLES: Duration = Duration::from_secs(20);
const SECOND_TRY_AFTER: Duration = Duration::from_secs(30);

/// A running browser, told from a later one of the same profile.
struct Session {
  profile_id: String,
  last_launch: Option<u64>,
}

impl Session {
  fn running(profile_id: String) -> Option<Self> {
    let profile = ProfileManager::instance().find_profile(&profile_id).ok()?;
    profile.process_id.map(|_| Self {
      profile_id,
      last_launch: profile.last_launch,
    })
  }

  fn still_runs(&self) -> bool {
    Self::running(self.profile_id.clone()).is_some_and(|now| now.last_launch == self.last_launch)
  }
}

/// Keep where `sessions`, which all go through one route, come out. `exit_of`
/// asks for it by one of them; it is asked once, and once more if that fails.
async fn look<F>(
  sessions: Vec<Session>,
  learned: Learned,
  waits: [Duration; 2],
  exit_of: impl Fn(String) -> F,
) where
  F: Future<Output = Option<String>>,
{
  for wait in waits {
    tokio::time::sleep(wait).await;
    let Some(first) = sessions.iter().find(|session| session.still_runs()) else {
      return;
    };
    let Some(ip) = exit_of(first.profile_id.clone()).await else {
      continue;
    };
    // An answer that outlived a browser says nothing about its next one.
    for session in sessions.iter().filter(|session| session.still_runs()) {
      last_exit::record(&session.profile_id, &ip, learned);
    }
    return;
  }
  log::info!(
    "Exit of running browsers not measured profiles={}",
    sessions.len()
  );
}

fn look_in_background(sessions: Vec<Session>, learned: Learned, first_wait: Duration) {
  if sessions.is_empty() {
    return;
  }
  tauri::async_runtime::spawn(look(
    sessions,
    learned,
    [first_wait, SECOND_TRY_AFTER],
    |profile_id| exit_of_session(profile_id, EXIT_LOOKUP_TIMEOUT),
  ));
}

/// The exit a launch gate has measured since `launch_started`.
pub(super) fn measured_by_gate(profile: &BrowserProfile, launch_started: u64) -> Option<String> {
  if !crate::fingerprint_consistency::exit_measured_since(profile, launch_started) {
    return None;
  }
  crate::fingerprint_consistency::cached_exit_ip(profile)
}

/// The browser is up. `profile` is the profile the launch started from and
/// `measured` the address the launch found for itself.
pub(super) fn after_launch(
  profile: &BrowserProfile,
  last_launch: Option<u64>,
  measured: Option<String>,
) {
  let profile_id = profile.id.to_string();
  last_exit::begin_session(profile);
  if let Some(ip) = measured {
    last_exit::record(&profile_id, &ip, Learned::AtLaunch);
    return;
  }
  if profile.proxy_id.is_none() && profile.vpn_id.is_none() {
    return;
  }
  let session = Session {
    profile_id,
    last_launch,
  };
  look_in_background(vec![session], Learned::AtLaunch, Duration::ZERO);
}

/// The provider of `proxy` took a request for a new address: look where the
/// browsers launched through it come out now.
pub(crate) fn after_rotation(proxy: &StoredProxy) {
  let behind = last_exit::sessions_through(proxy)
    .into_iter()
    .filter_map(Session::running)
    .collect();
  look_in_background(behind, Learned::AfterIpChange, ROTATION_SETTLES);
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::cell::RefCell;

  const NO_WAIT: [Duration; 2] = [Duration::ZERO; 2];
  const EXIT: &str = "203.0.113.7";

  struct Data {
    _dir: tempfile::TempDir,
    _guard: crate::app_dirs::TestDirGuard,
  }

  fn data_dir() -> Data {
    let dir = tempfile::tempdir().unwrap();
    let guard = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    Data {
      _dir: dir,
      _guard: guard,
    }
  }

  fn save(id: uuid::Uuid, process_id: Option<u32>, last_launch: u64) {
    let profile = BrowserProfile {
      id,
      proxy_id: Some("proxy".to_string()),
      process_id,
      last_launch: Some(last_launch),
      ..BrowserProfile::default()
    };
    last_exit::begin_session(&profile);
    ProfileManager::instance().save_profile(&profile).unwrap();
  }

  fn launched(last_launch: u64) -> (uuid::Uuid, Session) {
    let id = uuid::Uuid::new_v4();
    save(id, Some(7), last_launch);
    let session = Session::running(id.to_string()).expect("a running session");
    (id, session)
  }

  /// Runs `look` with `answers` in turn, and gives the profiles it asked by.
  async fn look_with(sessions: Vec<Session>, answers: &[Option<&str>]) -> Vec<String> {
    let asked = RefCell::new(Vec::new());
    look(sessions, Learned::AfterIpChange, NO_WAIT, |profile_id| {
      let answer = answers[asked.borrow().len()].map(str::to_string);
      asked.borrow_mut().push(profile_id);
      async move { answer }
    })
    .await;
    asked.into_inner()
  }

  fn kept() -> Vec<(String, String)> {
    last_exit::get_profile_last_exits()
      .into_iter()
      .map(|(profile_id, exits)| (profile_id, exits.last.ip))
      .collect()
  }

  #[tokio::test]
  async fn one_measurement_serves_every_browser_behind_the_proxy() {
    let _data = data_dir();
    let (first, second) = (launched(10), launched(20));
    let mut expected = vec![
      (first.0.to_string(), EXIT.to_string()),
      (second.0.to_string(), EXIT.to_string()),
    ];
    expected.sort();
    let asked = look_with(vec![first.1, second.1], &[Some(EXIT)]).await;
    assert_eq!(asked, [first.0.to_string()]);
    assert_eq!(kept(), expected);
  }

  #[tokio::test]
  async fn a_failed_measurement_is_tried_once_more_and_then_given_up() {
    let _data = data_dir();
    let (id, session) = launched(10);
    let asked = look_with(vec![session], &[None, Some(EXIT)]).await;
    assert_eq!(asked.len(), 2);
    assert_eq!(kept(), [(id.to_string(), EXIT.to_string())]);

    let (_, silent) = launched(10);
    assert_eq!(look_with(vec![silent], &[None, None]).await.len(), 2);
    assert_eq!(kept().len(), 1);
  }

  #[tokio::test]
  async fn a_browser_stopped_or_started_again_meanwhile_is_left_out() {
    let _data = data_dir();
    let ((stopped, first), (relaunched, second)) = (launched(10), launched(20));
    save(stopped, None, 10);
    save(relaunched, Some(8), 21);
    assert!(look_with(vec![first, second], &[]).await.is_empty());
    assert!(kept().is_empty());
  }
}
