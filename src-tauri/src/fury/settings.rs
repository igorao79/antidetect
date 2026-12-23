//! Settings of Chromium's own that Owl makes for a Fury profile (fork).
//!
//! They are written before a launch where Chromium keeps them, rather than
//! passed as launch switches: a page sees what it sees of anyone who chose
//! them, and the person's exceptions for single sites still count.

use super::{lookups, traffic, FuryConfig};
use serde_json::{json, Map, Value};
use std::path::Path;
use std::time::SystemTime;

/// Settings of the whole browser.
pub const LOCAL_STATE: &str = "Local State";
/// Settings of the browser's one profile.
pub const PREFERENCES: &str = "Default/Preferences";

/// Where Owl notes which settings it made, so that one no longer wanted takes
/// back Owl's value and never one the person chose in the browser. The files
/// sync with the profile, and the note with them.
const OWN: &str = "owl_settings";

/// One of Chromium's settings: where it is kept and what Owl sets it to.
pub struct Setting {
  pub file: &'static str,
  pub parents: &'static [&'static str],
  pub key: &'static str,
  /// Off, the setting is the person's, or Chromium's default.
  pub on: bool,
  pub value: Value,
}

fn get<'a>(document: &'a Map<String, Value>, parents: &[&str], key: &str) -> Option<&'a Value> {
  parents
    .iter()
    .try_fold(document, |at, parent| at.get(*parent)?.as_object())?
    .get(key)
}

/// The object `path` leads to, made where it is missing.
fn object_at<'a>(
  document: &'a mut Map<String, Value>,
  path: &[&str],
) -> Result<&'a mut Map<String, Value>, String> {
  path.iter().try_fold(document, |at, key| {
    at.entry(*key)
      .or_insert_with(|| json!({}))
      .as_object_mut()
      .ok_or_else(|| format!("{key} is not an object"))
  })
}

/// `document` with the settings in place, or None when they already are.
fn with_settings(
  document: &Map<String, Value>,
  settings: &[&Setting],
) -> Result<Option<Map<String, Value>>, String> {
  let mut next = document.clone();
  for Setting {
    parents,
    key,
    on,
    value,
    ..
  } in settings
  {
    let is_set = get(document, parents, key) == Some(value);
    let ours = get(document, &[OWN], key).is_some();
    if *on && !is_set {
      object_at(&mut next, parents)?.insert(key.to_string(), value.clone());
      object_at(&mut next, &[OWN])?.insert(key.to_string(), json!(true));
    } else if !*on && ours {
      if is_set {
        object_at(&mut next, parents)?.remove(*key);
      }
      object_at(&mut next, &[OWN])?.remove(*key);
    }
  }
  Ok((next != *document).then_some(next))
}

fn write_into(user_data_dir: &Path, name: &str, settings: &[&Setting]) -> Result<(), String> {
  let file = user_data_dir.join(name);
  let document = match std::fs::read(&file) {
    Ok(raw) => match serde_json::from_slice(&raw) {
      Ok(document) => document,
      Err(_) if !settings.iter().any(|setting| setting.on) => return Ok(()),
      Err(e) => {
        // What Chromium does with a broken file when it starts: it keeps the
        // file under this name and begins with a new one.
        log::warn!("Broken Fury settings set aside file=\"{name}\" err=\"{e}\"");
        std::fs::rename(&file, file.with_extension("bad"))
          .map_err(|e| format!("{name} not set aside: {e}"))?;
        Map::new()
      }
    },
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Map::new(),
    Err(e) => return Err(format!("{name} not read: {e}")),
  };
  let Some(next) = with_settings(&document, settings)? else {
    return Ok(());
  };
  let json = serde_json::to_vec(&next).map_err(|e| e.to_string())?;
  crate::camoufox::write_atomically(&file, json).map_err(|e| format!("{name} not written: {e}"))
}

fn write_all(user_data_dir: &Path, settings: &[Setting]) -> Result<(), String> {
  [LOCAL_STATE, PREFERENCES].into_iter().try_for_each(|name| {
    let of_file: Vec<_> = settings.iter().filter(|s| s.file == name).collect();
    write_into(user_data_dir, name, &of_file)
  })
}

