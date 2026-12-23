//! Where a profile came out last time (fork): the exit of its latest launch
//! and the one before it.
//!
//! Kept per device in `profile_exits.json` beside `profile_activity.json`,
//! never synced and never in the profile's own metadata. A browser that comes
//! out in another country than last time through the same proxy or VPN is
//! marked, and the interface says so; it is never held back. The addresses
//! stay out of the log.

use crate::profile::BrowserProfile;
use crate::proxy_manager::StoredProxy;
use ring::hmac;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

const CHANGED_EVENT: &str = "profile-last-exit-changed";

/// What a browser goes through from its launch on. The profile may name
/// another proxy by the time an exit is known; the browser stays on this one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
  #[serde(default)]
  pub proxy_id: Option<String>,
  #[serde(default)]
  pub vpn_id: Option<String>,
  /// `dialed_by` of the proxy.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub dials: Option<String>,
}

impl Route {
  fn of(profile: &BrowserProfile) -> Self {
    let proxy = profile.proxy_id.as_deref().and_then(stored_proxy);
    Self {
      proxy_id: profile.proxy_id.clone(),
      vpn_id: profile.vpn_id.clone(),
      dials: proxy.as_ref().and_then(dialed_by),
    }
  }

  fn is_through(&self, proxy: &StoredProxy) -> bool {
    self.is_same(&Self {
      proxy_id: Some(proxy.id.clone()),
      vpn_id: self.vpn_id.clone(),
      dials: dialed_by(proxy),
    })
  }

  /// Whether both are the same proxy or VPN, as far as is known.
  fn is_same(&self, other: &Self) -> bool {
    let dials_another = matches!((&self.dials, &other.dials), (Some(a), Some(b)) if a != b);
    self.proxy_id == other.proxy_id && self.vpn_id == other.vpn_id && !dials_another
  }
}

/// A short digest of what a proxy dials: its type, host, port, login and
/// password, where some providers put the country, or its share link without
/// the name. It outlives a rename or a new expiry date, and changes when
/// another proxy is put into the same entry. Keyed with this installation's
/// vault key, so the file gives no password away to guessing; `None` while
/// that key cannot be read.
fn dialed_by(proxy: &StoredProxy) -> Option<String> {
  let install_key = crate::vault::install_key().ok()?;
  let settings = &proxy.proxy_settings;
  let link = settings.vless_uri.as_deref();
  let dialed = serde_json::json!([
    "last exit: what a proxy dials",
    settings.proxy_type.to_lowercase(),
    settings.host.to_lowercase(),
    settings.port,
    settings.username,
    settings.password,
    link.and_then(|link| link.split('#').next()),
  ]);
  let key = hmac::Key::new(hmac::HMAC_SHA256, &install_key);
  let digest = hmac::sign(&key, dialed.to_string().as_bytes());
  Some(
    digest.as_ref()[..8]
      .iter()
      .map(|byte| format!("{byte:02x}"))
      .collect(),
  )
}

fn stored_proxy(id: &str) -> Option<StoredProxy> {
  crate::proxy_manager::PROXY_MANAGER
    .get_stored_proxies()
    .into_iter()
    .find(|proxy| proxy.id == id)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastExit {
  pub ip: String,
  /// ISO 3166 code in capitals; `None` for an address the location database
  /// does not know.
  #[serde(default)]
  pub country: Option<String>,
  #[serde(default)]
  pub timezone: Option<String>,
  /// Unix seconds.
  pub at: u64,
  #[serde(flatten)]
  pub route: Route,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileExits {
  pub last: LastExit,
  /// The exit before it: of the launch before, or of this one before its
  /// proxy moved.
  #[serde(default)]
  pub previous: Option<LastExit>,
  /// The country `last` was expected in, while its being in another one is
  /// marked.
  #[serde(default)]
  pub changed_from: Option<String>,
}

/// When an exit became known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Learned {
  AtLaunch,
  /// The proxy's provider was asked for a new address.
  AfterIpChange,
  /// A cut session is back. The outage banner says where, so nothing is told
  /// here.
  AfterReconnect,
}

/// What is kept of one profile.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Entry {
  /// The route of the latest launch.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  session: Option<Route>,
  #[serde(flatten)]
  exits: Option<ProfileExits>,
}

