//! The journal of the joined Owl server (fork): who opened, closed, shared,
//! deleted or changed what. The server writes down what it sees itself; this
//! module reports the edits only this app knows about, and reads the journal
//! for the owner.
//!
//! `team_activity::record` is the one place an edit is noted, only for what
//! syncs to the server in use; here it waits, in memory, for that server alone.
//! Leaving a server or switching to another drops what waits, and a batch under
//! way is never sent on or put back, so nothing of one server reaches another.
//! What cannot be sent otherwise is counted, and the next report says how many
//! edits the journal misses.
//! A server from before the journal answers 404: reporting stops until the next
//! join, switch or start.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use regex_lite::Regex;
use serde_json::{json, Value};

use crate::log_streak::Streak;
use crate::team_activity::ActivityFilter;

/// The server's limit of events in one report.
const BATCH: usize = 50;
/// Events kept while the server cannot be reached, room for a few edits of a
/// thousand items. Older ones drop first.
const MAX_QUEUED: usize = 5000;
const ATTEMPTS: u8 = 3;
/// Tells how many edits never reached the journal.
const MISSING_ACTION: &str = "journal.missing";
const SETTLE: Duration = Duration::from_secs(5);
const RETRY_AFTER: Duration = Duration::from_secs(60);
const ACTIVITY_PATH: &str = "/v1/activity";

static OUTBOX: Mutex<Outbox> = Mutex::new(Outbox::new());
static REPORT: Streak = Streak::new(module_path!(), "Owl server journal report");

tokio::task_local! {
  /// Why the app itself, and not the person, makes the edits of this task.
  static REASON: &'static str;
}

/// Runs `work`, whose edits the app makes by itself: the journal gives `reason`
/// instead of holding them against the person.
pub async fn by_itself<F: Future>(reason: &'static str, work: F) -> F::Output {
  REASON.scope(reason, work).await
}

fn with_reason(detail: Option<Value>) -> Option<Value> {
  let Ok(reason) = REASON.try_with(|reason| *reason) else {
    return detail;
  };
  let mut fields = match detail {
    Some(Value::Object(fields)) => fields,
    _ => serde_json::Map::new(),
  };
  fields.insert("reason".to_string(), json!(reason));
  Some(Value::Object(fields))
}

/// What the journal may call a proxy: nothing when the name holds the proxy's
/// own address.
pub fn proxy_name<'a>(name: &'a str, host: &str) -> Option<&'a str> {
  let host = host.trim_matches(['[', ']', ' ']).to_lowercase();
  let tells_address = !host.is_empty() && name.to_lowercase().contains(&host);
  (!tells_address).then_some(name)
}

/// The name an event may carry. A proxy or a VPN named after an address, as Owl
/// names a pasted proxy and an imported file, goes without one.
fn told_name<'a>(action: &str, name: Option<&'a str>) -> Option<&'a str> {
  let is_route = action.starts_with("proxy.") || action.starts_with("vpn.");
  name.filter(|name| !(is_route && holds_address(name)))
}

/// Whether a URL, a login, an IP address, a host or a port is anywhere in
/// `text`. The server checks the same (`activity.requests.ts`).
fn holds_address(text: &str) -> bool {
  static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
      r"(?i)://|\S@\S|\d{1,3}(?:[._-]\d{1,3}){3}|[^\s:]:\d{3,5}|[0-9a-f]{0,4}(?::[0-9a-f]{0,4}){2}",
    )
    .unwrap()
  });
  ADDRESS.is_match(text) || holds_domain(text)
}

/// `gate.example.com`, in any script: a dot between a label and two letters.
fn holds_domain(text: &str) -> bool {
  let chars: Vec<char> = text.chars().collect();
  chars.windows(4).any(|part| {
    (part[0].is_alphanumeric() || part[0] == '-')
      && part[1] == '.'
      && part[2].is_alphabetic()
      && part[3].is_alphabetic()
  })
}

/// Events on their way to one server.
#[derive(Debug)]
struct Batch {
  server: String,
  generation: u64,
  events: Vec<Value>,
  /// Edits lost earlier, which this batch tells the journal about.
  missing: u64,
}

impl Batch {
  /// The events as they are sent.
  fn body(&self) -> Value {
    let told = (self.missing > 0).then(|| {
      let detail = Some(json!({ "count": self.missing }));
      crate::team_activity::event(MISSING_ACTION, "missing", None, detail, false)
    });
    let events: Vec<&Value> = told.iter().chain(&self.events).collect();
    json!({ "events": events })
  }
}

