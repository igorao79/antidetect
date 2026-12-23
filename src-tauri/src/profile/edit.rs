//! One edit of one profile as the local APIs send it (fork). Every value is
//! checked before anything changes and the profile is saved once, so a refused
//! edit leaves the profile as it was.

use super::patch::ProfilePatch;
use super::types::BrowserProfile;
use super::ProfileManager;
use crate::camoufox_manager::CamoufoxConfig;
use crate::group_bookmarks::GroupBookmark;
use serde_json::json;

pub const MAX_NAME_CHARS: usize = 200;
pub const MAX_NOTE_CHARS: usize = 10_000;
pub const MAX_TAGS: usize = 100;
pub const MAX_TAG_CHARS: usize = 100;
/// What a Camoufox fingerprint can pose as.
const CAMOUFOX_SYSTEMS: [&str; 3] = ["windows", "macos", "linux"];

/// The fields to change; `None` leaves a field as it is.
#[derive(Debug, Clone, Default)]
pub struct ProfileEdit {
  pub name: Option<String>,
  pub version: Option<String>,
  /// An empty id detaches the proxy. A proxy takes the place of a VPN.
  pub proxy_id: Option<String>,
  /// An empty id detaches the VPN. A VPN takes the place of a proxy.
  pub vpn_id: Option<String>,
  pub camoufox_config: Option<CamoufoxConfig>,
  /// The language sites see: a tag, `proxy` for the exit country's, `system`
  /// for this computer's.
  pub language: Option<String>,
  /// Replaces the bookmarks the next launch writes.
  pub bookmarks: Option<Vec<GroupBookmark>>,
  /// Replaces the tags.
  pub tags: Option<Vec<String>>,
  /// Replaces the Wayfern launch arguments.
  pub launch_args: Option<Vec<String>>,
  /// "Disabled", "Regular" or "Encrypted".
  pub sync_mode: Option<String>,
  /// The fields bulk edit takes too, with its rules.
  pub patch: ProfilePatch,
}

fn code(code: &str) -> String {
  crate::backend_error(code)
}

fn too_long(code: &str, max: usize) -> String {
  json!({ "code": code, "params": { "max": max.to_string() } }).to_string()
}