type Store = BTreeMap<String, Entry>;

/// One read-modify-write at a time.
static STORE_LOCK: Mutex<()> = Mutex::new(());

fn store_path() -> PathBuf {
  crate::app_dirs::data_dir().join("profile_exits.json")
}

fn read_store() -> Store {
  let Ok(bytes) = std::fs::read(store_path()) else {
    return Store::new();
  };
  serde_json::from_slice(&bytes).unwrap_or_else(|e| {
    // The error's own text may quote an address.
    log::warn!(
      "Last exits unreadable, starting over line={} column={}",
      e.line(),
      e.column()
    );
    Store::new()
  })
}

/// Save what `change` makes of the store, unless it returns `None`.
fn update<T>(change: impl FnOnce(&mut Store) -> Option<T>) -> Option<T> {
  let _guard = STORE_LOCK
    .lock()
    .unwrap_or_else(|poisoned| poisoned.into_inner());
  let mut store = read_store();
  let changed = change(&mut store)?;
  let written = serde_json::to_vec(&store)
    .map_err(std::io::Error::other)
    .and_then(|bytes| crate::profile::encryption::atomic_write(&store_path(), &bytes));
  if let Err(e) = written {
    log::warn!("Last exits save failed err=\"{e}\"");
  }
  Some(changed)
}

/// The country `now` was expected in, when it is known to be in another one.
/// A person who gave the profile another proxy or VPN, or its proxy another
/// address, expects a change.
fn unexpected_change(last: &LastExit, now: &LastExit) -> Option<String> {
  let (then, here) = (last.country.as_ref()?, now.country.as_ref()?);
  (last.route.is_same(&now.route) && then != here).then(|| then.clone())
}

/// What is kept once `now` is known, and whether it is a change of country to
/// tell the person about. `warns` is whether they want to hear of one.
fn after(
  before: Option<&ProfileExits>,
  now: LastExit,
  learned: Learned,
  warns: bool,
) -> (ProfileExits, bool) {
  let Some(before) = before else {
    let first = ProfileExits {
      last: now,
      previous: None,
      changed_from: None,
    };
    return (first, false);
  };
  let change =
    unexpected_change(&before.last, &now).filter(|_| warns && learned != Learned::AfterReconnect);
  let told = change.is_some();
  let same_session = learned != Learned::AtLaunch;
  // The mark names the country of `last`, so it goes once the browser is no
  // longer there.
  let mark = before
    .changed_from
    .clone()
    .filter(|_| same_session && before.last.country == now.country);
  let previous = if same_session && before.last.ip == now.ip {
    before.previous.clone()
  } else {
    Some(before.last.clone())
  };
  let exits = ProfileExits {
    last: now,
    previous,
    changed_from: change.or(mark),
  };
  (exits, told)
}

/// Whether a generator proxy may come out in any country, or in one of
/// several: its login lists the countries it is limited to
/// (`login__cr.us,de;...`).
fn country_varies(proxy: &StoredProxy) -> bool {
  if proxy.generator_id.is_none() {
    return false;
  }
  let countries = proxy
    .proxy_settings
    .username
    .as_deref()
    .and_then(|login| login.split_once("__"))
    .and_then(|(_, options)| {
      options
        .split(';')
        .find_map(|option| option.strip_prefix("cr."))
    });
  countries.is_none_or(|list| list.split(',').count() != 1)
}

fn warns_about(route: &Route) -> bool {
  let switched_off = crate::settings_manager::SettingsManager::instance()
    .load_settings()
    .is_ok_and(|settings| settings.exit_change_warning_disabled);
  let varies = || {
    let proxy = route.proxy_id.as_deref().and_then(stored_proxy);
    proxy.as_ref().is_some_and(country_varies)
  };
  !switched_off && !varies()
}

