//! Keeps a Fury core from looking names up itself (fork).
//!
//! Sites are resolved by the proxy. What is left would ask this computer's
//! resolver: the STUN and TURN servers a page names to WebRTC, and the full
//! name of a server that asks for a "Negotiate" login. Chromium's switch for
//! this, `--host-resolver-rules`, puts a warning bar into the window, which
//! also takes height from the page. "Use secure DNS" with a provider of the
//! person's own does not: such a browser never falls back to the computer's
//! resolver, and a provider that cannot be reached ends every lookup.

use super::settings::{Setting, LOCAL_STATE};
use serde_json::{json, Value};

/// Chromium connects to nothing on port 1, so no request is made at all.
const NO_PROVIDER: &str = "https://127.0.0.1:1/dns-query";

/// For the computers where Chromium does not take the settings.
pub const NO_LOOKUPS: &str = "--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1";

fn setting(parents: &'static [&'static str], key: &'static str, value: Value) -> Setting {
  Setting {
    file: LOCAL_STATE,
    parents,
    key,
    on: true,
    value,
  }
}

pub fn settings() -> Vec<Setting> {
  vec![
    setting(&["dns_over_https"], "mode", json!("secure")),
    setting(&["dns_over_https"], "templates", json!(NO_PROVIDER)),
    setting(&["auth"], "disable_negotiate_cname_lookup", json!(true)),
  ]
}

/// Whether Chromium switches secure DNS off whatever the settings say: on a
/// Windows computer that belongs to a domain or has policies for Chromium.
#[cfg(windows)]
pub fn settings_are_overruled() -> bool {
  use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
  use winreg::RegKey;

  let has_policies = [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER]
    .into_iter()
    .any(|root| {
      RegKey::predef(root)
        .open_subkey(r"SOFTWARE\Policies\Chromium")
        .is_ok()
    });
  let in_a_domain = RegKey::predef(HKEY_LOCAL_MACHINE)
    .open_subkey(r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters")
    .and_then(|key| key.get_value::<String, _>("Domain"))
    .is_ok_and(|domain| !domain.trim().is_empty());
  has_policies || in_a_domain
}

#[cfg(not(windows))]
pub fn settings_are_overruled() -> bool {
  false
}

#[cfg(test)]
mod tests {
  use super::super::settings::{tests::read, write};
  use super::*;
  use crate::fury::FuryConfig;

  #[test]
  fn every_launch_leaves_the_core_no_resolver_to_ask() {
    let dir = tempfile::tempdir().unwrap();
    // What the person set in the browser in the meantime does not reopen it.
    let theirs = json!({ "dns_over_https": { "mode": "automatic" }, "other": 1 });
    std::fs::write(dir.path().join(LOCAL_STATE), theirs.to_string()).unwrap();

    write(dir.path(), &FuryConfig::default()).unwrap();

    let written = read(dir.path(), LOCAL_STATE);
    assert_eq!(
      written["dns_over_https"],
      json!({ "mode": "secure", "templates": NO_PROVIDER })
    );
    assert_eq!(written["auth"]["disable_negotiate_cname_lookup"], true);
    assert_eq!(written["other"], 1);
  }
}