/// Whether a person sees anything of this character.
fn is_visible(c: char) -> bool {
  !c.is_whitespace()
    && !c.is_control()
    && !matches!(c,
      '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
      | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
      | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}'
      | '\u{feff}' | '\u{ffa0}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// A name a person can read in the list: trimmed, not blank, not endless.
pub fn checked_name(name: &str) -> Result<String, String> {
  let name = name.trim();
  if !name.chars().any(is_visible) {
    return Err(code("NAME_CANNOT_BE_EMPTY"));
  }
  if name.chars().count() > MAX_NAME_CHARS {
    return Err(too_long("NAME_TOO_LONG", MAX_NAME_CHARS));
  }
  Ok(name.to_string())
}

/// Tags trimmed, blank and repeated ones dropped, within the limits.
pub fn checked_tags(tags: Vec<String>) -> Result<Vec<String>, String> {
  let mut out: Vec<String> = Vec::new();
  for tag in tags {
    let tag = tag.trim();
    if !tag.chars().any(is_visible) || out.iter().any(|known| known == tag) {
      continue;
    }
    if tag.chars().count() > MAX_TAG_CHARS {
      return Err(too_long("TAG_TOO_LONG", MAX_TAG_CHARS));
    }
    if out.len() == MAX_TAGS {
      return Err(too_long("TAGS_TOO_MANY", MAX_TAGS));
    }
    out.push(tag.to_string());
  }
  Ok(out)
}

pub(crate) fn checked_note(note: String) -> Result<String, String> {
  if note.chars().count() > MAX_NOTE_CHARS {
    return Err(too_long("NOTE_TOO_LONG", MAX_NOTE_CHARS));
  }
  Ok(note)
}

/// The id of a stored proxy, or an empty one that detaches it.
pub fn checked_proxy_id(id: String) -> Result<String, String> {
  let known = id.is_empty()
    || id == crate::proxy_manager::CLOUD_PROXY_ID
    || crate::proxy_manager::PROXY_MANAGER
      .get_proxy_settings_by_id(&id)
      .is_some();
  known.then_some(id).ok_or_else(|| code("PROXY_NOT_FOUND"))
}

pub(crate) fn checked_vpn_id(id: String) -> Result<String, String> {
  if id.is_empty() {
    return Ok(id);
  }
  let known = crate::vpn::VPN_STORAGE
    .lock()
    .map_err(|_| code("INTERNAL_ERROR"))?
    .list_configs()
    .map_err(|e| crate::backend_error_with_detail("INTERNAL_ERROR", e))?
    .iter()
    .any(|config| config.id == id);
  known.then_some(id).ok_or_else(|| code("VPN_NOT_FOUND"))
}

/// A Camoufox config whose OS and fingerprint the engine can start with. A
/// blank OS or fingerprint means none is chosen.
pub fn checked_camoufox_config(mut config: CamoufoxConfig) -> Result<CamoufoxConfig, String> {
  config.os = config.os.filter(|os| !os.trim().is_empty());
  if let Some(os) = config.os.as_deref() {
    if !CAMOUFOX_SYSTEMS.contains(&os) {
      return Err(json!({ "code": "FINGERPRINT_OS_INVALID", "params": { "os": os } }).to_string());
    }
  }
  config.fingerprint = config.fingerprint.filter(|f| !f.trim().is_empty());
  if let Some(fingerprint) = config.fingerprint.as_deref() {
    serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(fingerprint)
      .map_err(|e| crate::backend_error_with_detail("FINGERPRINT_INVALID", e))?;
  }
  Ok(config)
}

/// Refuse a setting made for another engine instead of storing it unused.
pub fn only_for(engine: &str, browser: &str, field: &str) -> Result<(), String> {
  if browser == engine {
    return Ok(());
  }
  Err(
    json!({
      "code": "ENGINE_SETTING_UNSUPPORTED",
      "params": { "field": field, "browser": browser },
    })
    .to_string(),
  )
}

/// The language of a profile in its stored form.
pub(crate) fn checked_language(language: &str, browser: &str) -> Result<String, String> {
  if browser != "fury" {
    only_for("camoufox", browser, "language")?;
  }
  let language = language.trim();
  let known = [
    crate::interface_language::PROXY_LANGUAGE,
    crate::interface_language::SYSTEM_LANGUAGE,
  ];
  if known.contains(&language) {
    return Ok(language.to_string());
  }
  crate::interface_language::clean_tag(language).ok_or_else(|| {
    json!({ "code": "LANGUAGE_INVALID", "params": { "language": language } }).to_string()
  })
}

fn checked_version(version: &str, profile: &BrowserProfile) -> Result<(), String> {
  let browser = crate::browser::BrowserType::from_str(&profile.browser)
    .map_err(|_| format!("Invalid browser type: {}", profile.browser))?;
  let binaries = ProfileManager::instance().get_binaries_dir();
  if crate::browser::create_browser(browser).is_version_downloaded(version, &binaries) {
    Ok(())
  } else {
    Err(format!("Browser version {version} is not downloaded"))
  }
}

impl ProfileEdit {
  /// The edit with every value checked and in its stored form. `profile` is
  /// the one to change, or a stand-in with the engine of a new one.
  pub async fn checked(mut self, profile: &BrowserProfile) -> Result<Self, String> {
    let given = |id: &Option<String>| id.as_deref().is_some_and(|id| !id.is_empty());
    if given(&self.proxy_id) && given(&self.vpn_id) {
      return Err("Cannot set both proxy_id and vpn_id".to_string());
    }
    if let Some(name) = self.name.take() {
      let name = checked_name(&name)?;
      let taken = ProfileManager::instance()
        .list_profiles()
        .map_err(|e| crate::backend_error_with_detail("INTERNAL_ERROR", e))?
        .iter()
        .any(|p| p.id != profile.id && p.name.to_lowercase() == name.to_lowercase());
      if taken {
        return Err(
          json!({ "code": "PROFILE_NAME_EXISTS", "params": { "name": name } }).to_string(),
        );
      }
      self.name = Some(name);
    }
    if let Some(version) = &self.version {
      checked_version(version, profile)?;
    }
    self.proxy_id = self.proxy_id.map(checked_proxy_id).transpose()?;
    self.vpn_id = self.vpn_id.map(checked_vpn_id).transpose()?;
    if let Some(config) = self.camoufox_config.take() {
      only_for("camoufox", &profile.browser, "camoufox_config")?;
      self.camoufox_config = Some(checked_camoufox_config(config)?);
    }
    if let Some(language) = self.language.take() {
      self.language = Some(checked_language(&language, &profile.browser)?);
    }
    self.bookmarks = self
      .bookmarks
      .map(crate::group_bookmarks::validate)
      .transpose()?;
    self.tags = self.tags.map(checked_tags).transpose()?;
    if let Some(args) = self.launch_args.take() {
      let args = crate::wayfern_manager::checked_launch_args(&args).await?;
      if !args.is_empty() {
        only_for("wayfern", &profile.browser, "launch_args")?;
      }
      self.launch_args = (profile.browser == "wayfern").then_some(args);
    }
    if let Some(mode) = self.sync_mode.as_deref() {
      if !matches!(mode, "Disabled" | "Regular" | "Encrypted") {
        return Err(json!({ "code": "SYNC_MODE_INVALID", "params": { "mode": mode } }).to_string());
      }
    }
    if let Some(Some(note)) = self.patch.note.take_if(|note| note.is_some()) {
      self.patch.note = Some(Some(checked_note(note)?));
    }
    if self.patch.save_traffic.is_some() && profile.browser != "fury" {
      only_for("camoufox", &profile.browser, "save_traffic")?;
    }
    if self.patch.clear_on_close == Some(true) && (profile.ephemeral || profile.password_protected)
    {
      return Err(code("CLEAR_ON_CLOSE_UNAVAILABLE"));
    }
    self.patch = self.patch.validated()?;
    if let Some(Some(group_id)) = &self.patch.extension_group_id {
      crate::extension_manager::EXTENSION_MANAGER
        .lock()
        .map_err(|_| code("INTERNAL_ERROR"))?
        .validate_group_compatibility(group_id, &profile.browser)
        .map_err(|e| e.to_string())?;
    }
    Ok(self)
  }

  /// Whether the edit changes what a running browser was started with and
  /// saves back when it stops.
  fn needs_stopped(&self, profile: &BrowserProfile) -> bool {
    self.version.as_ref().is_some_and(|v| *v != profile.version)
      || self.camoufox_config.is_some()
      || self.language.is_some()
      || self
        .patch
        .group_id
        .as_ref()
        .is_some_and(|group| *group != profile.group_id)
  }

  /// Change one profile. Returns the names of what changed.
  fn apply_to(&self, profile: &mut BrowserProfile) -> Vec<&'static str> {
    let before = profile.clone();
    if let Some(name) = &self.name {
      profile.name = name.clone();
    }
    if let Some(version) = &self.version {
      profile.version = version.clone();
      profile.release_type = "stable".to_string();
    }
    let id = |id: &String| Some(id.clone()).filter(|id| !id.is_empty());
    if let Some(proxy_id) = &self.proxy_id {
      profile.proxy_id = id(proxy_id);
      if profile.proxy_id.is_some() {
        profile.vpn_id = None;
      }
    }
    if let Some(vpn_id) = &self.vpn_id {
      profile.vpn_id = id(vpn_id);
      if profile.vpn_id.is_some() {
        profile.proxy_id = None;
      }
    }
    if let Some(config) = &self.camoufox_config {
      profile.camoufox_config = Some(config.clone());
    }
    if let Some(language) = &self.language {
      let language = Some(language.clone());
      if profile.browser == "fury" {
        let config = profile.fury_config.clone().unwrap_or_default().completed();
        profile.fury_config = Some(crate::fury::config::FuryConfig { language, ..config });
      } else {
        let config = profile.camoufox_config.get_or_insert_with(Default::default);
        config.language = language;
      }
    }
    if let Some(bookmarks) = &self.bookmarks {
      profile.managed_bookmarks = Some(bookmarks.clone());
    }
    if let Some(tags) = &self.tags {
      profile.tags = tags.clone();
    }
    if let Some(args) = &self.launch_args {
      let config = profile.wayfern_config.get_or_insert_with(Default::default);
      config.launch_args = args.clone();
    }
    self.patch.apply_to(profile);
    changed_fields(&before, profile)
  }

  /// Save a checked edit: one write, then what follows from it. Returns the
  /// profile as it is stored afterwards.
  pub fn save(&self, profile_id: &uuid::Uuid) -> Result<BrowserProfile, String> {
    let mut changed = Vec::new();
    let profile = ProfileManager::instance()
      .update_stored(profile_id, |stored| {
        changed = self.apply_to(stored);
        if changed.iter().any(|field| *field != "version") {
          stored.updated_at = Some(crate::proxy_manager::edit_stamp(stored.updated_at));
        }
        !changed.is_empty()
      })
      .map_err(|e| crate::wrap_backend_error(e, "Failed to save profile"))?;
    if !changed.is_empty() {
      self.announce(&profile, &changed);
    }
    Ok(profile)
  }

  fn announce(&self, profile: &BrowserProfile, changed: &[&str]) {
    crate::sync::queue_profile_sync_if_eligible(profile);
    if changed.contains(&"name") {
      super::manager::report_team_edit(profile, "profile.rename", &["name"]);
    }
    let settings: Vec<&str> = changed
      .iter()
      .copied()
      .filter(|field| !matches!(*field, "name" | "version"))
      .collect();
    if !settings.is_empty() {
      super::manager::report_team_edit(profile, "profile.update", &settings);
    }
    if changed
      .iter()
      .any(|field| matches!(*field, "proxy" | "vpn"))
    {
      // The cookie bot refuses a run on a profile with no exit, by what this
      // computer last told it.
      crate::cookie_bot::report_profile_state(profile);
    }
    if profile.is_sync_enabled() {
      share_route(profile);
      ProfileManager::sync_patched_groups(&self.patch);
    }
    let _ = crate::events::emit("profile-updated", profile);
    let _ = crate::events::emit_empty("profiles-changed");
  }
}