/// What waits for the server in use.
struct Outbox {
  /// `None` when no server is joined, or it has no journal.
  server: Option<String>,
  /// Grows with every join, switch and leave.
  generation: u64,
  queue: VecDeque<Value>,
  /// Edits that were dropped and that the journal has not been told about.
  missing: u64,
  flushing: bool,
}

impl Outbox {
  const fn new() -> Self {
    Self {
      server: None,
      generation: 0,
      queue: VecDeque::new(),
      missing: 0,
      flushing: false,
    }
  }

  /// Returns how many edits the server before never heard of.
  fn serve(&mut self, server: Option<String>) -> u64 {
    self.server = server;
    self.generation += 1;
    let waiting = self.queue.drain(..).len() as u64;
    waiting + std::mem::take(&mut self.missing)
  }

  /// Keep an event. Returns whether somebody has to start sending.
  fn push(&mut self, event: Value) -> bool {
    if self.server.is_none() {
      return false;
    }
    self.queue.push_back(event);
    self.drop_oldest();
    !std::mem::replace(&mut self.flushing, true)
  }

  fn drop_oldest(&mut self) {
    let over = self.queue.len().saturating_sub(MAX_QUEUED);
    self.queue.drain(..over);
    self.missing += over as u64;
  }

  /// The next events to send. `None` ends the sending. What is missing is told
  /// along with the next event, so a server that refuses is not asked forever.
  fn take(&mut self) -> Option<Batch> {
    let room = BATCH - usize::from(self.missing > 0);
    let count = self.queue.len().min(room);
    match self.server.clone() {
      Some(server) if count > 0 => Some(Batch {
        server,
        generation: self.generation,
        events: self.queue.drain(..count).collect(),
        missing: std::mem::take(&mut self.missing),
      }),
      _ => {
        self.flushing = false;
        None
      }
    }
  }

  fn put_back(&mut self, batch: Batch) {
    if batch.generation != self.generation {
      return;
    }
    for event in batch.events.into_iter().rev() {
      self.queue.push_front(event);
    }
    self.missing += batch.missing;
    self.drop_oldest();
  }

  /// A batch the server will not get.
  fn give_up(&mut self, batch: &Batch) {
    if batch.generation == self.generation {
      self.missing += batch.missing + batch.events.len() as u64;
    }
  }

  /// The server a batch went to keeps no journal.
  fn turn_off(&mut self, generation: u64) {
    if generation == self.generation {
      self.server = None;
      self.queue.clear();
      self.missing = 0;
    }
  }
}

fn outbox() -> std::sync::MutexGuard<'static, Outbox> {
  OUTBOX
    .lock()
    .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// From here on, edits belong to `server`, or to none. Called at startup, after
/// a join or a switch, and before a server is left.
pub fn serve(server: Option<String>) {
  let lost = outbox().serve(server);
  if lost > 0 {
    log::warn!("Owl server left before it was told of events={lost}");
  }
}

/// Note an edit of something that syncs to the server in use.
pub fn record(action: &str, id: &str, name: Option<&str>, detail: Option<Value>) {
  if outbox().server.is_none() {
    return;
  }
  // The server holds no names it could read when the synced data is sealed.
  let names = !crate::sync::encryption::has_e2e_password();
  let name = told_name(action, name);
  let event = crate::team_activity::event(action, id, name, with_reason(detail), names);
  let starts = outbox().push(event);
  if starts {
    tauri::async_runtime::spawn(flush());
  }
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
  Taken,
  /// Sending them again changes nothing.
  Refused,
  /// A server from before the journal.
  Unsupported,
  Retry,
  /// This hour's share is used up: the events stay until the next one.
  Wait,
}

fn outcome_of(status: u16) -> Outcome {
  match status {
    200..=299 => Outcome::Taken,
    404 => Outcome::Unsupported,
    429 => Outcome::Wait,
    408 | 500..=599 => Outcome::Retry,
    _ => Outcome::Refused,
  }
}

