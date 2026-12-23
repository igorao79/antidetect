//! Cookie files for many profiles at once (fork).
//!
//! A person moving from another browser has one cookie file per profile.
//! `match_cookie_files` finds the profile each belongs to and says what is
//! inside, writing nothing; `import_cookie_files` writes the files the person
//! confirmed, one after another, and reports each. Writing is
//! `CookieManager::import_paste_after`, the same path a paste takes, so locks,
//! leases and running or sealed profiles are treated alike.

mod matching;
mod reading;

use crate::cookie_manager::{CookieManager, CookiePasteImportResult, CookieWriteMode};
use crate::profile::{BrowserProfile, ProfileManager};
use matching::{match_labels, NameMatch, ProfileIndex, ProfileName, Unresolved};
use reading::{one_of_each, read_file, FileIssue, Source};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::sync::Mutex;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

const MAX_FILES: usize = 500;
const MEGABYTE: usize = 1024 * 1024;
const MAX_FILE_BYTES: usize = 8 * MEGABYTE;
const MAX_TOTAL_BYTES: usize = 64 * MEGABYTE;

const PROGRESS_EVENT: &str = "cookie-files-progress";

/// Engines whose cookie store Owl can write.
const WRITABLE_ENGINES: [&str; 3] = ["camoufox", "fury", "wayfern"];

