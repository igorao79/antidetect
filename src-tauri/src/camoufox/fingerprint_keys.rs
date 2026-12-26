//! Which stored fingerprint entries reach Camoufox (fork).
//!
//! The engine reads its whole configuration from one document, and a stored
//! fingerprint becomes that document. A fingerprint also arrives from outside
//! (another member's shared profile, an imported archive, the local API), and
//! the engine takes settings there that have nothing to do with the machine a
//! profile poses as. So only entries that describe that machine are handed on:
//! the ones Owl generates or offers in its fingerprint editor.

use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

const KNOWN: [&str; 79] = [
  "AudioContext:maxChannelCount",
  "AudioContext:outputLatency",
  "AudioContext:sampleRate",
  "audio:seed",
  "battery:charging",
  "battery:chargingTime",
  "battery:dischargingTime",
  "battery:level",
  "canvas:aaCapOffset",
  "canvas:aaOffset",
  "canvas:seed",
  "disableTheming",
  "document.body.clientHeight",
  "document.body.clientLeft",
  "document.body.clientTop",
  "document.body.clientWidth",
  "fonts",
  "fonts:spacing_seed",
  "geolocation:accuracy",
  "geolocation:latitude",
  "geolocation:longitude",
  "headers.Accept-Encoding",
  "locale:all",
  "locale:language",
  "locale:region",
  "locale:script",
  "mediaDevices:enabled",
  "mediaDevices:micros",
  "mediaDevices:speakers",
  "mediaDevices:webcams",
  "navigator.appCodeName",
  "navigator.appName",
  "navigator.appVersion",
  "navigator.buildID",
  "navigator.cookieEnabled",
  "navigator.doNotTrack",
  "navigator.globalPrivacyControl",
  "navigator.hardwareConcurrency",
  "navigator.language",
  "navigator.languages",
  "navigator.maxTouchPoints",
  "navigator.oscpu",
  "navigator.platform",
  "navigator.product",
  "navigator.productSub",
  "navigator.userAgent",
  "screen.availHeight",
  "screen.availLeft",
  "screen.availTop",
  "screen.availWidth",
  "screen.colorDepth",
  "screen.height",
  "screen.pageXOffset",
  "screen.pageYOffset",
  "screen.pixelDepth",
  "screen.width",
  "showcursor",
  "timezone",
  "voices",
  "webGl2:contextAttributes",
  "webGl2:parameters",
  "webGl2:shaderPrecisionFormats",
  "webGl2:supportedExtensions",
  "webGl2Enabled",
  "webGl:contextAttributes",
  "webGl:parameters",
  "webGl:renderer",
  "webGl:shaderPrecisionFormats",
  "webGl:supportedExtensions",
  "webGl:vendor",
  "webrtc:ipv4",
  "webrtc:ipv6",
  "window.devicePixelRatio",
  "window.innerHeight",
  "window.innerWidth",
  "window.outerHeight",
  "window.outerWidth",
  "window.screenX",
  "window.screenY",
];

/// `fingerprint` without the entries Owl does not know. `window.history.length`
/// of an old fingerprint is among those: Camoufox clamps the tab's history to
/// it, which disables the back and forward buttons (see `config.rs`).
fn known_only(fingerprint: HashMap<String, Value>) -> HashMap<String, Value> {
  let (known, unknown): (HashMap<_, _>, HashMap<_, _>) = fingerprint
    .into_iter()
    .partition(|(key, _)| KNOWN.contains(&key.as_str()));
  if !unknown.is_empty() {
    log::warn!(
      "Fingerprint entries left out of the launch count={}",
      unknown.len()
    );
  }
  known
}

/// Stored settings travel between builds. Keep legacy settings on disk, but
/// omit keys the installed engine explicitly marks as removed. Older builds
/// without a property list still get the same allowlisted settings as before.
pub fn for_launch(
  stored: HashMap<String, Value>,
  executable: &Path,
  profile_id: &str,
) -> HashMap<String, Value> {
  let mut device = known_only(stored);
  super::config::ensure_noise_seeds(&mut device, profile_id);
  let properties = super::resources_dir(executable)
    .and_then(|dir| std::fs::read(dir.join("properties.json")).ok())
    .and_then(|bytes| serde_json::from_slice::<Vec<Value>>(&bytes).ok());
  if let Some(properties) = properties {
    for entry in properties {
      if entry["removed"].as_str().is_some_and(|v| !v.is_empty()) {
        if let Some(key) = entry["property"].as_str() {
          device.remove(key);
        }
      }
    }
  }
  device
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::camoufox::CamoufoxConfigBuilder;
  use serde_json::json;

  #[test]
  fn a_build_can_retire_stored_and_derived_keys_but_cannot_expand_the_allowlist() {
    let dir = tempfile::tempdir().unwrap();
    let (executable, resources) = crate::camoufox::test_build(dir.path());
    let stored = HashMap::from([
      ("audio:seed".to_string(), json!(7)),
      ("fonts:spacing_seed".to_string(), json!(9)),
      ("navigator.platform".to_string(), json!("Win32")),
      ("addons".to_string(), json!(["/somewhere"])),
    ]);
    let legacy = for_launch(stored.clone(), &executable, "a");
    assert_eq!(legacy["audio:seed"], 7);
    assert!(legacy.contains_key("canvas:seed"));
    assert!(!legacy.contains_key("addons"));

    std::fs::write(
      resources.join("properties.json"),
      r#"[
        {"property":"audio:seed","removed":"158.0-beta.41"},
        {"property":"canvas:seed","removed":"156.0.1-beta.32"},
        {"property":"fonts:spacing_seed","removed":"156.0.1-beta.32"},
        {"property":"addons"}
      ]"#,
    )
    .unwrap();
    assert_eq!(
      for_launch(stored, &executable, "a"),
      HashMap::from([("navigator.platform".to_string(), json!("Win32"))])
    );
  }

  #[test]
  fn everything_owl_generates_reaches_the_engine() {
    for os in ["windows", "macos", "linux"] {
      for version in [135, 159] {
        for _ in 0..20 {
          let mut generated = CamoufoxConfigBuilder::new()
            .operating_system(os)
            .ff_version(version)
            .build()
            .unwrap()
            .fingerprint_config;
          crate::camoufox::geolocation::apply_exit_ip(&mut generated, "203.0.113.7", false);
          assert_eq!(known_only(generated.clone()), generated, "{os} {version}");
        }
      }
    }
  }

  #[test]
  fn settings_of_the_engine_itself_are_left_out() {
    let stored = HashMap::from([
      ("navigator.platform".to_string(), json!("Win32")),
      ("addons".to_string(), json!(["/somewhere"])),
      ("certificatePaths".to_string(), json!(["/somewhere"])),
      ("allowMainWorld".to_string(), json!(true)),
      ("debug".to_string(), json!(true)),
      ("window.history.length".to_string(), json!(5)),
    ]);
    assert_eq!(
      known_only(stored),
      HashMap::from([("navigator.platform".to_string(), json!("Win32"))])
    );
  }

  #[test]
  fn the_list_names_every_entry_once() {
    let mut names = KNOWN.to_vec();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), KNOWN.len());
  }
}
