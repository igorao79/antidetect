//! The preferences Owl gives a Camoufox profile at every launch (fork).
//!
//! They are written to the profile's `user.js`, whose values win over
//! camoufox.cfg and over the ones Firefox's remote agent sets for its own
//! tests. The proxy is handed over a second time in the environment
//! ([`LocalProxy::prefs`], `CAMOU_PREFS_1`), which does not depend on the disk.
//! A launch whose `user.js` cannot be written does not start: it would run
//! with the settings of an earlier launch, or none.

use serde_json::{json, Value};
use std::path::Path;

/// The prefs that make a persistent profile reopen its session.
/// camoufox.cfg restores every tab at launch; `restore_on_demand` loads only the
/// one in front, since the rest all went through the profile's one proxy at once
/// and providers answered with 429s that left pages blank. `restore_tabs_lazily`
/// stays off as camoufox.cfg has it: on, WebDriver BiDi sees only the loaded tabs.
const SESSION_RESTORE_PREFS: [(&str, &str); 7] = [
  ("browser.startup.page", "3"),
  ("privacy.clearOnShutdown.openWindows", "false"),
  ("browser.sessionstore.resume_from_crash", "true"),
  ("browser.sessionstore.max_resumed_crashes", "9999"),
  ("browser.sessionstore.privacy_level", "0"),
  ("browser.sessionstore.interval", "5000"),
  ("browser.sessionstore.restore_on_demand", "true"),
];

/// Firefox's password manager, which camoufox.cfg switches off with the rest of
/// Librewolf's form prefs: a persistent profile offers to save a login when it
/// is entered and fills it in when the site asks again. Ephemeral profiles keep
/// `signon.rememberSignons` false.
const PASSWORD_PREFS: [(&str, &str); 3] = [
  ("signon.rememberSignons", "true"),
  ("signon.autofillForms", "true"),
  ("signon.formlessCapture.enabled", "true"),
];

/// Firefox's own scrolling values. The remote agent Owl starts every browser
/// with (`--remote-debugging-port`) sets its test suite's values where a pref
/// has no user value, and `apz.content_response_timeout` 60000 made a wheel
/// over a page with a wheel listener wait up to a minute for a busy page, as
/// one just brought back from the background is, instead of 400 ms.
const SCROLL_PREFS: [(&str, &str); 3] = [
  ("apz.content_response_timeout", "400"),
  ("apz.axis_lock.mode", "2"),
  ("mousewheel.allow_scrolling_more_than_one_page", "false"),
];

/// Firefox's own values of the limits and answers a page can observe. The
/// remote agent relaxes them for its test suite (`RecommendedPreferences`);
/// left that way a page could open windows by itself, or see that it can.
///
/// Its other values stay, because something here relies on them or no page can
/// read them: `focusmanager.testmode` lets the synchronizer's followers take
/// input behind other windows, `dom.input_events.security.*` lets automation
/// click right after a load, `dom.permissions.testing.enabled` keeps this
/// computer's own camera and location grants out of `permissions.query`, and
/// `network.manage-offline-status` keeps `navigator.onLine` from following
/// this computer's connection rather than the proxy's.
const PAGE_LIMIT_PREFS: [(&str, &str); 7] = [
  ("dom.disable_open_during_load", "true"),
  ("dom.navigation.navigationRateLimit.count", "200"),
  ("dom.successive_dialog_time_limit", "3"),
  // `pushManager.subscribe()` fails without it.
  ("dom.push.connection.enabled", "true"),
  (
    "browser.http.blank_page_with_error_response.enabled",
    "false",
  ),
  ("security.fileuri.strict_origin_policy", "true"),
  ("security.webauthn.related_origin_requests_mode", "2"),
];

