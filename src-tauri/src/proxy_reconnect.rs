//! Brings a session back after the kill switch cut its worker (fork).
//!
//! The kill switch is always on in the fork, so a route that goes Down
//! has its local worker stopped (`proxy_manager::stop_worker_for_down_route`):
//! the browser runs on, but its proxy port answers nothing, so no request
//! leaves the machine. Upstream left it there until a restart. Here the cut
//! session waits for its proxy: every attempt starts a throwaway worker on
//! another port and measures the exit through it. Once the proxy answers, the
//! session's worker is started again, on the port the browser points at,
//! through the same upstream (`ProxyManager::reconnect_session`, which
//! re-checks the session under the worker lifecycle lock). Until then the app
//! itself holds that port and closes every connection (`local_ports.rs`), so
//! the browser has no way out in between and no other program can take the
//! port. A session cut before a restart of the app is brought back the same
//! way (`proxy_manager/adoption.rs`).
//!
//! The exit is compared with the place the browser was launched for (the
//! country and time zone its fingerprint carries). A proxy without a fixed
//! country (a generator proxy of "any country") comes back from anywhere, and
//! leaving such a session without a network every time was worse than the
//! mismatch, so it reconnects all the same and the banner names both places
//! and offers a restart, which makes the fingerprint follow the new exit.
//! A rotating upstream can still hand the restarted worker another exit than
//! the probe saw; the route health check watches it from there as it watches
//! any session.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::browser::ProxySettings;
use crate::events;
use crate::proxy_manager::PROXY_MANAGER;

/// Pauses between attempts: soon after the cut, then once a minute.
const RETRY_DELAYS_SECS: [u64; 3] = [15, 30, 60];
/// How long one exit lookup through the probe worker may take while nobody
/// waits in front of it.
pub const EXIT_LOOKUP_TIMEOUT: Duration = Duration::from_secs(20);
/// A session cut by an earlier run of the app is announced once the window
/// has had time to load.
const RESUME_DELAY: Duration = Duration::from_secs(5);

/// What a worker start of a profile was given, so the same worker can be
/// started again. Holds the proxy's credentials.
#[derive(Clone, Debug)]
pub struct WorkerStart {
  pub settings: ProxySettings,
  pub bypass_rules: Vec<String>,
  pub blocklist_file: Option<String>,
  pub dns_allowlist_mode: bool,
  pub dns_server: Option<String>,
  pub record_domains: bool,
  pub local_protocol: String,
}

/// A session the kill switch cut, as its worker had it.
#[derive(Clone, Debug)]
pub struct CutSession {
  pub browser_pid: u32,
  pub local_port: u16,
  /// Type, host and port of the upstream the worker dialed.
  pub upstream: (String, String, u16),
}

/// What `ProxyManager::reconnect_session` did.
pub enum Restart {
  Started,
  /// Try again later.
  Retry(String),
  /// The session is not the cut one any more.
  Abandon(&'static str),
}

/// Where the browser behind a local port was told it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchExit {
  /// The fingerprint took the exit's place at launch.
  Follows(ExitPlace),
  /// The fingerprint does not follow the exit (automatic location off, or a
  /// fixed address): the person chose its place, so any exit of the same
  /// proxy reconnects.
  Fixed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitPlace {
  pub timezone: String,
  pub country: Option<String>,
}

impl ExitPlace {
  pub fn of(geo: &crate::geolocation::Geolocation) -> Self {
    Self {
      timezone: geo.timezone.clone(),
      country: geo.locale.region.as_ref().map(|r| r.to_uppercase()),
    }
  }
}

#[derive(Debug, PartialEq, Eq)]
enum ExitCheck {
  Same,
  Moved,
  /// The launch left no record, or the new exit could not be placed.
  Unknown,
}

/// The time zone's offset from UTC right now, in seconds.
fn utc_offset_now(timezone: &str) -> Option<i32> {
  use chrono::Offset;
  let zone: chrono_tz::Tz = timezone.parse().ok()?;
  Some(
    chrono::Utc::now()
      .with_timezone(&zone)
      .offset()
      .fix()
      .local_minus_utc(),
  )
}

/// Two exits a page cannot tell apart: the same country and the same clock.
/// A rotating proxy moves between the cities of one country, whose zones
/// (`America/Mexico_City`, `America/Monterrey`) differ in name only.
fn same_place(then: &ExitPlace, now: &ExitPlace) -> bool {
  if then.country != now.country {
    return false;
  }
  then.timezone == now.timezone
    || matches!(
      (utc_offset_now(&then.timezone), utc_offset_now(&now.timezone)),
      (Some(a), Some(b)) if a == b
    )
}

fn compare_exit(launch: Option<&LaunchExit>, now: Option<&ExitPlace>) -> ExitCheck {
  match (launch, now) {
    (Some(LaunchExit::Fixed), _) => ExitCheck::Same,
    (Some(LaunchExit::Follows(then)), Some(now)) if same_place(then, now) => ExitCheck::Same,
    (Some(LaunchExit::Follows(_)), Some(_)) => ExitCheck::Moved,
    _ => ExitCheck::Unknown,
  }
}

/// A session that came back through an exit other than the one its browser
/// was launched for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Elsewhere {
  from: Option<ExitPlace>,
  /// `None` when the new exit could not be placed.
  to: Option<ExitPlace>,
}