/// A synced profile needs its proxy or VPN on the other computers too.
fn share_route(profile: &BrowserProfile) {
  let (proxy_id, vpn_id) = (profile.proxy_id.clone(), profile.vpn_id.clone());
  tauri::async_runtime::spawn(async move {
    let scheduler = crate::sync::get_global_scheduler();
    if let Some(id) = proxy_id {
      let _ = crate::sync::enable_proxy_sync_if_needed(&id).await;
      if let Some(scheduler) = &scheduler {
        scheduler.queue_proxy_sync(id).await;
      }
    }
    if let Some(id) = vpn_id {
      let _ = crate::sync::enable_vpn_sync_if_needed(&id).await;
      if let Some(scheduler) = &scheduler {
        scheduler.queue_vpn_sync(id).await;
      }
    }
  });
}

/// The team log's names of the fields that differ.
fn changed_fields(before: &BrowserProfile, after: &BrowserProfile) -> Vec<&'static str> {
  let (Ok(before), Ok(after)) = (serde_json::to_value(before), serde_json::to_value(after)) else {
    return vec!["fingerprint"];
  };
  let mut names: Vec<&'static str> = [
    ("name", "name"),
    ("version", "version"),
    ("release_type", "version"),
    ("proxy_id", "proxy"),
    ("vpn_id", "vpn"),
    ("camoufox_config", "fingerprint"),
    ("wayfern_config", "fingerprint"),
    ("fury_config", "fingerprint"),
    ("managed_bookmarks", "bookmarks"),
    ("tags", "tags"),
    ("note", "note"),
    ("group_id", "group"),
    ("extension_group_id", "extension_group"),
    ("status_id", "status"),
    ("dns_blocklist", "dns_blocklist"),
    ("dns_server", "dns_server"),
    ("proxy_bypass_rules", "proxy_bypass_rules"),
    ("start_urls", "start_urls"),
    ("startup_mode", "start_urls"),
    ("launch_hook", "launch_hook"),
    ("clear_on_close", "clear_on_close"),
  ]
  .into_iter()
  .filter(|(field, _)| before.get(field) != after.get(field))
  .map(|(_, name)| name)
  .collect();
  names.dedup();
  names
}

