//! What a Fury profile does without so that it downloads less (fork).
//!
//! Chromium has no setting that holds back a silent video, or one with
//! `preload="auto"`.

use super::settings::{Setting, LOCAL_STATE, PREFERENCES};
use super::FuryConfig;
use serde_json::json;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// Where Chromium keeps the module that plays protected video. It comes with
/// the updates, and without it a page is told that such video cannot play.
const PROTECTED_VIDEO: &str = "WidevineCdm";
/// Where it keeps the certificates it trusts and the public logs it checks
/// them against, another of those updates.
const CERTIFICATES: &str = "PKIMetadata";
/// How old those lists may get before the updates run again. Chromium itself
/// stops checking certificates against the logs when their list is 70 days old.
const CERTIFICATES_KEPT: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// The versions of one of Chromium's parts the profile has. Chromium makes the
/// folder of a part before anything has arrived for it.
fn versions(user_data_dir: &Path, part: &str) -> Vec<std::path::PathBuf> {
  let Ok(entries) = std::fs::read_dir(user_data_dir.join(part)) else {
    return Vec::new();
  };
  entries
    .flatten()
    .map(|entry| entry.path())
    .filter(|version| version.join("manifest.json").is_file())
    .collect()
}

/// A field of a protocol buffers message.
enum Field<'a> {
  Number(u64),
  Bytes(&'a [u8]),
}

fn take_number(message: &mut &[u8]) -> Option<u64> {
  let mut number = 0;
  for shift in (0..64_u32).step_by(7) {
    let (byte, rest) = message.split_first()?;
    *message = rest;
    number |= u64::from(byte & 0x7f) << shift;
    if byte & 0x80 == 0 {
      return Some(number);
    }
  }
  None
}

fn field(mut message: &[u8], wanted: u64) -> Option<Field<'_>> {
  while !message.is_empty() {
    let tag = take_number(&mut message)?;
    let value = match tag & 7 {
      0 => Field::Number(take_number(&mut message)?),
      2 => {
        let length = usize::try_from(take_number(&mut message)?).ok()?;
        if length > message.len() {
          return None;
        }
        let (bytes, rest) = message.split_at(length);
        message = rest;
        Field::Bytes(bytes)
      }
      _ => return None,
    };
    if tag >> 3 == wanted {
      return Some(value);
    }
  }
  None
}

/// The date a list of certificate logs carries for this very question
/// (`CTConfig.log_list.timestamp.seconds`). A clone, a restored copy and
/// another device have it too, where a file's own time starts again.
fn dated(ct_config: &[u8]) -> Option<SystemTime> {
  let Field::Bytes(log_list) = field(ct_config, 2)? else {
    return None;
  };
  let Field::Bytes(timestamp) = field(log_list, 3)? else {
    return None;
  };
  let Field::Number(seconds) = field(timestamp, 1)? else {
    return None;
  };
  SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
}

/// Whether the profile has what it needs of the updates, and recent enough to
/// do without the next ones for now.
fn may_hold_updates(user_data_dir: &Path, now: SystemTime) -> bool {
  let certificates = versions(user_data_dir, CERTIFICATES)
    .iter()
    .filter_map(|version| std::fs::read(version.join("ct_config.pb")).ok())
    .filter_map(|ct_config| dated(&ct_config))
    .max();
  let recent = certificates.is_some_and(|date| {
    now
      .duration_since(date)
      .is_ok_and(|age| age < CERTIFICATES_KEPT)
  });
  recent && !versions(user_data_dir, PROTECTED_VIDEO).is_empty()
}

pub fn settings(user_data_dir: &Path, config: &FuryConfig, now: SystemTime) -> Vec<Setting> {
  let save_traffic = config.save_traffic.unwrap_or(false);
  vec![
    // The `ComponentUpdatesEnabled` policy: the parts Chromium fetches for
    // itself (some 38 MB for a new profile) stay as they are, except a few,
    // the list of revoked certificates among them. The switch
    // `--disable-component-update` would also stop it from using what it has.
    Setting {
      file: LOCAL_STATE,
      parents: &["component_updates"],
      key: "component_updates_enabled",
      on: save_traffic && may_hold_updates(user_data_dir, now),
      value: json!(false),
    },
    // Settings, Performance, "Preload pages" off.
    Setting {
      file: PREFERENCES,
      parents: &["net"],
      key: "network_prediction_options",
      on: save_traffic,
      value: json!(2),
    },
    // Settings, Site settings, Images, "Don't allow sites to show images".
    Setting {
      file: PREFERENCES,
      parents: &["profile", "default_content_setting_values"],
      key: "images",
      on: config.block_images.unwrap_or(false),
      value: json!(2),
    },
  ]
}

#[cfg(test)]
mod tests {
  use super::super::settings::{tests::read, write};
  use super::*;

  const DAY: Duration = Duration::from_secs(24 * 60 * 60);
  /// 1 December 2026.
  const LIST_DATE: u64 = 1_796_083_200;