impl Elsewhere {
  fn of(check: ExitCheck, launch: Option<&LaunchExit>, now: Option<ExitPlace>) -> Option<Self> {
    if check == ExitCheck::Same {
      return None;
    }
    let from = match launch {
      Some(LaunchExit::Follows(place)) => Some(place.clone()),
      _ => None,
    };
    Some(Self { from, to: now })
  }

  fn place_json(place: &Option<ExitPlace>) -> serde_json::Value {
    match place {
      Some(place) => serde_json::json!({ "country": place.country, "timezone": place.timezone }),
      None => serde_json::Value::Null,
    }
  }

  fn to_json(&self) -> serde_json::Value {
    serde_json::json!({ "from": Self::place_json(&self.from), "to": Self::place_json(&self.to) })
  }

  fn log_label(place: &Option<ExitPlace>) -> String {
    place
      .as_ref()
      .map(|p| format!("{}/{}", p.country.as_deref().unwrap_or("-"), p.timezone))
      .unwrap_or_else(|| "unknown".to_string())
  }
}

fn retry_delay(attempt: usize) -> Duration {
  let index = attempt.min(RETRY_DELAYS_SECS.len() - 1);
  Duration::from_secs(RETRY_DELAYS_SECS[index])
}

fn same_upstream(start: &WorkerStart, session: &CutSession) -> bool {
  let (kind, host, port) = &session.upstream;
  start.settings.proxy_type == *kind && start.settings.host == *host && start.settings.port == *port
}

/// The latest start of each profile, with a generation that changes at every
/// start, so a reconnect can tell its session from a newer one.
static STARTS: LazyLock<Mutex<HashMap<String, (u64, WorkerStart)>>> =
  LazyLock::new(Default::default);
static GENERATION: AtomicU64 = AtomicU64::new(1);
static LAUNCH_EXITS: LazyLock<Mutex<HashMap<u16, LaunchExit>>> = LazyLock::new(Default::default);
static WAITING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

/// Record a worker start of a profile. A fresh start (a launch, a proxy
/// change) belongs to a new browser session, so what an earlier session on
/// the same port was told no longer holds; a reconnect keeps it.
pub fn remember_start(profile_id: &str, local_port: u16, reconnect: bool, start: WorkerStart) {
  let generation = GENERATION.fetch_add(1, Ordering::Relaxed);
  if let Ok(mut starts) = STARTS.lock() {
    starts.insert(profile_id.to_string(), (generation, start));
  }
  if !reconnect {
    if let Ok(mut exits) = LAUNCH_EXITS.lock() {
      exits.remove(&local_port);
    }
  }
}

/// Forget a profile's session: it stopped, or started without an upstream.
pub fn forget(profile_id: &str, local_port: Option<u16>) {
  if let Ok(mut starts) = STARTS.lock() {
    starts.remove(profile_id);
  }
  if let Some(port) = local_port {
    if let Ok(mut exits) = LAUNCH_EXITS.lock() {
      exits.remove(&port);
    }
  }
}

pub fn start_is_current(profile_id: &str, generation: u64) -> bool {
  STARTS
    .lock()
    .ok()
    .and_then(|starts| starts.get(profile_id).map(|(g, _)| *g == generation))
    .unwrap_or(false)
}