/// Check an edit and apply it whole, or change nothing.
pub async fn apply(
  app_handle: &tauri::AppHandle,
  profile_id: &str,
  edit: ProfileEdit,
) -> Result<BrowserProfile, String> {
  let manager = ProfileManager::instance();
  let profile = manager
    .find_profile(profile_id)
    .map_err(|e| e.to_string())?;
  let edit = edit.checked(&profile).await?;
  if edit.needs_stopped(&profile)
    && manager
      .check_browser_status(app_handle.clone(), &profile)
      .await
      .map_err(|e| crate::wrap_backend_error(e, "Failed to check the browser"))?
  {
    return Err(code("PROFILE_RUNNING"));
  }
  // First, because it can still refuse (no server, no password), and then
  // nothing else may have changed.
  if let Some(mode) = edit.sync_mode.clone() {
    crate::sync::set_profile_sync_mode(app_handle.clone(), profile.id.to_string(), mode).await?;
  }
  edit.save(&profile.id)
}

#[cfg(test)]
mod tests {
  use super::*;

  struct Store {
    _root: tempfile::TempDir,
    _data: crate::app_dirs::TestDirGuard,
    _cache: crate::app_dirs::TestDirGuard,
  }

  fn store() -> Store {
    let root = tempfile::tempdir().unwrap();
    let data = crate::app_dirs::set_test_data_dir(root.path().join("data"));
    let cache = crate::app_dirs::set_test_cache_dir(root.path().join("cache"));
    Store {
      _root: root,
      _data: data,
      _cache: cache,
    }
  }