/// Write everything a launch of this profile sets. An error is a coded one,
/// and the browser must not start then: it would look names up past the proxy,
/// or load pictures the person switched off.
pub fn write(user_data_dir: &Path, config: &FuryConfig) -> Result<(), String> {
  let mut settings = lookups::settings();
  settings.extend(traffic::settings(user_data_dir, config, SystemTime::now()));
  write_all(user_data_dir, &settings).map_err(|e| {
    log::error!("Fury settings not written err=\"{e}\"");
    crate::backend_error_with_detail("PROFILE_SETTINGS_NOT_WRITTEN", e)
  })
}

#[cfg(test)]
pub(super) mod tests {
  use super::*;

  pub fn read(dir: &Path, name: &str) -> Value {
    serde_json::from_slice(&std::fs::read(dir.join(name)).unwrap()).unwrap()
  }

  fn setting(on: bool) -> Setting {
    Setting {
      file: PREFERENCES,
      parents: &["net"],
      key: "prediction",
      on,
      value: json!(2),
    }
  }

  fn profile_with(preferences: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("Default")).unwrap();
    std::fs::write(dir.path().join(PREFERENCES), preferences).unwrap();
    dir
  }

  #[test]
  fn a_setting_no_longer_wanted_takes_back_its_own_value_and_nothing_else() {
    let stored = json!({ "net": { "other": 1 }, "profile": { "name": "Person" } });
    let dir = profile_with(&stored.to_string());
    write_all(dir.path(), &[setting(true)]).unwrap();
    let on = read(dir.path(), PREFERENCES);
    assert_eq!(on["net"], json!({ "other": 1, "prediction": 2 }));
    assert_eq!(on["profile"], stored["profile"]);

    write_all(dir.path(), &[setting(false)]).unwrap();
    let off = read(dir.path(), PREFERENCES);
    assert_eq!(off["net"], stored["net"]);
    assert_eq!(off["profile"], stored["profile"]);
  }

  #[test]
  fn what_the_person_chose_in_the_browser_stays_theirs() {
    // The same value, chosen before Owl wanted it.
    let own = json!({ "net": { "prediction": 2 } });
    let dir = profile_with(&own.to_string());
    write_all(dir.path(), &[setting(true)]).unwrap();
    write_all(dir.path(), &[setting(false)]).unwrap();
    assert_eq!(read(dir.path(), PREFERENCES), own);

    // Another one, chosen after Owl had set its own.
    let changed = json!({ "net": { "prediction": 1 }, OWN: { "prediction": true } });
    let dir = profile_with(&changed.to_string());
    write_all(dir.path(), &[setting(false)]).unwrap();
    assert_eq!(read(dir.path(), PREFERENCES)["net"], changed["net"]);
  }

  #[test]
  fn a_broken_file_is_set_aside_only_when_there_is_something_to_write() {
    let dir = profile_with("{half a file");
    write_all(dir.path(), &[setting(false)]).unwrap();
    let file = dir.path().join(PREFERENCES);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{half a file");

    write_all(dir.path(), &[setting(true)]).unwrap();
    assert_eq!(read(dir.path(), PREFERENCES)["net"]["prediction"], 2);
    let kept = std::fs::read_to_string(file.with_extension("bad")).unwrap();
    assert_eq!(kept, "{half a file");
  }

  #[test]
  fn a_profile_whose_settings_cannot_be_written_is_refused() {
    // A folder in the file's place fails the write on every system.
    for name in [LOCAL_STATE, PREFERENCES] {
      let dir = tempfile::tempdir().unwrap();
      std::fs::create_dir_all(dir.path().join(name)).unwrap();
      let config = FuryConfig {
        block_images: Some(true),
        ..Default::default()
      };
      let error = write(dir.path(), &config).unwrap_err();
      let error: Value = serde_json::from_str(&error).unwrap();
      assert_eq!(error["code"], "PROFILE_SETTINGS_NOT_WRITTEN", "{name}");
    }
  }
}