#[derive(Debug, Clone, Deserialize)]
pub struct CookieFile {
  name: String,
  content: String,
  /// The rows of this file already imported. They are neither matched again
  /// nor count as files of their profiles.
  #[serde(default)]
  imported: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CookieFileItem {
  name: String,
  content: String,
  profile_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MatchedBy {
  Id,
  Name,
  Content,
}

/// One row of the matching table: a file, or one profile's part of a file that
/// holds several.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CookieFileMatch {
  /// Which of the files sent this row is from.
  file: usize,
  name: String,
  /// What to import when that is not the file as it is.
  content: Option<String>,
  profile_id: Option<String>,
  matched_by: Option<MatchedBy>,
  /// The names only start the same way; the person should look.
  approximate: bool,
  unresolved: Option<Unresolved>,
  candidates: Vec<String>,
  cookies: usize,
  expired: usize,
  sites: Vec<String>,
  /// Those of `sites` that only expired cookies are for.
  expired_sites: Vec<String>,
  issues: Vec<FileIssue>,
  blocked_by: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CookieFileOutcome {
  name: String,
  profile_id: String,
  result: Option<CookiePasteImportResult>,
  error: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize)]
struct Progress {
  done: usize,
  total: usize,
}

/// The import under way, if any. Two at once would fight over the profiles.
static RUN: Mutex<Option<CancellationToken>> = Mutex::new(None);

/// Holds the only import slot and frees it when dropped.
struct RunSlot {
  cancel: CancellationToken,
}

impl RunSlot {
  fn take() -> Result<Self, String> {
    let mut run = RUN.lock().unwrap();
    if run.is_some() {
      return Err(crate::backend_error("COOKIE_FILES_BUSY"));
    }
    let cancel = CancellationToken::new();
    *run = Some(cancel.clone());
    Ok(Self { cancel })
  }
}

impl Drop for RunSlot {
  fn drop(&mut self) {
    *RUN.lock().unwrap() = None;
  }
}

fn too_many_files() -> String {
  serde_json::json!({
    "code": "COOKIE_FILES_TOO_MANY",
    "params": { "max": MAX_FILES.to_string() }
  })
  .to_string()
}

fn too_large(code: &str, max_bytes: usize) -> String {
  serde_json::json!({
    "code": code,
    "params": { "max": (max_bytes / MEGABYTE).to_string() }
  })
  .to_string()
}

fn check_limits(sizes: impl Iterator<Item = usize>) -> Result<(), String> {
  let sizes: Vec<usize> = sizes.collect();
  if sizes.len() > MAX_FILES {
    return Err(too_many_files());
  }
  if sizes.iter().any(|size| *size > MAX_FILE_BYTES) {
    return Err(too_large("COOKIE_FILES_FILE_TOO_LARGE", MAX_FILE_BYTES));
  }
  if sizes.iter().sum::<usize>() > MAX_TOTAL_BYTES {
    return Err(too_large("COOKIE_FILES_TOO_LARGE", MAX_TOTAL_BYTES));
  }
  Ok(())
}

/// Why this profile takes no cookies whatever it is doing right now.
fn profile_blocker(profile: &BrowserProfile) -> Option<String> {
  if !WRITABLE_ENGINES.contains(&profile.browser.as_str()) {
    return Some(crate::backend_error("COOKIE_FILES_ENGINE_UNSUPPORTED"));
  }
  if profile.ephemeral {
    return Some(crate::backend_error("COOKIE_FILES_PROFILE_KEEPS_NOTHING"));
  }
  if profile.bulk_locked {
    return Some(crate::backend_error("PROFILE_BULK_LOCKED"));
  }
  None
}

/// Why this profile takes no cookies right now. Asking whether a browser runs
/// looks through the whole process table, so only a profile with a recorded
/// process is asked; the import itself checks every one again.
async fn blocked_by(app_handle: &tauri::AppHandle, profile: &BrowserProfile) -> Option<String> {
  if let Some(blocker) = profile_blocker(profile) {
    return Some(blocker);
  }
  if profile.process_id.is_some() {
    return CookieManager::paste_blocker(app_handle, profile).await;
  }
  CookieManager::stopped_paste_blocker(profile)
}

fn stored_profiles() -> Result<Vec<BrowserProfile>, String> {
  ProfileManager::instance()
    .list_profiles()
    .map_err(|e| crate::backend_error_with_detail("INTERNAL_ERROR", e))
}

fn to_row(source: Source, found: NameMatch, blocked_by: Option<String>) -> CookieFileMatch {
  let by_name = if source.is_part {
    MatchedBy::Content
  } else {
    MatchedBy::Name
  };
  let approximate = matches!(found, NameMatch::SimilarName(_));
  let (profile_id, matched_by, unresolved, candidates) = match found {
    NameMatch::Id(id) => (Some(id), Some(MatchedBy::Id), None, Vec::new()),
    NameMatch::Name(id) | NameMatch::SimilarName(id) => (Some(id), Some(by_name), None, Vec::new()),
    NameMatch::None { reason, candidates } => (None, None, Some(reason), candidates),
  };
  CookieFileMatch {
    file: source.file,
    name: source.name,
    content: source.content,
    profile_id,
    matched_by,
    approximate,
    unresolved,
    candidates,
    cookies: source.cookies,
    expired: source.expired,
    sites: source.sites,
    expired_sites: source.expired_sites,
    issues: source.issues,
    blocked_by,
  }
}

fn read_and_match(
  files: Vec<CookieFile>,
  names: &[ProfileName],
  scope: Option<&HashSet<String>>,
) -> (Vec<Source>, Vec<NameMatch>) {
  let index = ProfileIndex::new(names);
  let sources: Vec<Source> = files
    .into_iter()
    .enumerate()
    .flat_map(|(at, file)| read_file(at, file, |name| index.has(name)))
    .collect();
  let labels: Vec<&str> = sources.iter().map(|source| source.label.as_str()).collect();
  let matches = match_labels(&labels, &index, scope);
  (sources, matches)
}

/// What is in each file and which profile it belongs to. Writes nothing.
/// `profile_ids` are the profiles the import is for; `null` means all.
#[tauri::command]
pub async fn match_cookie_files(
  app_handle: tauri::AppHandle,
  files: Vec<CookieFile>,
  profile_ids: Option<Vec<String>>,
) -> Result<Vec<CookieFileMatch>, String> {
  check_limits(files.iter().map(|file| file.content.len()))?;
  let profiles = stored_profiles()?;
  let by_id: HashMap<String, &BrowserProfile> = profiles
    .iter()
    .map(|profile| (profile.id.to_string(), profile))
    .collect();
  let names: Vec<ProfileName> = profiles
    .iter()
    .map(|profile| ProfileName {
      id: profile.id.to_string(),
      name: profile.name.clone(),
    })
    .collect();
  let scope: Option<HashSet<String>> = profile_ids.map(|ids| ids.into_iter().collect());
  let (sources, matches) =
    tokio::task::spawn_blocking(move || read_and_match(files, &names, scope.as_ref()))
      .await
      .map_err(|e| crate::backend_error_with_detail("INTERNAL_ERROR", e))?;
  if sources.len() > MAX_FILES {
    return Err(too_many_files());
  }

  let mut rows = Vec::with_capacity(sources.len());
  for (source, found) in sources.into_iter().zip(matches) {
    let blocker = match found.profile_id().and_then(|id| by_id.get(id)) {
      Some(profile) => blocked_by(&app_handle, profile).await,
      None => None,
    };
    rows.push(to_row(source, found, blocker));
  }
  Ok(rows)
}

/// Write the items one after another. A failed one is reported and the next
/// goes on; a cancelled run leaves the rest untouched and says so.
async fn write_each<F, Fut>(
  items: Vec<CookieFileItem>,
  cancel: &CancellationToken,
  write: F,
  on_progress: impl Fn(Progress),
) -> Vec<CookieFileOutcome>
where
  F: Fn(String, String) -> Fut,
  Fut: Future<Output = Result<CookiePasteImportResult, String>>,
{
  let total = items.len();
  let mut outcomes = Vec::with_capacity(total);
  for item in items {
    let written = if cancel.is_cancelled() {
      Err(crate::backend_error("COOKIE_FILES_CANCELLED"))
    } else {
      write(item.profile_id.clone(), item.content).await
    };
    let (result, error) = match written {
      Ok(result) => (Some(result), None),
      Err(error) => (None, Some(error)),
    };
    outcomes.push(CookieFileOutcome {
      name: item.name,
      profile_id: item.profile_id,
      result,
      error,
    });
    on_progress(Progress {
      done: outcomes.len(),
      total,
    });
  }
  outcomes
}

async fn write_one(
  app_handle: &tauri::AppHandle,
  profile_id: &str,
  content: &str,
  mode: CookieWriteMode,
  include_expired: bool,
  cleared: &mut BTreeSet<String>,
) -> Result<CookiePasteImportResult, String> {
  let result = CookieManager::import_paste_after(
    app_handle,
    profile_id,
    content,
    None,
    mode,
    include_expired,
    cleared,
  )
  .await?;
  Ok(CookiePasteImportResult {
    issues: one_of_each(result.issues)
      .into_iter()
      .map(|found| found.issue)
      .collect(),
    ..result
  })
}

/// Write each file's cookies into the profile chosen for it, in order. Of
/// several files for one profile a later one is written over the earlier: in
/// replace mode too, where a site is cleared only for the first that has it.
#[tauri::command]
pub async fn import_cookie_files(
  app_handle: tauri::AppHandle,
  items: Vec<CookieFileItem>,
  mode: CookieWriteMode,
  include_expired: bool,
) -> Result<Vec<CookieFileOutcome>, String> {
  check_limits(items.iter().map(|item| item.content.len()))?;
  let slot = RunSlot::take()?;
  let blockers: HashMap<String, String> = stored_profiles()?
    .iter()
    .filter_map(|profile| Some((profile.id.to_string(), profile_blocker(profile)?)))
    .collect();
  let cleared: tokio::sync::Mutex<HashMap<String, BTreeSet<String>>> = Default::default();
  let cleared = &cleared;
  let started = Instant::now();
  let outcomes = write_each(
    items,
    &slot.cancel,
    |profile_id, content| {
      let blocker = blockers.get(&profile_id).cloned();
      let app_handle = app_handle.clone();
      async move {
        if let Some(blocker) = blocker {
          return Err(blocker);
        }
        let mut cleared = cleared.lock().await;
        let hosts = cleared.entry(profile_id.clone()).or_default();
        write_one(
          &app_handle,
          &profile_id,
          &content,
          mode,
          include_expired,
          hosts,
        )
        .await
      }
    },
    |progress| {
      let _ = crate::events::emit(PROGRESS_EVENT, progress);
    },
  )
  .await;
  let imported = outcomes.iter().filter(|o| o.error.is_none()).count();
  log::info!(
    "Cookie files imported files={} imported={imported} cancelled={} elapsed_ms={}",
    outcomes.len(),
    slot.cancel.is_cancelled(),
    started.elapsed().as_millis()
  );
  Ok(outcomes)
}

/// Stop after the profile being written; the files left are reported as not
/// imported. False when no import runs, which is also so while one just asked
/// for is still taking its files in: the window asks again then.
#[tauri::command]
pub fn cancel_import_cookie_files() -> bool {
  let run = RUN.lock().unwrap();
  if let Some(cancel) = run.as_ref() {
    cancel.cancel();
  }
  run.is_some()
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::Value;
  use std::cell::RefCell;

  const SHOP: &str = r#"[{"name":"sid","value":"a","domain":".shop.com","path":"/"}]"#;

  fn file(name: &str, content: &str) -> CookieFile {
    CookieFile {
      name: name.to_string(),
      content: content.to_string(),
      imported: Vec::new(),
    }
  }

  fn source(name: &str, content: &str) -> Source {
    read_file(0, file(name, content), |name| name == "Shop").remove(0)
  }

  fn item(name: &str, profile_id: &str) -> CookieFileItem {
    CookieFileItem {
      name: name.to_string(),
      content: SHOP.to_string(),
      profile_id: profile_id.to_string(),
    }
  }

  fn written() -> CookiePasteImportResult {
    CookiePasteImportResult {
      added: 1,
      overwritten: 0,
      deleted: 0,
      skipped: 0,
      issues: Vec::new(),
    }
  }

  fn code_of(error: &str) -> String {
    serde_json::from_str::<Value>(error).unwrap()["code"]
      .as_str()
      .unwrap()
      .to_string()
  }

  #[test]
  fn limits_name_what_is_over() {
    assert!(check_limits([MAX_FILE_BYTES; 8].into_iter()).is_ok());
    let many = check_limits(vec![1; MAX_FILES + 1].into_iter()).unwrap_err();
    assert_eq!(code_of(&many), "COOKIE_FILES_TOO_MANY");
    let large = check_limits([MAX_FILE_BYTES + 1].into_iter()).unwrap_err();
    assert_eq!(code_of(&large), "COOKIE_FILES_FILE_TOO_LARGE");
    let total = check_limits([MAX_FILE_BYTES; 9].into_iter()).unwrap_err();
    assert_eq!(code_of(&total), "COOKIE_FILES_TOO_LARGE");
    assert!(total.contains("\"64\""), "{total}");
  }

  #[test]
  fn a_row_says_how_its_profile_was_found() {
    let whole = || source("Shop.txt", SHOP);
    let part = || source("a.json", &format!(r#"{{"Shop":{SHOP}}}"#));
    let id = || "p1".to_string();
    let cookies = |row: &CookieFileMatch| -> Value {
      serde_json::from_str(row.content.as_deref().unwrap()).unwrap()
    };
    let shop: Value = serde_json::from_str(SHOP).unwrap();

    let by_name = to_row(whole(), NameMatch::Name(id()), None);
    assert_eq!(by_name.matched_by, Some(MatchedBy::Name));
    assert!(!by_name.approximate);
    let similar = to_row(whole(), NameMatch::SimilarName(id()), None);
    assert_eq!(similar.matched_by, Some(MatchedBy::Name));
    assert!(similar.approximate);
    let by_content = to_row(part(), NameMatch::Name(id()), None);
    assert_eq!(by_content.matched_by, Some(MatchedBy::Content));
    assert_eq!(cookies(&by_content), shop);
    let by_id = to_row(part(), NameMatch::Id(id()), None);
    assert_eq!(by_id.matched_by, Some(MatchedBy::Id));
    let wrapped = source("Shop.json", &format!(r#"{{"data":{SHOP}}}"#));
    let wrapped = to_row(wrapped, NameMatch::Name(id()), None);
    assert_eq!(wrapped.matched_by, Some(MatchedBy::Name));
    assert_eq!(cookies(&wrapped), shop);

    let open = to_row(
      whole(),
      NameMatch::None {
        reason: Unresolved::SeveralProfiles,
        candidates: vec![id()],
      },
      None,
    );
    let wire = serde_json::to_value(&open).unwrap();
    assert_eq!(wire["profileId"], Value::Null);
    assert_eq!(wire["matchedBy"], Value::Null);
    assert_eq!(wire["unresolved"], "severalProfiles");
    assert_eq!(wire["candidates"], serde_json::json!(["p1"]));
  }

  fn shop_and_bank() -> Vec<ProfileName> {
    ["Shop", "Bank"]
      .map(|name| ProfileName {
        id: name.to_lowercase(),
        name: name.to_string(),
      })
      .into()
  }

  #[test]
  fn an_imported_part_no_longer_counts_as_a_file_of_its_profile() {
    let split = file("all.json", &format!(r#"{{"Shop":{SHOP},"Bank":{SHOP}}}"#));
    let found = |split: CookieFile| {
      let files = vec![split, file("Shop.txt", SHOP)];
      read_and_match(files, &shop_and_bank(), None).1
    };
    let several = NameMatch::None {
      reason: Unresolved::SeveralFiles,
      candidates: vec!["shop".to_string()],
    };
    assert_eq!(found(split.clone())[2], several);
    let split = CookieFile {
      imported: vec!["all.json › Shop".to_string()],
      ..split
    };
    assert_eq!(
      found(split),
      [
        NameMatch::Name("bank".to_string()),
        NameMatch::Name("shop".to_string()),
      ]
    );
  }

  #[test]
  fn a_file_keyed_by_site_is_matched_by_its_own_name() {
    let content = format!(r#"{{"bank.com":{SHOP},"shop.com":{SHOP}}}"#);
    let files = vec![file("Shop.json", &content)];
    let (sources, matches) = read_and_match(files, &shop_and_bank(), None);
    assert_eq!(sources.len(), 1);
    assert_eq!(matches, [NameMatch::Name("shop".to_string())]);
  }

  #[tokio::test]
  async fn one_bad_file_does_not_stop_the_rest() {
    let progress = RefCell::new(Vec::new());
    let outcomes = write_each(
      vec![item("a", "p1"), item("b", "bad"), item("c", "p3")],
      &CancellationToken::new(),
      |profile_id, _| async move {
        if profile_id == "bad" {
          return Err(crate::backend_error("PROFILE_NOT_FOUND"));
        }
        Ok(written())
      },
      |at| progress.borrow_mut().push((at.done, at.total)),
    )
    .await;

    let failed: Vec<bool> = outcomes.iter().map(|o| o.error.is_some()).collect();
    assert_eq!(failed, [false, true, false]);
    assert!(outcomes[1].result.is_none());
    assert_eq!(outcomes[2].profile_id, "p3");
    assert_eq!(*progress.borrow(), [(1, 3), (2, 3), (3, 3)]);
  }

  #[tokio::test]
  async fn a_cancelled_run_leaves_the_rest_untouched() {
    let cancel = CancellationToken::new();
    let writes = RefCell::new(0);
    let outcomes = write_each(
      vec![item("a", "p1"), item("b", "p2"), item("c", "p3")],
      &cancel,
      |_, _| {
        *writes.borrow_mut() += 1;
        cancel.cancel();
        async { Ok(written()) }
      },
      |_| {},
    )
    .await;

    assert_eq!(*writes.borrow(), 1);
    assert!(outcomes[0].error.is_none());
    for outcome in &outcomes[1..] {
      let error = outcome.error.as_deref().unwrap();
      assert_eq!(code_of(error), "COOKIE_FILES_CANCELLED");
    }
  }

  #[test]
  fn only_one_import_runs_at_a_time() {
    assert!(!cancel_import_cookie_files(), "nothing to stop yet");
    let first = RunSlot::take().unwrap();
    let refused = RunSlot::take().err().unwrap();
    assert_eq!(code_of(&refused), "COOKIE_FILES_BUSY");
    assert!(cancel_import_cookie_files());
    assert!(first.cancel.is_cancelled());
    drop(first);
    let next = RunSlot::take().unwrap();
    assert!(!next.cancel.is_cancelled());
  }

  #[test]
  fn a_profile_without_a_store_or_protected_from_bulk_actions_takes_no_cookies() {
    let camoufox = BrowserProfile {
      browser: "camoufox".to_string(),
      ..BrowserProfile::default()
    };
    assert_eq!(profile_blocker(&camoufox), None);
    let ephemeral = BrowserProfile {
      ephemeral: true,
      ..camoufox.clone()
    };
    assert_eq!(
      code_of(&profile_blocker(&ephemeral).unwrap()),
      "COOKIE_FILES_PROFILE_KEEPS_NOTHING"
    );
    let protected = BrowserProfile {
      bulk_locked: true,
      ..camoufox.clone()
    };
    assert_eq!(
      code_of(&profile_blocker(&protected).unwrap()),
      "PROFILE_BULK_LOCKED"
    );
    let removed = BrowserProfile {
      browser: "cloakbrowser".to_string(),
      ..camoufox
    };
    assert_eq!(
      code_of(&profile_blocker(&removed).unwrap()),
      "COOKIE_FILES_ENGINE_UNSUPPORTED"
    );
  }
}