/// What a profile that lives in memory for one run keeps off the disk.
const IN_MEMORY_PREFS: [(&str, &str); 13] = [
  ("browser.cache.disk.enable", "false"),
  ("browser.cache.memory.enable", "true"),
  ("browser.sessionstore.resume_from_crash", "false"),
  ("browser.sessionstore.max_tabs_undo", "0"),
  ("browser.sessionstore.max_windows_undo", "0"),
  ("places.history.enabled", "false"),
  ("browser.formfill.enable", "false"),
  ("signon.rememberSignons", "false"),
  ("browser.bookmarks.max_backups", "0"),
  ("browser.shell.checkDefaultBrowser", "false"),
  ("toolkit.crashreporter.enabled", "false"),
  ("browser.pagethumbnails.capturing_disabled", "true"),
  ("browser.download.manager.addToRecentDocs", "false"),
];

/// Everything else a launch sets, whatever the profile.
const LAUNCH_PREFS: [(&str, &str); 7] = [
  // camoufox.cfg sets these to 0, which makes docShell remember no earlier
  // page and leaves the toolbar's back and forward buttons disabled.
  ("browser.sessionhistory.max_entries", "50"),
  ("browser.sessionhistory.max_total_viewers", "-1"),
  // Sideloaded extensions: unsigned .xpi files are accepted (Camoufox is built
  // without MOZ_REQUIRE_SIGNING, so this is honoured), and the profile's
  // extensions/ folder is scanned at each launch for newly dropped ones.
  ("xpinstall.signatures.required", "false"),
  ("extensions.startupScanScopes", "1"),
  // Firefox applies the profile's chrome/userChrome.css only with this on. It
  // carries the profile colour block (`profile_identity`).
  (
    "toolkit.legacyUserProfileCustomizations.stylesheets",
    "true",
  ),
  // Firefox's QUIC stack goes past a configured HTTP proxy, straight to the
  // remote host over UDP. Both names exist across Firefox versions.
  ("network.http.http3.enable", "false"),
  ("network.http.http3.enabled", "false"),
];

/// On macOS WebRender draws in a GPU process, where the fonts Camoufox carries
/// (activated in the parent and content processes only) are looked up by name
/// among the system's. A profile posing as another OS shapes Chinese and
/// Japanese with bundled fonts this Mac lacks, so the GPU process drew other
/// fonts' glyphs. Drawing in the parent process, which has them, renders them;
/// the page sees no difference.
const MAC_DRAWING_PREF: (&str, &str) = ("layers.gpu-process.enabled", "false");

/// The local proxy worker a launch sends its traffic through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalProxy {
  scheme: String,
  host: String,
  port: u16,
}

impl LocalProxy {
  /// None when `url` does not name a proxy Firefox could be pointed at.
  pub fn parse(url: &str) -> Option<Self> {
    let parsed = url::Url::parse(url).ok()?;
    let scheme = parsed.scheme().to_string();
    if !matches!(scheme.as_str(), "http" | "https" | "socks4" | "socks5") {
      return None;
    }
    Some(Self {
      host: parsed.host_str()?.to_string(),
      port: parsed.port_or_known_default()?,
      scheme,
    })
  }

  /// The prefs that send everything through this proxy and nothing past it.
  pub fn prefs(&self) -> Vec<(&'static str, Value)> {
    let mut prefs = vec![
      ("network.proxy.type", json!(1)),
      // Without this Firefox answers loopback addresses itself, past the
      // proxy. The worker decides instead, and its bypass rules still apply.
      ("network.proxy.allow_hijacking_localhost", json!(true)),
      ("network.proxy.no_proxies_on", json!("")),
      // A proxy that does not answer fails the request; Firefox never goes
      // direct instead (the kill switch's cut relies on that).
      ("network.proxy.failover_direct", json!(false)),
    ];
    if let Some(version) = self.scheme.strip_prefix("socks") {
      prefs.extend([
        ("network.proxy.socks", json!(self.host)),
        ("network.proxy.socks_port", json!(self.port)),
        (
          "network.proxy.socks_version",
          json!(if version == "4" { 4 } else { 5 }),
        ),
        ("network.proxy.socks_remote_dns", json!(true)),
      ]);
    } else {
      prefs.extend([
        ("network.proxy.http", json!(self.host)),
        ("network.proxy.http_port", json!(self.port)),
        ("network.proxy.ssl", json!(self.host)),
        ("network.proxy.ssl_port", json!(self.port)),
      ]);
    }
    prefs
  }
}

