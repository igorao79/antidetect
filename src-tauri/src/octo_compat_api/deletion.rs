//! A delete of several profiles or proxies: every id gets its own outcome.

use super::answer::envelope;
use super::normalize_id;
use axum::{
  http::StatusCode,
  response::{IntoResponse, Response},
  Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};

#[derive(Deserialize)]
pub(super) struct DeleteRequest {
  pub uuids: Vec<String>,
  /// Octo erases at once unless this is `false`. Here a delete is for good
  /// only when it says so: a script that leaves it out gets the trash.
  #[serde(default)]
  pub skip_trash_bin: bool,
}

/// What became of the ids of one delete, under Octo's names.
#[derive(Debug, Default, PartialEq, Serialize)]
pub(super) struct Deleted {
  pub deleted: usize,
  pub deleted_uuids: Vec<String>,
  /// Running, or in use by a profile.
  pub active_uuids: Vec<String>,
  /// Locked against bulk actions.
  pub protected_uuids: Vec<String>,
  pub not_found_uuids: Vec<String>,
  /// How many were left alone because of that lock.
  pub skipped: usize,
  pub failed: HashMap<String, String>,
}

impl Deleted {
  /// As Octo answers: an error only when nothing at all was deleted.
  pub fn answer(mut self) -> Response {
    self.deleted = self.deleted_uuids.len();
    self.skipped = self.protected_uuids.len();
    let refused = self.active_uuids.len() + self.protected_uuids.len() + self.failed.len();
    let lists = json!(self);
    if self.deleted > 0 || (refused == 0 && self.not_found_uuids.is_empty()) {
      return envelope(lists);
    }
    let (status, code) = if refused == 0 {
      (StatusCode::NOT_FOUND, "NOT_FOUND")
    } else {
      (StatusCode::CONFLICT, "NOTHING_DELETED")
    };
    let body = json!({
      "success": false,
      "msg": "nothing was deleted",
      "error": "nothing was deleted",
      "code": code,
      "data": lists,
      "errors": lists,
    });
    (status, Json(body)).into_response()
  }
}

/// The ids of a request once each, in order.
pub(super) fn each_once(uuids: Vec<String>) -> Vec<String> {
  let mut seen = HashSet::new();
  uuids
    .into_iter()
    .filter(|uuid| seen.insert(normalize_id(uuid)))
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_delete_fails_only_when_nothing_was_deleted() {
    let lists = |deleted: &[&str], active: &[&str], unknown: &[&str]| {
      let own = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect();
      Deleted {
        deleted_uuids: own(deleted),
        active_uuids: own(active),
        not_found_uuids: own(unknown),
        ..Default::default()
      }
      .answer()
      .status()
    };
    assert_eq!(lists(&["a"], &["b"], &["c"]), StatusCode::OK);
    assert_eq!(lists(&[], &[], &[]), StatusCode::OK);
    assert_eq!(lists(&[], &[], &["c"]), StatusCode::NOT_FOUND);
    assert_eq!(lists(&[], &["b"], &["c"]), StatusCode::CONFLICT);
  }

  #[test]
  fn an_id_named_twice_counts_once() {
    let ids = ["AB-cd", "abcd", "ef"].map(str::to_string).to_vec();
    assert_eq!(each_once(ids), ["AB-cd", "ef"]);
  }
}