/// Send a batch; what came of it, and what the server said.
async fn send(batch: &Batch) -> (Outcome, String) {
  let token = crate::workspace::token_for(&batch.server).await;
  // Checked after the token is read: a switch moves the generation first and
  // the token later, so this token is the batch's server's.
  let in_use = outbox().generation == batch.generation;
  let Some(token) = token.filter(|_| in_use) else {
    return (Outcome::Refused, "server not in use".to_string());
  };
  let sent = crate::workspace::http()
    .post(format!("{}{ACTIVITY_PATH}", batch.server))
    .bearer_auth(token)
    .json(&batch.body())
    .send()
    .await;
  match sent {
    Ok(response) => {
      let status = response.status().as_u16();
      (outcome_of(status), format!("status={status}"))
    }
    Err(e) => (Outcome::Retry, e.without_url().to_string()),
  }
}

async fn flush() {
  tokio::time::sleep(SETTLE).await;
  let mut attempts = 0u8;
  while let Some(batch) = next_batch() {
    let (outcome, reason) = send(&batch).await;
    attempts = if outcome == Outcome::Retry {
      attempts + 1
    } else {
      0
    };
    match outcome {
      Outcome::Taken => {
        REPORT.succeeded();
        if batch.missing > 0 {
          log::warn!("Owl server journal misses events={}", batch.missing);
        }
      }
      Outcome::Refused => {
        REPORT.failed(reason);
        outbox().give_up(&batch);
      }
      Outcome::Unsupported => {
        log::info!("Owl server keeps no journal, not reporting to it");
        outbox().turn_off(batch.generation);
      }
      Outcome::Retry | Outcome::Wait => {
        REPORT.failed(reason);
        if attempts < ATTEMPTS {
          outbox().put_back(batch);
        } else {
          outbox().give_up(&batch);
          attempts = 0;
        }
        tokio::time::sleep(RETRY_AFTER).await;
      }
    }
  }
}

/// Outside `flush`, so its lock is never held across an await.
fn next_batch() -> Option<Batch> {
  outbox().take()
}

fn activity_path(cursor: Option<&str>, limit: Option<u32>, filter: &ActivityFilter) -> String {
  let limit = limit.map(|limit| limit.to_string());
  let query: Vec<String> = [
    ("cursor", cursor),
    ("limit", limit.as_deref()),
    ("actor", filter.actor_user_id.as_deref()),
    ("targetType", filter.target_type.as_deref()),
    ("action", filter.action.as_deref()),
    ("since", filter.since.as_deref()),
  ]
  .into_iter()
  .filter_map(|(name, value)| {
    let value = value.filter(|value| !value.is_empty())?;
    Some(format!("{name}={}", urlencoding::encode(value)))
  })
  .collect();
  format!("{ACTIVITY_PATH}?{}", query.join("&"))
}

/// A page of the joined server's journal, newest first. For its owner; the
/// server checks that.
#[tauri::command]
pub async fn list_workspace_activity(
  app_handle: tauri::AppHandle,
  cursor: Option<String>,
  limit: Option<u32>,
  filter: Option<ActivityFilter>,
) -> Result<Value, String> {
  let path = activity_path(cursor.as_deref(), limit, &filter.unwrap_or_default());
  let response = crate::workspace::ask(&app_handle, reqwest::Method::GET, &path, None).await?;
  if response.status() == reqwest::StatusCode::NOT_FOUND {
    return Err(crate::backend_error("WORKSPACE_SERVER_OUTDATED"));
  }
  crate::workspace::json(crate::workspace::accepted(response, ACTIVITY_PATH)?).await
}

#[cfg(test)]
mod tests {
  use super::*;

  const TEAM: &str = "https://team.example.com";
  const OTHER: &str = "https://other.example.com";

  fn joined(server: &str) -> Outbox {
    let mut outbox = Outbox::new();
    outbox.serve(Some(server.to_string()));
    outbox
  }

  #[test]
  fn nothing_waits_while_no_server_is_joined() {
    let mut outbox = Outbox::new();
    assert!(!outbox.push(json!(1)));
    assert!(outbox.take().is_none());
  }

  #[test]
  fn events_leave_in_batches_and_one_sender_runs_at_a_time() {
    let mut outbox = joined(TEAM);
    assert!(outbox.push(json!(0)), "the first event starts the sending");
    for n in 1..60 {
      assert!(!outbox.push(json!(n)));
    }
    let first = outbox.take().unwrap();
    assert_eq!(first.server, TEAM);
    assert_eq!(first.events.len(), BATCH);
    assert_eq!(outbox.take().unwrap().events.len(), 10);
    assert!(outbox.take().is_none());
    assert!(outbox.push(json!(61)), "the next event starts it again");
  }