/// Whether this run of the app has started or taken over the profile.
pub fn has_start(profile_id: &str) -> bool {
  STARTS
    .lock()
    .is_ok_and(|starts| starts.contains_key(profile_id))
}

fn current_start(profile_id: &str) -> Option<(u64, WorkerStart)> {
  STARTS.lock().ok()?.get(profile_id).cloned()
}

/// Where a Camoufox fingerprint puts the browser, as its pages read it.
/// `None` when a fingerprint that follows the exit names no time zone.
pub fn launch_exit_of_fingerprint(
  follows_exit: bool,
  fingerprint: Option<&str>,
) -> Option<LaunchExit> {
  if !follows_exit {
    return Some(LaunchExit::Fixed);
  }
  let fingerprint: HashMap<String, serde_json::Value> = serde_json::from_str(fingerprint?).ok()?;
  let timezone = fingerprint.get("timezone")?.as_str()?.to_string();
  let country = fingerprint
    .get("locale:region")
    .and_then(|region| region.as_str())
    .map(str::to_uppercase);
  Some(LaunchExit::Follows(ExitPlace { timezone, country }))
}

/// Record where the browser launched behind `local_url` was told it is.
pub fn note_launch_exit(local_url: Option<&str>, exit: LaunchExit) {
  let Some(port) = local_url
    .and_then(|url| url::Url::parse(url).ok())
    .and_then(|url| url.port())
  else {
    return;
  };
  restore_launch_exit(port, exit);
  persist_launch_exit(port);
}

/// What an earlier run of the app recorded for the browser behind `port`.
pub fn restore_launch_exit(port: u16, exit: LaunchExit) {
  if let Ok(mut exits) = LAUNCH_EXITS.lock() {
    exits.insert(port, exit);
  }
}

pub fn launch_exit_of_port(port: u16) -> Option<LaunchExit> {
  LAUNCH_EXITS.lock().ok()?.get(&port).cloned()
}

/// Write the launch place to the record of the worker on `port`, so the
/// session can be brought back after a restart of the app.
pub fn persist_launch_exit(port: u16) {
  let Some(exit) = launch_exit_of_port(port) else {
    return;
  };
  let worker = crate::proxy_storage::list_proxy_configs()
    .into_iter()
    .find(|worker| worker.local_port == Some(port));
  let Some(mut worker) = worker else {
    return;
  };
  worker.launch_exit = Some(exit);
  if !crate::proxy_storage::update_proxy_config(&worker) {
    log::warn!("Launch place not recorded proxy_worker={}", worker.id);
  }
}

fn emit(profile_id: &str, payload: serde_json::Value) {
  let mut payload = payload;
  payload["profile_id"] = serde_json::Value::from(profile_id);
  if let Err(e) = events::emit("proxy-health-changed", payload) {
    log::warn!("Event emit failed event=proxy-health-changed err=\"{e}\"");
  }
}

/// Wait again for the proxy of a session an earlier run of the app had cut.
/// Its port must be held already.
pub fn resume(
  app_handle: tauri::AppHandle,
  profile_id: &str,
  session: CutSession,
  start: WorkerStart,
  launch_exit: Option<LaunchExit>,
) {
  remember_start(profile_id, session.local_port, true, start);
  if let Some(exit) = launch_exit {
    restore_launch_exit(session.local_port, exit);
  }
  let Some((generation, _)) = current_start(profile_id) else {
    return;
  };
  log::info!(
    "Cut session of an earlier run found profile={profile_id} port={}",
    session.local_port
  );
  let profile_id = profile_id.to_string();
  tauri::async_runtime::spawn(async move {
    tokio::time::sleep(RESUME_DELAY).await;
    if !start_is_current(&profile_id, generation) {
      return;
    }
    emit(
      &profile_id,
      serde_json::json!({
        "status": "down",
        "at": crate::proxy_manager::now_secs(),
        "code": "PROXY_UPSTREAM_UNREACHABLE",
      }),
    );
    begin(app_handle, &profile_id, session);
  });
}