/// The parts of the browser a profile can be set to do without.
#[derive(Debug, Clone, Copy, Default)]
pub struct DeviceSwitches {
  pub block_images: bool,
  pub block_webrtc: bool,
  pub block_webgl: bool,
}

/// The pref behind a switch.
struct SwitchPref {
  key: &'static str,
  /// Set along with it. Firefox keeps both in `prefs.js`, which syncs while
  /// `user.js` does not: on another device it tells Owl's value from one the
  /// person chose in the browser.
  marker: &'static str,
  on: bool,
  blocked: &'static str,
  usual: &'static str,
}

impl DeviceSwitches {
  fn prefs(self) -> [SwitchPref; 3] {
    [
      SwitchPref {
        key: "permissions.default.image",
        marker: "owl.permissions.default.image",
        on: self.block_images,
        blocked: "2",
        usual: "1",
      },
      SwitchPref {
        key: "media.peerconnection.enabled",
        marker: "owl.media.peerconnection.enabled",
        on: self.block_webrtc,
        blocked: "false",
        usual: "true",
      },
      SwitchPref {
        key: "webgl.disabled",
        marker: "owl.webgl.disabled",
        on: self.block_webgl,
        blocked: "true",
        usual: "false",
      },
    ]
  }
}

/// What one launch decides about the profile's preferences.
#[derive(Debug, Clone, Default)]
pub struct LaunchPrefs {
  /// The profile lives in memory for this run (ephemeral, or opened from its
  /// password): history, logins and the session are not kept.
  pub in_memory: bool,
  /// Reopen the tabs of the last session.
  pub restore: bool,
  pub proxy: Option<LocalProxy>,
  pub switches: DeviceSwitches,
}