fn announce(profile_id: &str, exits: &ProfileExits, warn: bool) {
  let payload = serde_json::json!({ "profile_id": profile_id, "exits": exits, "warn": warn });
  if let Err(e) = crate::events::emit(CHANGED_EVENT, payload) {
    log::warn!("Event emit failed event={CHANGED_EVENT} err=\"{e}\"");
  }
}

/// A browser of `profile` is up. Every exit it comes out at from now on
/// belongs to the proxy or VPN it was launched through.
pub fn begin_session(profile: &BrowserProfile) {
  let route = Route::of(profile);
  update(|store| {
    store.entry(profile.id.to_string()).or_default().session = Some(route);
    Some(())
  });
}

/// The profiles whose latest launch went through `proxy` as it is now.
pub fn sessions_through(proxy: &StoredProxy) -> Vec<String> {
  read_store()
    .into_iter()
    .filter(|(_, entry)| {
      let route = entry.session.as_ref();
      route.is_some_and(|route| route.is_through(proxy))
    })
    .map(|(profile_id, _)| profile_id)
    .collect()
}

/// Keep `ip` as the address the profile's browser now comes out at.
pub fn record(profile_id: &str, ip: &str, learned: Learned) {
  // Launched by a version that kept no route: nobody knows what gave `ip`.
  let Some(route) = read_store()
    .remove(profile_id)
    .and_then(|entry| entry.session)
  else {
    return;
  };
  let place = crate::geolocation::get_geolocation(ip).ok();
  let warns = warns_about(&route);
  let now = LastExit {
    ip: ip.to_string(),
    country: place
      .as_ref()
      .and_then(|place| place.locale.region.as_ref())
      .map(|region| region.to_uppercase()),
    timezone: place.map(|place| place.timezone),
    at: crate::proxy_manager::now_secs(),
    route,
  };
  keep(profile_id, now, learned, warns);
}

fn keep(profile_id: &str, now: LastExit, learned: Learned, warns: bool) {
  let kept = update(|store| {
    let entry = store.entry(profile_id.to_string()).or_default();
    let (exits, told) = after(entry.exits.as_ref(), now, learned, warns);
    entry.exits = Some(exits.clone());
    Some((exits, told))
  });
  let Some((exits, told)) = kept else {
    return;
  };
  if told {
    log::info!(
      "Exit country changed since last time profile={profile_id} from={} to={}",
      exits.changed_from.as_deref().unwrap_or("-"),
      exits.last.country.as_deref().unwrap_or("-")
    );
  }
  announce(profile_id, &exits, told);
}

/// The profile is gone for good.
pub fn forget(profile_id: &str) {
  update(|store| store.remove(profile_id));
}

/// The last exits of every profile that has come out somewhere on this
/// device, by profile id.
#[tauri::command]
pub fn get_profile_last_exits() -> BTreeMap<String, ProfileExits> {
  read_store()
    .into_iter()
    .filter_map(|(profile_id, entry)| Some((profile_id, entry.exits?)))
    .collect()
}

