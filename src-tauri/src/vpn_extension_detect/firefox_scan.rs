//! The same question for a Firefox profile (fork): which add-ons the person
//! installed could change the proxy.
//!
//! Firefox records every add-on, with the permissions it was granted, in
//! `extensions.json`, so no package has to be opened.

use std::collections::HashSet;
use std::path::Path;

use super::rules::{
  classify, manifest_str, signal_labels, signals_from_manifest, vpn_keyword_hit,
  DetectedVpnExtension,
};

/// Far above what a profile with hundreds of add-ons writes. This is parsed
/// while the person waits for the browser.
const MAX_REGISTRY_BYTES: u64 = 32 * 1024 * 1024;

/// Add what `profile_dir` has to `out`. False when its registry cannot be
/// read, so the scan is reported as incomplete rather than clean.
pub(super) fn scan_firefox_extensions(
  profile_dir: &Path,
  out: &mut Vec<DetectedVpnExtension>,
) -> bool {
  let registry = profile_dir.join("extensions.json");
  let Ok(metadata) = std::fs::metadata(&registry) else {
    // Written at the first launch.
    return true;
  };
  if metadata.len() > MAX_REGISTRY_BYTES {
    return false;
  }
  let Some(registry) = std::fs::read(&registry)
    .ok()
    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
  else {
    return false;
  };
  let Some(addons) = registry["addons"].as_array() else {
    return false;
  };
  // The profile's extension group is scanned from Owl's own store.
  let managed: HashSet<String> =
    crate::extension_manager::read_managed_extensions(&profile_dir.join("extensions"))
      .into_iter()
      .collect();
  out.extend(
    addons
      .iter()
      .filter(|addon| is_active_install(addon))
      .filter_map(|addon| {
        let id = addon["id"].as_str()?;
        if managed.contains(&format!("{id}.xpi")) {
          return None;
        }
        detect(id, addon)
      }),
  );
  true
}

/// An add-on that runs and was put into the profile, not one of the browser's.
fn is_active_install(addon: &serde_json::Value) -> bool {
  addon["type"] == "extension" && addon["location"] == "app-profile" && addon["active"] == true
}

fn detect(id: &str, addon: &serde_json::Value) -> Option<DetectedVpnExtension> {
  let text = |key: &str| manifest_str(&addon["defaultLocale"], key);
  let name = text("name").unwrap_or_else(|| id.to_string());
  // The registry's permission lists have the names a manifest uses.
  let signals = signals_from_manifest(&serde_json::json!({
    "permissions": addon["userPermissions"]["permissions"],
    "host_permissions": addon["userPermissions"]["origins"],
    "optional_permissions": addon["optionalPermissions"]["permissions"],
    "optional_host_permissions": addon["optionalPermissions"]["origins"],
  }));
  let keyword = vpn_keyword_hit(&name, text("description").as_deref());
  // The list of known VPNs holds Chrome Web Store ids.
  let confidence = classify(None, &signals, keyword)?;
  Some(DetectedVpnExtension {
    key: format!("gecko:{id}"),
    name,
    version: manifest_str(addon, "version"),
    source: "browser".to_string(),
    confidence: confidence.to_string(),
    proxy_control: signals.proxy_permission,
    signals: signal_labels(None, &signals, keyword),
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn addon(id: &str, name: &str, permissions: &[&str]) -> serde_json::Value {
    json!({
      "id": id,
      "version": "2.1.0",
      "type": "extension",
      "location": "app-profile",
      "active": true,
      "defaultLocale": { "name": name },
      "userPermissions": { "permissions": permissions, "origins": ["<all_urls>"] },
    })
  }

  fn scan(addons: Vec<serde_json::Value>, managed: &[&str]) -> (bool, Vec<DetectedVpnExtension>) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
      dir.path().join("extensions.json"),
      json!({ "schemaVersion": 37, "addons": addons }).to_string(),
    )
    .unwrap();
    std::fs::create_dir(dir.path().join("extensions")).unwrap();
    std::fs::write(
      dir.path().join("extensions/.owl-managed.json"),
      json!({ "files": managed }).to_string(),
    )
    .unwrap();
    let mut out = Vec::new();
    let complete = scan_firefox_extensions(dir.path(), &mut out);
    (complete, out)
  }

  #[test]
  fn an_add_on_that_can_change_the_proxy_is_reported() {
    let (complete, found) = scan(
      vec![
        addon("turbo@vpn.example", "Turbo VPN", &["proxy", "storage"]),
        addon("notes@example", "Notes", &["storage"]),
      ],
      &[],
    );
    assert!(complete);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].key, "gecko:turbo@vpn.example");
    assert_eq!(found[0].confidence, "confirmed");
    assert_eq!(found[0].version.as_deref(), Some("2.1.0"));
    assert!(found[0].proxy_control);
  }

  #[test]
  fn add_ons_that_do_not_run_or_belong_to_the_group_are_left_out() {
    let mut disabled = addon("off@vpn.example", "Off VPN", &["proxy"]);
    disabled["active"] = json!(false);
    let mut built_in = addon("ipp@mozilla.com", "IP Protection", &["proxy"]);
    built_in["location"] = json!("app-builtin-addons");
    let (complete, found) = scan(
      vec![
        disabled,
        built_in,
        addon("group@vpn.example", "Group VPN", &["proxy"]),
      ],
      &["group@vpn.example.xpi"],
    );
    assert!(complete);
    assert_eq!(found, []);
  }

  #[test]
  fn a_registry_that_cannot_be_read_is_not_called_clean() {
    let dir = tempfile::tempdir().unwrap();
    let mut out = Vec::new();
    assert!(
      scan_firefox_extensions(dir.path(), &mut out),
      "never launched"
    );
    std::fs::write(dir.path().join("extensions.json"), "{").unwrap();
    assert!(!scan_firefox_extensions(dir.path(), &mut out));
  }
}
