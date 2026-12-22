//! What a synced record says that this version of Owl does not know (fork).
//!
//! Records sync whole. A field added by a newer version was dropped on
//! reading, so an edit made by a colleague on an older one took the setting
//! away from the whole team. Such fields are kept as they came and written
//! back.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};

/// Goes into a record as `#[serde(flatten)]`.
pub type UnknownFields = serde_json::Map<String, serde_json::Value>;

/// Read a choice a newer version may have added to as its default instead of
/// failing the whole record, which would hide the profile.
pub fn known_or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
  D: Deserializer<'de>,
  T: DeserializeOwned + Default,
{
  let value = serde_json::Value::deserialize(deserializer)?;
  Ok(serde_json::from_value(value).unwrap_or_default())
}

#[cfg(test)]
mod tests {
  use crate::profile::types::SyncMode;
  use crate::profile::BrowserProfile;
  use serde_json::{json, Value};

  fn written_back<T: serde::de::DeserializeOwned + serde::Serialize>(record: Value) -> Value {
    let read: T = serde_json::from_value(record).unwrap();
    serde_json::to_value(read).unwrap()
  }

  #[test]
  fn a_field_of_a_newer_version_survives_every_synced_record() {
    let profile = written_back::<BrowserProfile>(json!({
      "id": "6d6e21a1-4829-4d2b-bc7f-1b25707b61e4", "name": "p", "browser": "camoufox",
      "version": "1", "of_a_newer_owl": { "deep": [1, 2] }
    }));
    assert_eq!(profile["of_a_newer_owl"], json!({ "deep": [1, 2] }));

    let proxy = written_back::<crate::proxy_manager::StoredProxy>(json!({
      "id": "x", "name": "p", "of_a_newer_owl": true,
      "proxy_settings": { "proxy_type": "http", "host": "h", "port": 1 }
    }));
    assert_eq!(proxy["of_a_newer_owl"], true);

    let group = written_back::<crate::group_manager::ProfileGroup>(json!({
      "id": "x", "name": "g", "of_a_newer_owl": 7
    }));
    assert_eq!(group["of_a_newer_owl"], 7);

    let status = written_back::<crate::profile_statuses::ProfileStatus>(json!({
      "id": "x", "name": "s", "color": "#000000", "of_a_newer_owl": "kept"
    }));
    assert_eq!(status["of_a_newer_owl"], "kept");
  }

  #[test]
  fn a_record_without_unknown_fields_gains_nothing() {
    let group = written_back::<crate::group_manager::ProfileGroup>(json!({
      "id": "x", "name": "g"
    }));
    assert!(group.get("extra").is_none());
  }

  #[test]
  fn a_mode_this_version_does_not_know_does_not_hide_the_profile() {
    let profile: BrowserProfile = serde_json::from_value(json!({
      "id": "6d6e21a1-4829-4d2b-bc7f-1b25707b61e4", "name": "p", "browser": "camoufox",
      "version": "1", "sync_mode": "Quantum", "startup_mode": "hologram"
    }))
    .unwrap();
    assert_eq!(profile.sync_mode, SyncMode::Disabled);
    assert!(profile.startup_mode.is_none());
  }
}