impl LaunchPrefs {
  fn values(&self) -> Vec<(&'static str, String)> {
    let text = |prefs: &[(&'static str, &str)]| -> Vec<(&'static str, String)> {
      prefs
        .iter()
        .map(|(key, value)| (*key, value.to_string()))
        .collect()
    };
    let mut values = Vec::new();
    if self.in_memory {
      values.extend(text(&IN_MEMORY_PREFS));
    } else {
      values.extend(SESSION_RESTORE_PREFS.iter().map(|(key, value)| {
        let value = match (self.restore, *key) {
          (false, "browser.startup.page") => "0",
          (false, "browser.sessionstore.resume_from_crash") => "false",
          _ => value,
        };
        (*key, value.to_string())
      }));
      values.extend(text(&PASSWORD_PREFS));
    }
    values.extend(text(&SCROLL_PREFS));
    values.extend(text(&PAGE_LIMIT_PREFS));
    values.extend(text(&LAUNCH_PREFS));
    if cfg!(target_os = "macos") {
      values.extend(text(&[MAC_DRAWING_PREF]));
    }
    if let Some(proxy) = &self.proxy {
      values.extend(
        proxy
          .prefs()
          .into_iter()
          .map(|(key, value)| (key, value.to_string())),
      );
    }
    values
  }

  /// The whole `user.js`: the lines of `existing` this launch does not decide,
  /// then its own. `own` is Firefox's `prefs.js`. A profile in memory starts
  /// from nothing.
  pub fn render(&self, existing: &str, own: &str) -> String {
    let mut values = self.values();
    // Firefox keeps a value from `user.js` as the profile's own, so a switch
    // turned off again has to be said once it was ever on.
    for pref in self.switches.prefs() {
      if pref.on {
        values.push((pref.key, pref.blocked.to_string()));
        values.push((pref.marker, "true".to_string()));
      } else if existing.contains(pref.key) || own.contains(pref.marker) {
        values.push((pref.key, pref.usual.to_string()));
      }
    }
    // A proxy setting of an earlier launch never outlives it, whichever
    // `network.proxy.` pref it was.
    let decided =
      |line: &str| line.contains("network.proxy.") || values.iter().any(|(k, _)| line.contains(k));
    let mut out = String::new();
    if !self.in_memory {
      for line in existing.lines().filter(|line| !decided(line)) {
        out.push_str(line);
        out.push('\n');
      }
    }
    for (key, value) in values {
      out.push_str(&format!("user_pref(\"{key}\", {value});\n"));
    }
    out
  }

  /// Write the profile's `user.js`, whole or not at all. An error is a coded
  /// one, and the browser must not start then.
  pub fn write(&self, profile_path: &Path) -> Result<(), String> {
    let path = profile_path.join("user.js");
    let written = match std::fs::read(&path) {
      Ok(existing) => Ok(String::from_utf8_lossy(&existing).into_owned()),
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
      Err(e) => Err(e),
    }
    .and_then(|existing| {
      // Without it only a switch turned off on another device is missed.
      let own = std::fs::read(profile_path.join("prefs.js")).unwrap_or_default();
      super::write_atomically(
        &path,
        self.render(&existing, &String::from_utf8_lossy(&own)),
      )
    });
    written.map_err(|e| {
      log::error!("Camoufox user.js not written err=\"{e}\"");
      crate::backend_error_with_detail("PROFILE_SETTINGS_NOT_WRITTEN", e)
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn through_worker() -> LaunchPrefs {
    LaunchPrefs {
      restore: true,
      proxy: LocalProxy::parse("http://127.0.0.1:41234"),
      ..Default::default()
    }
  }

  /// The value Firefox ends up with: the last line that sets the pref.
  fn value(user_js: &str, key: &str) -> Option<String> {
    let start = format!("user_pref(\"{key}\", ");
    user_js
      .lines()
      .rev()
      .find_map(|line| line.strip_prefix(&start))
      .map(|rest| rest.trim_end_matches(");").to_string())
  }

  #[test]
  fn loopback_addresses_go_through_the_proxy_too() {
    let user_js = through_worker().render("", "");
    assert_eq!(
      value(&user_js, "network.proxy.allow_hijacking_localhost").as_deref(),
      Some("true")
    );
    assert_eq!(
      value(&user_js, "network.proxy.no_proxies_on").as_deref(),
      Some("\"\"")
    );
    assert_eq!(
      value(&user_js, "network.proxy.http_port").as_deref(),
      Some("41234")
    );
    assert_eq!(
      value(&user_js, "network.proxy.failover_direct").as_deref(),
      Some("false")
    );
  }

  #[test]
  fn an_earlier_launch_leaves_no_proxy_setting_behind() {
    let earlier = "user_pref(\"network.proxy.no_proxies_on\", \"example.com\");\n\
                   user_pref(\"network.proxy.autoconfig_url\", \"http://old/\");\n\
                   user_pref(\"my.own.pref\", 3);\n";
    let user_js = through_worker().render(earlier, "");
    assert!(!user_js.contains("example.com"));
    assert!(!user_js.contains("autoconfig_url"));
    assert_eq!(value(&user_js, "my.own.pref").as_deref(), Some("3"));
    assert_eq!(
      through_worker().render(&user_js, ""),
      user_js,
      "a second launch leaves the file as it was"
    );
  }

  #[test]
  fn a_socks_worker_also_resolves_names() {
    let proxy = LocalProxy::parse("socks5://127.0.0.1:4000").unwrap();
    let prefs = proxy.prefs();
    let of = |key: &str| {
      prefs
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v.clone())
    };
    assert_eq!(of("network.proxy.socks_version"), Some(json!(5)));
    assert_eq!(of("network.proxy.socks_remote_dns"), Some(json!(true)));
    assert_eq!(
      of("network.proxy.allow_hijacking_localhost"),
      Some(json!(true))
    );
  }

  #[test]
  fn an_address_that_names_no_proxy_is_not_taken_for_none() {
    assert_eq!(LocalProxy::parse("not a url"), None);
    assert_eq!(LocalProxy::parse("socks5://127.0.0.1"), None);
    assert_eq!(LocalProxy::parse("ftp://127.0.0.1:21"), None);
  }

  #[test]
  fn a_persistent_profile_saves_and_fills_logins_and_one_in_memory_does_not() {
    let kept = through_worker().render("", "");
    assert_eq!(
      value(&kept, "signon.rememberSignons").as_deref(),
      Some("true")
    );
    assert_eq!(
      value(&kept, "signon.autofillForms").as_deref(),
      Some("true")
    );

    let in_memory = LaunchPrefs {
      in_memory: true,
      ..through_worker()
    }
    .render("user_pref(\"signon.rememberSignons\", true);\n", "");
    assert_eq!(
      value(&in_memory, "signon.rememberSignons").as_deref(),
      Some("false")
    );
    assert_eq!(
      value(&in_memory, "browser.cache.disk.enable").as_deref(),
      Some("false")
    );
  }

  #[test]
  fn the_session_is_resumed_only_when_asked() {
    let restored = through_worker().render("", "");
    assert_eq!(
      value(&restored, "browser.startup.page").as_deref(),
      Some("3")
    );
    let blank = LaunchPrefs {
      restore: false,
      ..through_worker()
    }
    .render(&restored, "");
    assert_eq!(value(&blank, "browser.startup.page").as_deref(), Some("0"));
    assert_eq!(
      value(&blank, "browser.sessionstore.resume_from_crash").as_deref(),
      Some("false")
    );
  }

  #[test]
  fn a_profile_whose_settings_cannot_be_written_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    // A folder in the file's place fails the write on every system.
    std::fs::create_dir(dir.path().join("user.js")).unwrap();
    let error = through_worker().write(dir.path()).unwrap_err();
    let error: serde_json::Value = serde_json::from_str(&error).unwrap();
    assert_eq!(error["code"], "PROFILE_SETTINGS_NOT_WRITTEN");
  }

  #[test]
  fn a_page_meets_the_limits_firefox_ships_with() {
    for prefs in [
      through_worker(),
      LaunchPrefs {
        in_memory: true,
        ..through_worker()
      },
    ] {
      let user_js = prefs.render("", "");
      assert_eq!(
        value(&user_js, "dom.disable_open_during_load").as_deref(),
        Some("true")
      );
      assert_eq!(
        value(&user_js, "dom.navigation.navigationRateLimit.count").as_deref(),
        Some("200")
      );
    }
  }

  #[test]
  fn what_a_profile_does_without_reaches_the_browser_and_comes_back() {
    let keys = [
      ("permissions.default.image", "2", "1"),
      ("media.peerconnection.enabled", "false", "true"),
      ("webgl.disabled", "true", "false"),
    ];
    let usual = through_worker().render("", "");
    let blocked = LaunchPrefs {
      switches: DeviceSwitches {
        block_images: true,
        block_webrtc: true,
        block_webgl: true,
      },
      ..through_worker()
    }
    .render(&usual, "");
    let again = through_worker().render(&blocked, "");
    for (key, off, on) in keys {
      assert_eq!(value(&usual, key), None, "{key} is left to the person");
      assert_eq!(value(&blocked, key).as_deref(), Some(off));
      assert_eq!(value(&again, key).as_deref(), Some(on));
    }

    // Another device has Firefox's own file and no `user.js` of this profile.
    let elsewhere = through_worker().render("", &blocked);
    let own_choice = through_worker().render("", "user_pref(\"webgl.disabled\", true);\n");
    for (key, _, on) in keys {
      assert_eq!(value(&elsewhere, key).as_deref(), Some(on));
      assert_eq!(value(&own_choice, key), None, "{key} stays the person's");
    }
  }

  #[test]
  fn a_write_leaves_nothing_beside_the_file() {
    let dir = tempfile::tempdir().unwrap();
    through_worker().write(dir.path()).unwrap();
    let names: Vec<_> = std::fs::read_dir(dir.path())
      .unwrap()
      .map(|entry| entry.unwrap().file_name())
      .collect();
    assert_eq!(names, ["user.js"]);
  }
}