/// Start waiting for the proxy of a session the kill switch just cut.
pub fn begin(app_handle: tauri::AppHandle, profile_id: &str, session: CutSession) {
  let Some((generation, start)) = current_start(profile_id) else {
    return;
  };
  // Without a record of where the browser was launched for (Wayfern, an exit
  // that could not be placed), or when the recorded start is not the one the
  // cut worker ran (its route changed since), a new exit cannot be checked:
  // the session stays cut and the banner asks for a restart, as before.
  let has_launch_exit = launch_exit_of_port(session.local_port).is_some();
  if !has_launch_exit || !same_upstream(&start, &session) {
    return;
  }
  let first = WAITING
    .lock()
    .map(|mut waiting| waiting.insert(profile_id.to_string()))
    .unwrap_or(false);
  if !first {
    return;
  }
  emit(profile_id, serde_json::json!({ "reconnecting": true }));
  let profile_id = profile_id.to_string();
  tauri::async_runtime::spawn(async move {
    let outcome = wait_and_reconnect(&app_handle, &profile_id, &session, generation, &start).await;
    if let Ok(mut waiting) = WAITING.lock() {
      waiting.remove(&profile_id);
    }
    match outcome {
      Ok(elsewhere) => {
        emit(
          &profile_id,
          serde_json::json!({ "status": "ok", "at": crate::proxy_manager::now_secs() }),
        );
        if let Some(elsewhere) = elsewhere {
          emit(
            &profile_id,
            serde_json::json!({ "reconnected_elsewhere": elsewhere.to_json() }),
          );
        }
      }
      Err(code) => emit(
        &profile_id,
        serde_json::json!({ "reconnect_stopped": code }),
      ),
    }
  });
}

/// Wait until the session is back (`Ok`, with where it came back from when
/// that is not the launch place) or no longer to be reconnected (`Err` with
/// why).
async fn wait_and_reconnect(
  app_handle: &tauri::AppHandle,
  profile_id: &str,
  session: &CutSession,
  generation: u64,
  start: &WorkerStart,
) -> Result<Option<Elsewhere>, &'static str> {
  let started = std::time::Instant::now();
  for attempt in 0.. {
    tokio::time::sleep(retry_delay(attempt)).await;
    if !crate::proxy_storage::is_process_running(session.browser_pid) {
      log::info!(
        "Reconnect dropped, browser gone profile={profile_id} pid={}",
        session.browser_pid
      );
      crate::local_ports::release_ports_of_gone_browsers().await;
      return Err("SESSION_ENDED");
    }
    if !start_is_current(profile_id, generation) {
      return Err("SESSION_ENDED");
    }
    let why = match try_once(app_handle, profile_id, session, generation, start).await {
      Attempt::Reconnected(elsewhere) => {
        match &elsewhere {
          None => log::info!(
            "Session reconnected profile={profile_id} port={} attempts={} after_s={}",
            session.local_port,
            attempt + 1,
            started.elapsed().as_secs()
          ),
          Some(moved) => log::warn!(
            "Session reconnected elsewhere profile={profile_id} port={} attempts={} after_s={} from={} to={}",
            session.local_port,
            attempt + 1,
            started.elapsed().as_secs(),
            Elsewhere::log_label(&moved.from),
            Elsewhere::log_label(&moved.to)
          ),
        }
        return Ok(elsewhere);
      }
      Attempt::Stop(code) => {
        log::warn!("Reconnect stopped profile={profile_id} code={code}");
        return Err(code);
      }
      Attempt::NotYet(why) => why,
    };
    if attempt == 0 {
      log::info!("Reconnect waiting for the proxy profile={profile_id} why=\"{why}\"");
    } else {
      log::debug!("Reconnect attempt failed profile={profile_id} why=\"{why}\"");
    }
  }
  Err("SESSION_ENDED")
}