  #[test]
  fn a_switch_drops_what_waited_and_what_was_under_way() {
    let mut outbox = joined(TEAM);
    outbox.push(json!("a"));
    let under_way = outbox.take().unwrap();
    outbox.push(json!("b"));

    outbox.serve(None);
    outbox.push(json!("while leaving"));
    outbox.serve(Some(OTHER.to_string()));
    outbox.put_back(under_way);
    outbox.push(json!("c"));

    let next = outbox.take().unwrap();
    assert_eq!(next.server, OTHER);
    assert_eq!(next.events, vec![json!("c")]);
  }

  #[test]
  fn a_failed_batch_goes_first_again() {
    let mut outbox = joined(TEAM);
    outbox.push(json!("a"));
    outbox.push(json!("b"));
    let failed = outbox.take().unwrap();
    outbox.push(json!("c"));
    outbox.put_back(failed);
    assert_eq!(
      outbox.take().unwrap().events,
      vec![json!("a"), json!("b"), json!("c")]
    );
  }

  #[test]
  fn a_server_without_a_journal_is_left_alone_until_the_next_join() {
    let mut outbox = joined(TEAM);
    outbox.push(json!("a"));
    let batch = outbox.take().unwrap();
    outbox.push(json!("b"));
    outbox.turn_off(batch.generation);
    assert!(outbox.take().is_none());
    assert!(!outbox.push(json!("c")));

    outbox.serve(Some(TEAM.to_string()));
    assert!(outbox.push(json!("d")));
    // The answer to the earlier batch says nothing about this join.
    outbox.turn_off(batch.generation);
    assert!(outbox.take().is_some());
  }

  #[test]
  fn the_oldest_events_give_way_when_too_many_wait() {
    let mut outbox = joined(TEAM);
    for n in 0..=MAX_QUEUED {
      outbox.push(json!(n));
    }
    assert_eq!(outbox.queue.len(), MAX_QUEUED);
    let batch = outbox.take().unwrap();
    assert_eq!(batch.events[0], json!(1));
    assert_eq!(batch.missing, 1);
  }

  #[test]
  fn an_edit_of_a_thousand_items_twice_arrives_whole() {
    let mut outbox = joined(TEAM);
    for n in 0..2000 {
      outbox.push(json!(n));
    }
    let mut arrived = Vec::new();
    while let Some(batch) = outbox.take() {
      assert_eq!(batch.missing, 0);
      arrived.extend(batch.events);
    }
    assert_eq!(arrived, (0..2000).map(|n| json!(n)).collect::<Vec<_>>());
  }

  #[test]
  fn the_journal_is_told_once_how_many_edits_it_misses() {
    let mut outbox = joined(TEAM);
    for n in 0..BATCH {
      outbox.push(json!(n));
    }
    let refused = outbox.take().unwrap();
    outbox.give_up(&refused);
    assert!(
      outbox.take().is_none(),
      "nothing is sent for the count alone"
    );

    for n in 0..BATCH {
      outbox.push(json!(n));
    }
    let telling = outbox.take().unwrap();
    let events = telling.body()["events"].as_array().unwrap().clone();
    assert_eq!(
      events.len(),
      BATCH,
      "the server takes no more in one report"
    );
    assert_eq!(
      events[0],
      json!({
        "action": "journal.missing",
        "targetType": "journal",
        "targetId": "missing",
        "detail": { "count": BATCH },
      })
    );

    // It did not arrive: the count is told again, with nothing counted twice.
    outbox.put_back(telling);
    let again = outbox.take().unwrap();
    assert_eq!(again.missing, BATCH as u64);
    let last = outbox.take().unwrap();
    assert_eq!((last.missing, last.events.len()), (0, 1));
  }

  #[test]
  fn what_one_server_misses_is_not_told_to_the_next() {
    let mut outbox = joined(TEAM);
    outbox.push(json!("a"));
    let refused = outbox.take().unwrap();
    outbox.give_up(&refused);
    outbox.push(json!("b"));
    assert_eq!(outbox.serve(Some(OTHER.to_string())), 2);
    outbox.give_up(&refused);
    outbox.push(json!("c"));
    assert_eq!(outbox.take().unwrap().missing, 0);
  }