/// Take the mark of a changed country off a profile.
#[tauri::command]
pub fn dismiss_profile_exit_change(profile_id: String) {
  let dismissed = update(|store| {
    let exits = store.get_mut(&profile_id)?.exits.as_mut()?;
    exits.changed_from.take()?;
    Some(exits.clone())
  });
  if let Some(exits) = dismissed {
    announce(&profile_id, &exits, false);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::browser::ProxySettings;

  const GERMANY: &str = "203.0.113.7";
  const POLAND: &str = "198.51.100.4";

  fn exit(ip: &str, country: Option<&str>, proxy_id: &str) -> LastExit {
    LastExit {
      ip: ip.to_string(),
      country: country.map(str::to_string),
      timezone: None,
      at: 100,
      route: Route {
        proxy_id: Some(proxy_id.to_string()),
        ..Route::default()
      },
    }
  }

  fn kept(last: LastExit, changed_from: Option<&str>) -> ProfileExits {
    ProfileExits {
      last,
      previous: None,
      changed_from: changed_from.map(str::to_string),
    }
  }

  /// The country marked once `now` is known, and whether the person is told.
  fn marked(
    before: Option<&ProfileExits>,
    now: LastExit,
    learned: Learned,
  ) -> (Option<String>, bool) {
    let (exits, told) = after(before, now, learned, true);
    (exits.changed_from, told)
  }

  fn told_from(country: &str) -> (Option<String>, bool) {
    (Some(country.to_string()), true)
  }

  const CALM: (Option<String>, bool) = (None, false);

  #[test]
  fn a_launch_from_another_country_through_the_same_proxy_is_told() {
    let before = kept(exit(GERMANY, Some("DE"), "p1"), None);
    let now = exit(POLAND, Some("PL"), "p1");
    assert_eq!(
      marked(Some(&before), now, Learned::AtLaunch),
      told_from("DE")
    );
  }

  #[test]
  fn a_first_launch_and_one_from_the_same_country_are_not_told() {
    let now = exit(GERMANY, Some("DE"), "p1");
    assert_eq!(marked(None, now.clone(), Learned::AtLaunch), CALM);
    let before = kept(exit("203.0.113.9", Some("DE"), "p1"), Some("PL"));
    assert_eq!(marked(Some(&before), now, Learned::AtLaunch), CALM);
  }

  #[test]
  fn a_launch_through_another_proxy_or_vpn_is_expected_to_move() {
    let before = kept(exit(GERMANY, Some("DE"), "p1"), None);
    let other_proxy = exit(POLAND, Some("PL"), "p2");
    assert_eq!(marked(Some(&before), other_proxy, Learned::AtLaunch), CALM);
    let vpn = LastExit {
      route: Route {
        vpn_id: Some("v1".to_string()),
        ..Route::default()
      },
      ..exit(POLAND, Some("PL"), "p1")
    };
    assert_eq!(marked(Some(&before), vpn, Learned::AtLaunch), CALM);
  }

  #[test]
  fn another_proxy_put_into_the_same_entry_is_expected_to_move() {
    let dialing = |ip, country, dials: Option<&str>| {
      let mut exit = exit(ip, Some(country), "p1");
      exit.route.dials = dials.map(str::to_string);
      exit
    };
    let before = kept(dialing(GERMANY, "DE", Some("aa")), None);
    let launched = |now| marked(Some(&before), now, Learned::AtLaunch);
    assert_eq!(launched(dialing(POLAND, "PL", Some("bb"))), CALM);
    assert_eq!(launched(dialing(POLAND, "PL", Some("aa"))), told_from("DE"));
    // An earlier version kept no digest.
    assert_eq!(launched(dialing(POLAND, "PL", None)), told_from("DE"));
  }

  #[test]
  fn an_unknown_country_and_switched_off_warnings_mark_nothing() {
    let before = kept(exit(GERMANY, Some("DE"), "p1"), None);
    let nowhere = exit(POLAND, None, "p1");
    assert_eq!(marked(Some(&before), nowhere, Learned::AtLaunch), CALM);
    for learned in [Learned::AtLaunch, Learned::AfterIpChange] {
      let poland = exit(POLAND, Some("PL"), "p1");
      let (silent, told) = after(Some(&before), poland, learned, false);
      assert_eq!((silent.changed_from, told), CALM);
    }
  }

  #[test]
  fn an_ip_change_into_another_country_is_told_once() {
    let before = kept(exit(GERMANY, Some("DE"), "p1"), None);
    let poland = exit(POLAND, Some("PL"), "p1");
    let (moved, told) = after(Some(&before), poland, Learned::AfterIpChange, true);
    assert_eq!((moved.changed_from.clone(), told), told_from("DE"));
    // The next address is in the same country: the mark stays, the notice
    // does not come again.
    let next = exit("198.51.100.9", Some("PL"), "p1");
    let stays = (Some("DE".to_string()), false);
    assert_eq!(
      marked(Some(&moved), next.clone(), Learned::AfterIpChange),
      stays
    );
    assert_eq!(marked(Some(&moved), next, Learned::AtLaunch), CALM);
  }

  #[test]
  fn a_reconnect_elsewhere_is_silent_and_ends_a_mark_it_outdates() {
    let back = |before: &ProfileExits, now| marked(Some(before), now, Learned::AfterReconnect);
    let calm = kept(exit(GERMANY, Some("DE"), "p1"), None);
    assert_eq!(back(&calm, exit(POLAND, Some("PL"), "p1")), CALM);
    let was_marked = kept(exit(POLAND, Some("PL"), "p1"), Some("DE"));
    let same_country = exit("198.51.100.9", Some("PL"), "p1");
    assert_eq!(
      back(&was_marked, same_country),
      (Some("DE".to_string()), false)
    );
    assert_eq!(back(&was_marked, exit(GERMANY, Some("DE"), "p1")), CALM);
  }

  #[test]
  fn the_exit_before_is_of_the_launch_before_or_of_the_address_before() {
    let first = exit(GERMANY, Some("DE"), "p1");
    let again = LastExit {
      at: 200,
      ..first.clone()
    };
    let launched = after(
      Some(&kept(first.clone(), None)),
      again.clone(),
      Learned::AtLaunch,
      true,
    )
    .0;
    assert_eq!(launched.previous, Some(first.clone()));
    // A reconnect to the address it had is not another exit.
    let back = LastExit {
      at: 300,
      ..first.clone()
    };
    let reconnected = after(Some(&launched), back, Learned::AfterReconnect, true).0;
    assert_eq!(
      (reconnected.last.at, reconnected.previous),
      (300, Some(first))
    );
    let poland = exit(POLAND, Some("PL"), "p1");
    let moved = after(Some(&launched), poland, Learned::AfterIpChange, true).0;
    assert_eq!(moved.previous, Some(again));
  }

  fn proxy(login: Option<&str>, generated: bool) -> StoredProxy {
    let settings = ProxySettings {
      proxy_type: "socks5".to_string(),
      host: "127.0.0.1".to_string(),
      port: 9,
      username: login.map(str::to_string),
      password: None,
      vless_uri: None,
    };
    StoredProxy {
      generator_id: generated.then(|| "g1".to_string()),
      ..StoredProxy::new("p".to_string(), settings)
    }
  }

  #[test]
  fn only_a_generator_proxy_limited_to_one_country_stays_in_it() {
    assert!(country_varies(&proxy(Some("login"), true)));
    assert!(country_varies(&proxy(None, true)));
    assert!(country_varies(&proxy(Some("login__cr.us,de"), true)));
    assert!(country_varies(&proxy(Some("login__sessid.7"), true)));
    assert!(!country_varies(&proxy(Some("login__cr.us"), true)));
    assert!(!country_varies(&proxy(Some("login__sessid.7;cr.us"), true)));
    assert!(!country_varies(&proxy(Some("login"), false)));
  }

  #[test]
  fn a_digest_follows_what_a_proxy_dials_and_nothing_else() {
    let _data = data_dir();
    let mut entry = proxy(Some("login"), false);
    entry.proxy_settings.password = Some("pass_country-de".to_string());
    entry.proxy_settings.vless_uri = Some("vless://id@proxy.example:443#Berlin".to_string());
    let digest = dialed_by(&entry);
    assert_eq!(digest.as_ref().map(String::len), Some(16));

    let mut same = entry.clone();
    same.name = "Renamed".to_string();
    same.expires_at = Some(1_900_000_000);
    same.note = Some("a note".to_string());
    same.proxy_settings.vless_uri = Some("vless://id@proxy.example:443#Mitte".to_string());
    assert_eq!(dialed_by(&same), digest);

    let edits: [fn(&mut ProxySettings); 6] = [
      |settings| settings.proxy_type = "http".to_string(),
      |settings| settings.host = "proxy.example".to_string(),
      |settings| settings.port = 10,
      |settings| settings.username = Some("other".to_string()),
      |settings| settings.password = Some("pass_country-pl".to_string()),
      |settings| settings.vless_uri = Some("vless://other@proxy.example:443#Berlin".to_string()),
    ];
    for edit in edits {
      let mut another = entry.clone();
      edit(&mut another.proxy_settings);
      assert_ne!(dialed_by(&another), digest);
    }
  }

  #[test]
  fn another_installation_gives_the_same_proxy_another_digest() {
    let entry = proxy(Some("login"), false);
    let digest_here = || {
      let _data = data_dir();
      dialed_by(&entry)
    };
    let (one, other) = (digest_here(), digest_here());
    assert!(one.is_some());
    assert_ne!(one, other);
  }

  #[test]
  fn a_country_change_made_in_the_password_is_expected() {
    let _data = data_dir();
    let mut entry = proxy(Some("login"), false);
    let through = |entry: &StoredProxy, ip, country| LastExit {
      route: Route {
        proxy_id: Some(entry.id.clone()),
        dials: dialed_by(entry),
        ..Route::default()
      },
      ..exit(ip, Some(country), "")
    };
    entry.proxy_settings.password = Some("pass_country-de".to_string());
    let before = kept(through(&entry, GERMANY, "DE"), None);
    let moved = through(&entry, POLAND, "PL");
    assert_eq!(
      marked(Some(&before), moved, Learned::AtLaunch),
      told_from("DE")
    );
    entry.proxy_settings.password = Some("pass_country-pl".to_string());
    let edited = through(&entry, POLAND, "PL");
    assert_eq!(marked(Some(&before), edited, Learned::AtLaunch), CALM);
  }

  struct Data {
    _dir: tempfile::TempDir,
    _guard: crate::app_dirs::TestDirGuard,
  }

  fn data_dir() -> Data {
    let dir = tempfile::tempdir().unwrap();
    let guard = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    Data {
      _dir: dir,
      _guard: guard,
    }
  }

  fn launch_through(proxy: &StoredProxy, profile_id: uuid::Uuid) -> BrowserProfile {
    let profile = BrowserProfile {
      id: profile_id,
      proxy_id: Some(proxy.id.clone()),
      ..BrowserProfile::default()
    };
    begin_session(&profile);
    // The proxy is not in the store of proxies here, so its digest is set as
    // a launch would.
    update(|store| {
      let session = store.get_mut(&profile_id.to_string())?.session.as_mut()?;
      session.dials = dialed_by(proxy);
      Some(())
    });
    profile
  }

  #[test]
  fn an_exit_belongs_to_the_proxy_the_browser_was_launched_through() {
    let _data = data_dir();
    let (launched_through, assigned_since) = (proxy(None, false), proxy(None, false));
    let id = uuid::Uuid::new_v4();
    let mut profile = launch_through(&launched_through, id);
    profile.proxy_id = Some(assigned_since.id.clone());
    crate::profile::ProfileManager::instance()
      .save_profile(&profile)
      .unwrap();

    for learned in [Learned::AfterReconnect, Learned::AfterIpChange] {
      record(&id.to_string(), POLAND, learned);
      let last = get_profile_last_exits()[&id.to_string()].last.clone();
      assert_eq!(last.ip, POLAND);
      assert_eq!(last.route.proxy_id.as_ref(), Some(&launched_through.id));
    }

    // The next launch, through the proxy assigned meanwhile, may come out
    // anywhere.
    let before = kept(exit(POLAND, Some("PL"), launched_through.id.as_str()), None);
    let next = exit(GERMANY, Some("DE"), assigned_since.id.as_str());
    assert_eq!(marked(Some(&before), next, Learned::AtLaunch), CALM);
  }

  #[test]
  fn an_ip_change_concerns_the_browsers_launched_through_that_proxy() {
    let _data = data_dir();
    let (rotated, other) = (proxy(Some("one"), false), proxy(Some("two"), false));
    let (behind, elsewhere) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    launch_through(&rotated, behind);
    launch_through(&other, elsewhere);
    assert_eq!(sessions_through(&rotated), [behind.to_string()]);

    // Another proxy was put into the entry: the browser still uses the old
    // one, which the new link does not move.
    let mut replaced = rotated.clone();
    replaced.proxy_settings.host = "proxy.example".to_string();
    assert!(sessions_through(&replaced).is_empty());
  }

  #[test]
  fn an_exit_of_an_unknown_session_is_not_kept() {
    let _data = data_dir();
    record("a", POLAND, Learned::AfterReconnect);
    assert!(get_profile_last_exits().is_empty());
    assert!(!store_path().exists());
  }

  #[test]
  fn a_file_without_sessions_and_digests_is_read_as_it_is() {
    let _data = data_dir();
    let stored = serde_json::json!({
      "a": {
        "last": {
          "ip": POLAND, "country": "PL", "timezone": null, "at": 100,
          "proxy_id": "p1", "vpn_id": null
        },
        "previous": null,
        "changed_from": "DE"
      }
    });
    std::fs::write(store_path(), stored.to_string()).unwrap();
    let exits = get_profile_last_exits();
    assert_eq!(exits["a"], kept(exit(POLAND, Some("PL"), "p1"), Some("DE")));
    assert_eq!(serde_json::to_value(&exits).unwrap(), stored);
  }

  #[test]
  fn the_store_keeps_dismisses_and_forgets_a_profiles_exits() {
    let _data = data_dir();
    let id = uuid::Uuid::new_v4().to_string();
    let other = uuid::Uuid::new_v4().to_string();
    assert!(get_profile_last_exits().is_empty());

    let germany = exit(GERMANY, Some("DE"), "p1");
    let poland = exit(POLAND, Some("PL"), "p1");
    keep(&id, germany.clone(), Learned::AtLaunch, true);
    keep(&id, poland.clone(), Learned::AtLaunch, true);
    keep(&other, germany.clone(), Learned::AtLaunch, true);
    let marked = &get_profile_last_exits()[&id];
    assert_eq!(marked.last, poland);
    assert_eq!(marked.previous, Some(germany));
    assert_eq!(marked.changed_from.as_deref(), Some("DE"));

    dismiss_profile_exit_change(id.clone());
    dismiss_profile_exit_change("unknown".to_string());
    let dismissed = &get_profile_last_exits()[&id];
    assert_eq!(
      (dismissed.changed_from.as_ref(), &dismissed.last),
      (None, &poland)
    );

    forget(&id);
    let left: Vec<String> = get_profile_last_exits().into_keys().collect();
    assert_eq!(left, [other]);
  }

  #[test]
  fn an_unreadable_file_starts_over() {
    let _data = data_dir();
    std::fs::write(store_path(), b"{ not json").unwrap();
    assert!(get_profile_last_exits().is_empty());
    let germany = exit(GERMANY, Some("DE"), "p1");
    keep("a", germany, Learned::AtLaunch, true);
    assert_eq!(get_profile_last_exits().len(), 1);
  }

  #[test]
  fn deleting_a_profile_for_good_forgets_its_exits() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().join("data"));
    let _cache = crate::app_dirs::set_test_cache_dir(dir.path().join("cache"));
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let germany = exit(GERMANY, Some("DE"), "p1");
    keep(&id, germany, Learned::AtLaunch, true);
    crate::profile::ProfileManager::instance().forget_profile_side_state(&id);
    assert!(get_profile_last_exits().is_empty());
  }
}