enum Attempt {
  Reconnected(Option<Elsewhere>),
  NotYet(String),
  Stop(&'static str),
}

async fn try_once(
  app_handle: &tauri::AppHandle,
  profile_id: &str,
  session: &CutSession,
  generation: u64,
  start: &WorkerStart,
) -> Attempt {
  let exit = match probe_exit(app_handle, start, EXIT_LOOKUP_TIMEOUT).await {
    Ok(ip) => ip,
    Err(why) => return Attempt::NotYet(why),
  };
  let now = crate::geolocation::get_geolocation(&exit)
    .ok()
    .map(|geo| ExitPlace::of(&geo));
  let launch = launch_exit_of_port(session.local_port);
  let check = compare_exit(launch.as_ref(), now.as_ref());
  let elsewhere = Elsewhere::of(check, launch.as_ref(), now);
  match PROXY_MANAGER
    .reconnect_session(app_handle.clone(), profile_id, session, generation, start)
    .await
  {
    Restart::Started => {
      crate::profile::last_exit::record(
        profile_id,
        &exit,
        crate::profile::last_exit::Learned::AfterReconnect,
      );
      Attempt::Reconnected(elsewhere)
    }
    Restart::Retry(why) => Attempt::NotYet(why),
    Restart::Abandon(why) => {
      log::info!("Reconnect abandoned profile={profile_id} why={why}");
      Attempt::Stop("SESSION_ENDED")
    }
  }
}

/// The exit the proxy gives now, measured through a throwaway worker on a
/// port of its own, so the browser's port stays silent until the answer is
/// known. Works for every proxy type the worker dials (SSH, share links). The
/// session's bypass rules stay out of it: one that covers the lookup would
/// answer with this computer's own address.
async fn probe_exit(
  app_handle: &tauri::AppHandle,
  start: &WorkerStart,
  lookup_timeout: Duration,
) -> Result<String, String> {
  let probe_pid = crate::proxy_manager::next_launch_placeholder_pid();
  let (starting_app, stopping_app) = (app_handle.clone(), app_handle.clone());
  let start = start.clone();
  let starting = async move {
    PROXY_MANAGER
      .start_proxy(
        starting_app,
        Some(&start.settings),
        probe_pid,
        None,
        Vec::new(),
        None,
        false,
        start.dns_server.as_deref(),
        false,
        &start.local_protocol,
      )
      .await
  };
  let lookup = move |local: ProxySettings| async move {
    let url = crate::proxy_manager::ProxyManager::build_probe_proxy_url(&local);
    let asked = crate::ip_utils::fetch_public_ip(Some(&url));
    match tokio::time::timeout(lookup_timeout, asked).await {
      Ok(answer) => answer.map_err(|e| e.to_string()),
      Err(_) => Err("exit lookup timed out".to_string()),
    }
  };
  let stopping = async move {
    if let Err(e) = PROXY_MANAGER.stop_exit_probe(stopping_app, probe_pid).await {
      log::warn!("Exit probe stop failed err=\"{e}\"");
    }
  };
  through_throwaway(starting, lookup, stopping).await
}

/// Ask `lookup` through what `starting` brings up, and stop that again however
/// the lookup ends. It runs on its own: a launch refused meanwhile stops
/// waiting for the answer, and its worker must not be left behind.
async fn through_throwaway<W, L>(
  starting: impl Future<Output = Result<W, String>> + Send + 'static,
  lookup: impl FnOnce(W) -> L + Send + 'static,
  stopping: impl Future<Output = ()> + Send + 'static,
) -> Result<String, String>
where
  W: Send + 'static,
  L: Future<Output = Result<String, String>> + Send + 'static,
{
  tauri::async_runtime::spawn(async move {
    let worker = starting.await?;
    let answer = lookup(worker).await;
    stopping.await;
    answer
  })
  .await
  .unwrap_or_else(|e| Err(e.to_string()))
}

/// Where the proxy or VPN of a profile's latest launch comes out now, by
/// `probe_exit`. The launch's own worker takes no part: its bypass rules do not
/// apply, and a failure is not one of its route.
pub async fn exit_of_session(profile_id: String, lookup_timeout: Duration) -> Option<String> {
  let app_handle = crate::proxy_manager::worker_app_handle()?;
  let (_, start) = current_start(&profile_id)?;
  probe_exit(&app_handle, &start, lookup_timeout).await.ok()
}

#[cfg(test)]
mod tests {
  use super::*;
  use tokio::sync::oneshot;

  /// Told when what a probe started is stopped.
  fn stop_signal() -> (
    impl Future<Output = ()> + Send + 'static,
    oneshot::Receiver<()>,
  ) {
    let (stop, stopped) = oneshot::channel();
    let stopping = async move {
      let _ = stop.send(());
    };
    (stopping, stopped)
  }