  fn stored_profile(name: &str) -> BrowserProfile {
    let profile = BrowserProfile {
      id: uuid::Uuid::new_v4(),
      name: name.to_string(),
      browser: "camoufox".to_string(),
      version: "1".to_string(),
      tags: vec!["old".to_string()],
      updated_at: Some(1),
      ..Default::default()
    };
    ProfileManager::instance().save_profile(&profile).unwrap();
    profile
  }

  fn read(profile: &BrowserProfile) -> serde_json::Value {
    let stored = ProfileManager::instance()
      .find_profile(&profile.id.to_string())
      .unwrap();
    serde_json::to_value(stored).unwrap()
  }

  fn code_of(error: &str) -> String {
    serde_json::from_str::<serde_json::Value>(error)
      .ok()
      .and_then(|value| value["code"].as_str().map(str::to_string))
      .unwrap_or_else(|| error.to_string())
  }

  fn config(value: serde_json::Value) -> CamoufoxConfig {
    serde_json::from_value(value).unwrap()
  }

  /// Checked and saved the way `apply` does it once the browser is stopped.
  async fn edited(profile: &BrowserProfile, edit: ProfileEdit) -> Result<BrowserProfile, String> {
    edit.checked(profile).await?.save(&profile.id)
  }

  #[tokio::test]
  async fn one_bad_value_leaves_the_whole_profile_as_it_was() {
    let _store = store();
    let profile = stored_profile("Before");
    let taken = stored_profile("Taken");
    let before = read(&profile);
    let good = || ProfileEdit {
      name: Some("After".into()),
      tags: Some(vec!["new".into()]),
      ..Default::default()
    };
    let refused: Vec<(ProfileEdit, &str)> = vec![
      (
        ProfileEdit {
          sync_mode: Some("bad".into()),
          ..good()
        },
        "SYNC_MODE_INVALID",
      ),
      (
        ProfileEdit {
          proxy_id: Some("nope".into()),
          ..good()
        },
        "PROXY_NOT_FOUND",
      ),
      (
        ProfileEdit {
          vpn_id: Some("nope".into()),
          ..good()
        },
        "VPN_NOT_FOUND",
      ),
      (
        ProfileEdit {
          patch: ProfilePatch {
            group_id: Some(Some("nope".into())),
            ..Default::default()
          },
          ..good()
        },
        "GROUP_NOT_FOUND",
      ),
      (
        ProfileEdit {
          patch: ProfilePatch {
            launch_hook: Some(Some("ftp://example.com".into())),
            ..Default::default()
          },
          ..good()
        },
        "INVALID_LAUNCH_HOOK_URL",
      ),
      (
        ProfileEdit {
          camoufox_config: Some(config(json!({ "fingerprint": "not json" }))),
          ..good()
        },
        "FINGERPRINT_INVALID",
      ),
      (
        ProfileEdit {
          camoufox_config: Some(config(json!({ "os": "android" }))),
          ..good()
        },
        "FINGERPRINT_OS_INVALID",
      ),
      (
        ProfileEdit {
          language: Some("(ru)".into()),
          ..good()
        },
        "LANGUAGE_INVALID",
      ),
      (
        ProfileEdit {
          bookmarks: Some(vec![GroupBookmark {
            title: "Mail".into(),
            url: "file:///etc/hosts".into(),
            folder: None,
          }]),
          ..good()
        },
        "URL_SCHEME_NOT_ALLOWED",
      ),
      (
        ProfileEdit {
          launch_args: Some(vec!["--mute-audio".into()]),
          ..good()
        },
        "ENGINE_SETTING_UNSUPPORTED",
      ),
      (
        ProfileEdit {
          name: Some(taken.name.to_uppercase()),
          ..good()
        },
        "PROFILE_NAME_EXISTS",
      ),
    ];
    for (edit, wanted) in refused {
      let error = edited(&profile, edit).await.unwrap_err();
      assert_eq!(code_of(&error), wanted);
      assert_eq!(read(&profile), before, "{wanted}");
    }
  }