  #[tokio::test]
  async fn what_the_app_does_by_itself_carries_the_reason() {
    let detail = by_itself("expired", async {
      with_reason(crate::team_activity::fields(&["proxy"]))
    })
    .await;
    assert_eq!(
      detail,
      Some(json!({ "fields": ["proxy"], "reason": "expired" }))
    );
    let bare = by_itself("expired", async { with_reason(None) }).await;
    assert_eq!(bare, Some(json!({ "reason": "expired" })));
    assert_eq!(with_reason(None), None, "the person's own edit");
  }

  #[test]
  fn a_proxy_named_after_its_own_host_has_no_name_in_the_journal() {
    assert_eq!(proxy_name("Germany", "gate.example.com"), Some("Germany"));
    assert_eq!(
      proxy_name("DE Gate.Example.com #2", "gate.example.com"),
      None
    );
    assert_eq!(proxy_name("office 2001:db8::1", "[2001:db8::1]"), None);
    assert_eq!(proxy_name("Germany", ""), Some("Germany"));
  }

  #[test]
  fn a_route_named_after_an_address_has_no_name_in_the_journal() {
    for name in [
      "10.1.2.3:8080",
      "Berlin 10.1.2.3",
      "wg-185-12-3-4 (WireGuard)",
      "socks5://user:pass@gate.example.com:1080",
      "user:pass@gate",
      "gate:8080",
      "gate.example.com",
      "DE vpn.example.com (WireGuard)",
      "vpn.example.com_51820",
      "прокси пример.рф",
      "2001:db8::1",
      "office fe80::1",
    ] {
      assert_eq!(told_name("proxy.create", Some(name)), None, "{name}");
      assert_eq!(told_name("vpn.delete", Some(name)), None, "{name}");
      assert_eq!(told_name("group.create", Some(name)), Some(name));
    }
    for name in [
      "Germany",
      "Germany 10:30",
      "Anna, v2.1",
      "Shop #4",
      "wg0 (WireGuard)",
      "U.S. 2",
      "Прокси №5",
    ] {
      assert_eq!(told_name("vpn.create", Some(name)), Some(name));
    }
    assert_eq!(told_name("proxy.create", None), None);
  }

  #[test]
  fn an_edit_noted_for_the_team_waits_for_the_joined_server() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    let noted = |id: &str| -> Vec<Value> {
      let waiting = outbox();
      let events = waiting.queue.iter();
      events
        .filter(|event| event["targetId"] == id)
        .cloned()
        .collect()
    };
    let fields = crate::team_activity::fields(&["proxy"]);

    crate::team_activity::record("profile.update", "journal-before", Some("A"), None);
    assert!(noted("journal-before").is_empty(), "no server is joined");

    serve(Some(TEAM.to_string()));
    // Nothing is sent from a test.
    outbox().flushing = true;
    crate::team_activity::record("profile.update", "journal-shop", Some("Shop 1"), fields);
    assert_eq!(
      noted("journal-shop"),
      vec![json!({
        "action": "profile.update",
        "targetType": "profile",
        "targetId": "journal-shop",
        "targetName": "Shop 1",
        "detail": { "fields": ["proxy"] },
      })]
    );

    serve(None);
    assert!(noted("journal-shop").is_empty());
  }

  #[test]
  fn an_answer_says_whether_to_send_again() {
    assert_eq!(outcome_of(200), Outcome::Taken);
    assert_eq!(outcome_of(404), Outcome::Unsupported);
    for status in [400, 401, 403] {
      assert_eq!(outcome_of(status), Outcome::Refused, "{status}");
    }
    for status in [408, 500, 502] {
      assert_eq!(outcome_of(status), Outcome::Retry, "{status}");
    }
    assert_eq!(outcome_of(429), Outcome::Wait);
  }

  #[test]
  fn the_journal_is_asked_with_the_filters_that_are_set() {
    let filter = ActivityFilter {
      actor_user_id: Some("api:k 1".into()),
      target_type: Some("profile".into()),
      since: Some("2026-12-01T10:00:00Z".into()),
      action: Some(String::new()),
    };
    assert_eq!(
      activity_path(Some("42"), Some(50), &filter),
      "/v1/activity?cursor=42&limit=50&actor=api%3Ak%201&targetType=profile&since=2026-12-01T10%3A00%3A00Z"
    );
    assert_eq!(
      activity_path(None, None, &ActivityFilter::default()),
      "/v1/activity?"
    );
  }
}