  #[tokio::test]
  async fn a_probe_worker_is_stopped_whatever_the_lookup_says() {
    for answer in [Ok("203.0.113.7".to_string()), Err("no answer".to_string())] {
      let (stopping, mut stopped) = stop_signal();
      let given = answer.clone();
      let lookup = move |port: u16| async move {
        assert_eq!(port, 9);
        given
      };
      let told = through_throwaway(async { Ok(9) }, lookup, stopping).await;
      assert_eq!(told, answer);
      assert_eq!(stopped.try_recv(), Ok(()));
    }
  }

  #[tokio::test]
  async fn a_probe_worker_is_stopped_when_nobody_waits_for_its_answer_any_more() {
    let (stopping, mut stopped) = stop_signal();
    let (answer, answered) = oneshot::channel();
    let lookup = move |()| async move { answered.await.map_err(|_| "gone".to_string()) };
    let probe = through_throwaway(async { Ok(()) }, lookup, stopping);
    let waiting = tokio::time::timeout(Duration::from_millis(50), probe).await;
    assert!(waiting.is_err());
    assert_eq!(stopped.try_recv(), Err(oneshot::error::TryRecvError::Empty));

    answer.send("203.0.113.7".to_string()).unwrap();
    let stopped = tokio::time::timeout(Duration::from_secs(5), stopped).await;
    assert_eq!(stopped, Ok(Ok(())));
  }

  #[tokio::test]
  async fn a_probe_worker_that_does_not_start_is_not_asked() {
    let (stopping, _stopped) = stop_signal();
    let lookup = |()| async { Ok("asked all the same".to_string()) };
    let told = through_throwaway(async { Err("no worker".to_string()) }, lookup, stopping).await;
    assert_eq!(told, Err("no worker".to_string()));
  }

  fn place(timezone: &str, country: &str) -> ExitPlace {
    ExitPlace {
      timezone: timezone.to_string(),
      country: Some(country.to_string()),
    }
  }

  #[test]
  fn an_exit_in_the_launch_place_reconnects() {
    let launch = LaunchExit::Follows(place("America/Mexico_City", "MX"));
    let now = place("America/Mexico_City", "MX");
    assert_eq!(compare_exit(Some(&launch), Some(&now)), ExitCheck::Same);
  }

  #[test]
  fn an_exit_in_another_time_zone_or_country_has_moved() {
    let launch = LaunchExit::Follows(place("America/Mexico_City", "MX"));
    assert_eq!(
      compare_exit(Some(&launch), Some(&place("America/Tijuana", "MX"))),
      ExitCheck::Moved
    );
    assert_eq!(
      compare_exit(Some(&launch), Some(&place("America/Mexico_City", "US"))),
      ExitCheck::Moved
    );
  }

  #[test]
  fn a_zone_with_the_same_clock_in_the_same_country_is_the_same_place() {
    let launch = LaunchExit::Follows(place("America/Mexico_City", "MX"));
    assert_eq!(
      compare_exit(Some(&launch), Some(&place("America/Monterrey", "MX"))),
      ExitCheck::Same
    );
    let london = LaunchExit::Follows(place("Europe/London", "GB"));
    assert_eq!(
      compare_exit(Some(&london), Some(&place("Europe/Lisbon", "PT"))),
      ExitCheck::Moved
    );
  }

  #[test]
  fn a_moved_or_unplaced_exit_names_both_places() {
    let then = place("America/Mexico_City", "MX");
    let launch = LaunchExit::Follows(then.clone());
    let now = place("Europe/London", "GB");
    let moved = Elsewhere::of(ExitCheck::Moved, Some(&launch), Some(now.clone())).unwrap();
    assert_eq!(moved.from, Some(then.clone()));
    assert_eq!(moved.to, Some(now));
    assert_eq!(
      moved.to_json(),
      serde_json::json!({
        "from": { "country": "MX", "timezone": "America/Mexico_City" },
        "to": { "country": "GB", "timezone": "Europe/London" },
      })
    );
    let unplaced = Elsewhere::of(ExitCheck::Unknown, Some(&launch), None).unwrap();
    assert_eq!(unplaced.to_json()["to"], serde_json::Value::Null);
    assert_eq!(
      Elsewhere::of(ExitCheck::Same, Some(&launch), Some(then)),
      None
    );
  }