  #[tokio::test]
  async fn saving_traffic_is_refused_where_the_browser_has_no_such_switch() {
    let _store = store();
    for (browser, refusal) in [
      ("camoufox", None),
      ("fury", None),
      ("wayfern", Some("ENGINE_SETTING_UNSUPPORTED".to_string())),
    ] {
      let profile = BrowserProfile {
        browser: browser.to_string(),
        ..stored_profile(browser)
      };
      let edit = ProfileEdit {
        patch: ProfilePatch {
          save_traffic: Some(true),
          ..Default::default()
        },
        ..Default::default()
      };
      let error = edit.checked(&profile).await.err();
      assert_eq!(error.as_deref().map(code_of), refusal, "{browser}");
    }
  }

  #[tokio::test]
  async fn an_edit_saves_every_field_at_once_and_counts_as_one_change() {
    let _store = store();
    let profile = stored_profile("Before");
    let saved = edited(
      &profile,
      ProfileEdit {
        name: Some("  After ".into()),
        tags: Some(vec![" new ".into(), "new".into(), " ".into()]),
        language: Some("de_DE".into()),
        bookmarks: Some(vec![GroupBookmark {
          title: "Mail".into(),
          url: "https://mail.example".into(),
          folder: None,
        }]),
        camoufox_config: Some(config(json!({ "os": "", "fingerprint": " " }))),
        patch: ProfilePatch {
          note: Some(Some("A note".into())),
          start_urls: Some(vec!["example.com".into()]),
          ..Default::default()
        },
        ..Default::default()
      },
    )
    .await
    .unwrap();
    assert_eq!(saved.name, "After");
    assert_eq!(saved.tags, ["new"]);
    assert_eq!(saved.note.as_deref(), Some("A note"));
    assert_eq!(saved.start_urls, ["https://example.com/"]);
    let camoufox = saved.camoufox_config.as_ref().unwrap();
    assert_eq!((&camoufox.os, &camoufox.fingerprint), (&None, &None));
    assert_eq!(camoufox.language.as_deref(), Some("de-DE"));
    assert_eq!(saved.managed_bookmarks.as_ref().map(Vec::len), Some(1));
    assert!(saved.updated_at > Some(1));
    assert_eq!(read(&profile), serde_json::to_value(&saved).unwrap());

    let same = edited(
      &saved,
      ProfileEdit {
        name: Some("After".into()),
        ..Default::default()
      },
    )
    .await
    .unwrap();
    assert_eq!(same.updated_at, saved.updated_at, "nothing changed");
  }