  fn list_date() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(LIST_DATE)
  }

  /// `CTConfig { log_list { list_version_major: 90, timestamp { seconds } } }`
  fn ct_config(mut seconds: u64) -> Vec<u8> {
    let mut timestamp = vec![0x08];
    while seconds > 0x7f {
      timestamp.push((seconds & 0x7f) as u8 | 0x80);
      seconds >>= 7;
    }
    timestamp.push(seconds as u8);
    let mut log_list = vec![0x08, 90, 0x1a, timestamp.len() as u8];
    log_list.extend(timestamp);
    let mut config = vec![0x12, log_list.len() as u8];
    config.extend(log_list);
    config
  }

  fn arrives(dir: &Path, part: &str, version: &str) -> std::path::PathBuf {
    let folder = dir.join(part).join(version);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("manifest.json"), "{}").unwrap();
    folder
  }

  fn certificates_arrive(dir: &Path, version: &str, seconds: u64) {
    let folder = arrives(dir, CERTIFICATES, version);
    std::fs::write(folder.join("ct_config.pb"), ct_config(seconds)).unwrap();
  }

  #[test]
  fn updates_run_until_protected_video_and_the_certificate_lists_are_there() {
    let dir = tempfile::tempdir().unwrap();
    let now = list_date() + DAY;
    let held = || may_hold_updates(dir.path(), now);
    // Chromium makes both folders at the first start.
    std::fs::create_dir(dir.path().join(PROTECTED_VIDEO)).unwrap();
    std::fs::create_dir(dir.path().join(CERTIFICATES)).unwrap();
    assert!(!held());
    arrives(dir.path(), PROTECTED_VIDEO, "4.10.3000.0");
    assert!(!held(), "no certificate lists yet");
    certificates_arrive(dir.path(), "1868", LIST_DATE);
    assert!(held());

    std::fs::remove_dir_all(dir.path().join(PROTECTED_VIDEO)).unwrap();
    assert!(!held(), "no protected video yet");
  }

  #[test]
  fn updates_wait_for_fourteen_days_of_the_newest_list() {
    let dir = tempfile::tempdir().unwrap();
    arrives(dir.path(), PROTECTED_VIDEO, "4.10.3000.0");
    certificates_arrive(dir.path(), "1868", LIST_DATE);
    // The files were written just now, as in a clone: only the list counts.
    assert!(may_hold_updates(dir.path(), list_date() + DAY * 13));
    assert!(!may_hold_updates(dir.path(), list_date() + DAY * 14));
    assert!(!may_hold_updates(dir.path(), list_date() - DAY));

    certificates_arrive(dir.path(), "1880", LIST_DATE + 12 * DAY.as_secs());
    assert!(may_hold_updates(dir.path(), list_date() + DAY * 14));
  }

  #[test]
  fn a_list_that_cannot_be_read_holds_nothing_back() {
    let whole = ct_config(LIST_DATE);
    assert_eq!(dated(&whole), Some(list_date()));
    for length in 0..whole.len() {
      assert_eq!(dated(&whole[..length]), None, "{length}");
    }
    assert_eq!(dated(&[0xff; 32]), None);
    assert_eq!(dated(&ct_config(u64::MAX)), None);
  }

  #[test]
  fn each_switch_sets_its_own_and_takes_it_back() {
    let dir = tempfile::tempdir().unwrap();
    let with = |save_traffic, block_images| FuryConfig {
      save_traffic: Some(save_traffic),
      block_images: Some(block_images),
      ..Default::default()
    };
    write(dir.path(), &with(false, false)).unwrap();
    assert!(!dir.path().join(PREFERENCES).exists());

    write(dir.path(), &with(false, true)).unwrap();
    let pictures = "/profile/default_content_setting_values/images";
    let pages = "/net/network_prediction_options";
    let written = read(dir.path(), PREFERENCES);
    assert_eq!(written.pointer(pictures), Some(&json!(2)));
    assert_eq!(written.pointer(pages), None);

    write(dir.path(), &with(true, false)).unwrap();
    let written = read(dir.path(), PREFERENCES);
    assert_eq!(written.pointer(pictures), None, "pictures stay");
    assert_eq!(written.pointer(pages), Some(&json!(2)));

    let updates = "/component_updates/component_updates_enabled";
    assert_eq!(read(dir.path(), LOCAL_STATE).pointer(updates), None);
    let today = SystemTime::now()
      .duration_since(SystemTime::UNIX_EPOCH)
      .unwrap()
      .as_secs();
    arrives(dir.path(), PROTECTED_VIDEO, "4.10.3000.0");
    certificates_arrive(dir.path(), "1868", today);
    write(dir.path(), &with(true, false)).unwrap();
    let written = read(dir.path(), LOCAL_STATE);
    assert_eq!(written.pointer(updates), Some(&json!(false)));

    write(dir.path(), &with(false, false)).unwrap();
    assert_eq!(read(dir.path(), LOCAL_STATE).pointer(updates), None);
    assert_eq!(read(dir.path(), PREFERENCES).pointer(pages), None);
  }
}