  #[test]
  fn a_fixed_location_reconnects_wherever_the_exit_is() {
    assert_eq!(
      compare_exit(
        Some(&LaunchExit::Fixed),
        Some(&place("Europe/Berlin", "DE"))
      ),
      ExitCheck::Same
    );
    assert_eq!(
      compare_exit(Some(&LaunchExit::Fixed), None),
      ExitCheck::Same
    );
  }

  #[test]
  fn without_a_launch_record_or_a_placed_exit_nothing_reconnects() {
    let launch = LaunchExit::Follows(place("America/Mexico_City", "MX"));
    assert_eq!(
      compare_exit(None, Some(&place("Europe/Berlin", "DE"))),
      ExitCheck::Unknown
    );
    assert_eq!(compare_exit(Some(&launch), None), ExitCheck::Unknown);
  }

  #[test]
  fn the_launch_place_is_read_from_the_fingerprint() {
    let fingerprint =
      r#"{"timezone":"America/Mexico_City","locale:region":"mx","navigator.platform":"MacIntel"}"#;
    assert_eq!(
      launch_exit_of_fingerprint(true, Some(fingerprint)),
      Some(LaunchExit::Follows(place("America/Mexico_City", "MX")))
    );
    assert_eq!(
      launch_exit_of_fingerprint(false, None),
      Some(LaunchExit::Fixed)
    );
    assert_eq!(launch_exit_of_fingerprint(true, Some("{}")), None);
    assert_eq!(launch_exit_of_fingerprint(true, None), None);
  }

  #[test]
  fn attempts_slow_down_to_once_a_minute() {
    assert_eq!(retry_delay(0), Duration::from_secs(15));
    assert_eq!(retry_delay(1), Duration::from_secs(30));
    assert_eq!(retry_delay(2), Duration::from_secs(60));
    assert_eq!(retry_delay(50), Duration::from_secs(60));
  }

  fn start() -> WorkerStart {
    WorkerStart {
      settings: ProxySettings {
        proxy_type: "http".to_string(),
        host: "203.0.113.7".to_string(),
        port: 8080,
        username: None,
        password: None,
        vless_uri: None,
      },
      bypass_rules: Vec::new(),
      blocklist_file: None,
      dns_allowlist_mode: false,
      dns_server: None,
      record_domains: true,
      local_protocol: "http".to_string(),
    }
  }

  fn session(host: &str) -> CutSession {
    CutSession {
      browser_pid: 4242,
      local_port: 53_139,
      upstream: ("http".to_string(), host.to_string(), 8080),
    }
  }

  #[test]
  fn only_a_cut_of_the_recorded_upstream_is_reconnected() {
    assert!(same_upstream(&start(), &session("203.0.113.7")));
    assert!(!same_upstream(&start(), &session("198.51.100.9")));
  }

  #[test]
  #[serial_test::serial]
  fn a_launch_exit_is_kept_by_a_reconnect_and_dropped_by_a_fresh_start() {
    let port = 61_234;
    note_launch_exit(Some("http://127.0.0.1:61234"), LaunchExit::Fixed);
    remember_start("profile-a", port, true, start());
    assert_eq!(
      LAUNCH_EXITS.lock().unwrap().get(&port),
      Some(&LaunchExit::Fixed)
    );
    remember_start("profile-a", port, false, start());
    assert_eq!(LAUNCH_EXITS.lock().unwrap().get(&port), None);
    forget("profile-a", None);
  }

  #[test]
  #[serial_test::serial]
  fn a_newer_start_or_a_stop_makes_a_reconnect_stale() {
    remember_start("profile-b", 61_300, false, start());
    let (generation, _) = current_start("profile-b").unwrap();
    assert!(start_is_current("profile-b", generation));
    remember_start("profile-b", 61_301, false, start());
    assert!(!start_is_current("profile-b", generation));
    let (newer, _) = current_start("profile-b").unwrap();
    note_launch_exit(Some("http://127.0.0.1:61301"), LaunchExit::Fixed);
    forget("profile-b", Some(61_301));
    assert!(!start_is_current("profile-b", newer));
    assert_eq!(LAUNCH_EXITS.lock().unwrap().get(&61_301), None);
  }
}