  #[tokio::test]
  async fn detaching_one_route_leaves_the_other_and_taking_one_replaces_it() {
    let _store = store();
    let profile = BrowserProfile {
      vpn_id: Some("v1".into()),
      ..stored_profile("Routed")
    };
    ProfileManager::instance().save_profile(&profile).unwrap();
    let detach_proxy = ProfileEdit {
      proxy_id: Some(String::new()),
      ..Default::default()
    };
    let kept = edited(&profile, detach_proxy).await.unwrap();
    assert_eq!(kept.vpn_id.as_deref(), Some("v1"));

    let proxy = ProfileEdit {
      proxy_id: Some(crate::proxy_manager::CLOUD_PROXY_ID.into()),
      vpn_id: Some(String::new()),
      ..Default::default()
    };
    let moved = edited(&profile, proxy).await.unwrap();
    assert_eq!(
      moved.proxy_id.as_deref(),
      Some(crate::proxy_manager::CLOUD_PROXY_ID)
    );
    assert_eq!(moved.vpn_id, None);

    let both = ProfileEdit {
      proxy_id: Some("p".into()),
      vpn_id: Some("v".into()),
      ..Default::default()
    };
    assert!(edited(&profile, both).await.is_err());
  }

  #[test]
  fn names_and_tags_have_something_to_read_and_an_end() {
    for blank in [
      "",
      "   ",
      "\u{200b}\u{200d}",
      "\u{3164}",
      "\u{2066}\u{2069}\n",
    ] {
      assert_eq!(
        code_of(&checked_name(blank).unwrap_err()),
        "NAME_CANNOT_BE_EMPTY",
        "{blank:?}"
      );
    }
    assert_eq!(checked_name(" Анна \u{1f600} ").unwrap(), "Анна \u{1f600}");
    assert_eq!(
      code_of(&checked_name(&"a".repeat(MAX_NAME_CHARS + 1)).unwrap_err()),
      "NAME_TOO_LONG"
    );
    assert_eq!(
      code_of(&checked_tags(vec!["a".repeat(MAX_TAG_CHARS + 1)]).unwrap_err()),
      "TAG_TOO_LONG"
    );
    let many = (0..=MAX_TAGS).map(|n| n.to_string()).collect();
    assert_eq!(code_of(&checked_tags(many).unwrap_err()), "TAGS_TOO_MANY");
  }

  #[test]
  fn only_what_a_running_browser_holds_waits_for_it_to_stop() {
    let profile = BrowserProfile {
      group_id: Some("g1".into()),
      version: "1".into(),
      ..Default::default()
    };
    let group = |id: Option<&str>| ProfileEdit {
      patch: ProfilePatch {
        group_id: Some(id.map(str::to_string)),
        ..Default::default()
      },
      ..Default::default()
    };
    assert!(group(None).needs_stopped(&profile));
    assert!(!group(Some("g1")).needs_stopped(&profile));
    let tags = ProfileEdit {
      tags: Some(vec!["a".into()]),
      ..Default::default()
    };
    assert!(!tags.needs_stopped(&profile));
  }
}
