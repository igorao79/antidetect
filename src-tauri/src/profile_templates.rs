//! Profile templates: saved settings that new profiles are made from, one at a
//! time or many at once. A template never holds a device: every profile made
//! from it gets its own.
//!
//! The fork adds Camoufox: a template names its engine and carries that
//! engine's settings, and the templates the fork kept before this module
//! (the create dialog's own JSON, in the same file) are read into it once.

use crate::camoufox_manager::CamoufoxConfig;
use crate::fury::FuryConfig;
use crate::profile::patch::ProfilePatch;
use crate::profile::{BrowserProfile, ProfileManager};
use crate::sync::config_entities::{self, ConfigEntity, ConfigKind, ConfigStore};
use crate::wayfern_manager::WayfernConfig;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_TEMPLATES: usize = 100;
const MAX_NAME_CHARS: usize = 60;
/// The most profiles one bulk creation makes.
pub const MAX_BULK_CREATE: u32 = 100;

#[derive(Debug, Clone, Serialize, Deserialize, Default, utoipa::ToSchema)]
pub struct TemplateSettings {
  /// What the profiles made from the template are named after.
  #[serde(default)]
  pub name_prefix: Option<String>,
  #[serde(default)]
  pub proxy_id: Option<String>,
  #[serde(default)]
  pub vpn_id: Option<String>,
  /// Proxies to spread new profiles across, one each in turn. Wins over
  /// `proxy_id` when not empty.
  #[serde(default)]
  pub proxy_ids: Vec<String>,
  #[serde(default)]
  pub group_id: Option<String>,
  #[serde(default)]
  pub tags: Vec<String>,
  #[serde(default)]
  pub status_id: Option<String>,
  #[serde(default)]
  pub note: Option<String>,
  #[serde(default)]
  pub extension_group_id: Option<String>,
  #[serde(default)]
  pub dns_blocklist: Option<String>,
  #[serde(default)]
  pub dns_server: Option<String>,
  #[serde(default)]
  pub proxy_bypass_rules: Vec<String>,
  #[serde(default)]
  pub start_urls: Vec<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub startup_mode: Option<crate::profile::startup::Mode>,
  #[serde(default)]
  pub launch_hook: Option<String>,
  #[serde(default)]
  pub ephemeral: bool,
  #[serde(default)]
  pub clear_on_close: bool,
  /// Fingerprint settings (OS, screen bounds, WebRTC, images, WebGL,
  /// session restore, launch arguments). The device fields are always empty.
  #[serde(default)]
  #[schema(value_type = Option<Object>)]
  pub wayfern_config: Option<WayfernConfig>,
  /// The engine the profiles are made with (fork): "camoufox", "fury" or "wayfern".
  /// A template without one is a Wayfern template, as upstream's are.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub browser: Option<String>,
  /// Camoufox fingerprint settings (fork). The fingerprint itself is always
  /// empty.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[schema(value_type = Option<Object>)]
  pub camoufox_config: Option<CamoufoxConfig>,
  /// Fury settings (fork). The seed and the machine are always empty.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[schema(value_type = Option<Object>)]
  pub fury_config: Option<FuryConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ProfileTemplate {
  pub id: String,
  pub name: String,
  #[serde(default)]
  pub settings: TemplateSettings,
  #[serde(default)]
  pub position: u64,
  #[serde(default)]
  pub updated_at: u64,
  /// What a newer version added; kept as it came.
  #[serde(flatten)]
  #[schema(ignore)]
  pub extra: crate::unknown_fields::UnknownFields,
}

static STORE: ConfigStore<ProfileTemplate> = ConfigStore::new(TEMPLATES_FILE);
const TEMPLATES_FILE: &str = "profile_templates.json";
static FORK_TEMPLATES_READ: std::sync::Once = std::sync::Once::new();

impl ConfigEntity for ProfileTemplate {
  const KIND: ConfigKind = ConfigKind::Template;
  fn id(&self) -> &str {
    &self.id
  }
  fn updated_at(&self) -> u64 {
    self.updated_at
  }
  fn store() -> &'static ConfigStore<Self> {
    FORK_TEMPLATES_READ.call_once(|| read_fork_templates(&crate::app_dirs::data_subdir()));
    &STORE
  }
}

/// The templates the fork kept before this module: a bare list in the same
/// file, each holding the create dialog's choices as it wrote them. They are
/// rewritten in this module's form so neither side loses them.
fn read_fork_templates(data_dir: &std::path::Path) {
  let path = data_dir.join(TEMPLATES_FILE);
  let Ok(content) = std::fs::read_to_string(&path) else {
    return;
  };
  let Ok(serde_json::Value::Array(old)) = serde_json::from_str::<serde_json::Value>(&content)
  else {
    return;
  };
  let items: Vec<ProfileTemplate> = old
    .iter()
    .enumerate()
    .filter_map(|(position, old)| {
      Some(ProfileTemplate {
        id: old.get("id")?.as_str()?.to_string(),
        name: old.get("name")?.as_str()?.to_string(),
        settings: fork_settings(old.get("settings")?),
        position: position as u64,
        updated_at: old.get("updated_at").and_then(|v| v.as_u64()).unwrap_or(0),
        extra: Default::default(),
      })
    })
    .collect();
  let rewritten = serde_json::json!({ "items": items });
  match serde_json::to_vec_pretty(&rewritten)
    .map_err(|e| e.to_string())
    .and_then(|json| crate::app_dirs::write_owner_only(&path, &json).map_err(|e| e.to_string()))
  {
    Ok(()) => log::info!("Profile templates rewritten count={}", items.len()),
    Err(e) => log::warn!("Profile templates not rewritten err=\"{e}\""),
  }
}

/// One template's settings as the fork's create dialog wrote them.
fn fork_settings(old: &serde_json::Value) -> TemplateSettings {
  let text = |key: &str| {
    old
      .get(key)
      .and_then(|v| v.as_str())
      .map(str::trim)
      .filter(|v| !v.is_empty())
      .map(str::to_string)
  };
  // The dialog selected a VPN as `vpn-<id>` in the proxy field.
  let route = text("proxyId");
  let vpn_id = route
    .as_deref()
    .and_then(|r| r.strip_prefix("vpn-"))
    .map(str::to_string);
  let proxy_id = route.filter(|_| vpn_id.is_none());
  let browser = text("engine").unwrap_or_else(|| "camoufox".to_string());
  TemplateSettings {
    proxy_id,
    vpn_id,
    extension_group_id: text("extensionGroupId"),
    dns_blocklist: text("dnsBlocklist"),
    launch_hook: text("launchHook"),
    ephemeral: old
      .get("ephemeral")
      .and_then(|v| v.as_bool())
      .unwrap_or(false),
    camoufox_config: (browser == "camoufox")
      .then(|| old.get("camoufoxConfig").cloned())
      .flatten()
      .and_then(|v| serde_json::from_value(v).ok())
      .map(portable_camoufox),
    wayfern_config: (browser == "wayfern")
      .then(|| old.get("wayfernConfig").cloned())
      .flatten()
      .and_then(|v| serde_json::from_value(v).ok())
      .map(portable),
    browser: Some(browser),
    ..Default::default()
  }
}

fn code(code: &str) -> String {
  crate::backend_error(code)
}

fn trimmed(value: Option<String>) -> Option<String> {
  value
    .map(|v| v.trim().to_string())
    .filter(|v| !v.is_empty())
}

fn checked_name(name: &str) -> Result<String, String> {
  let name = name.trim();
  if name.is_empty() {
    return Err(code("NAME_CANNOT_BE_EMPTY"));
  }
  if name.chars().count() > MAX_NAME_CHARS {
    return Err(code("TEMPLATE_NAME_TOO_LONG"));
  }
  Ok(name.to_string())
}

/// What describes a kind of device, never one device: the fields that
/// identify a device, and a camera file that only exists on this computer,
/// stay out of a template.
fn portable(mut config: WayfernConfig) -> WayfernConfig {
  config.fingerprint = None;
  config.identity_id = None;
  config.identity_baseline = None;
  config.identity_overrides = None;
  config.persona = None;
  config.location = None;
  config.geo_proxy_signature = None;
  config.proxy = None;
  config.camera_file = None;
  config.camera_crop = None;
  config
}

/// The Camoufox counterpart of [`portable`]: no fingerprint (it holds the
/// seeds) and no proxy, which the profile takes from its own settings.
fn portable_camoufox(mut config: CamoufoxConfig) -> CamoufoxConfig {
  config.fingerprint = None;
  config.proxy = None;
  config
}

/// The Fury counterpart of [`portable`]: no seed and no machine.
fn portable_fury(config: FuryConfig) -> FuryConfig {
  FuryConfig {
    seed: None,
    persona: None,
    language: trimmed(config.language),
    ..config
  }
}

impl TemplateSettings {
  /// The engine the profiles are made with.
  pub(crate) fn engine(&self) -> &str {
    self.browser.as_deref().unwrap_or("wayfern")
  }

  /// Every value checked and in its stored form.
  pub async fn checked(self) -> Result<Self, String> {
    let name_prefix = trimmed(self.name_prefix);
    if name_prefix
      .as_ref()
      .is_some_and(|prefix| prefix.chars().count() > MAX_NAME_CHARS)
    {
      return Err(code("TEMPLATE_NAME_TOO_LONG"));
    }
    let proxy_id = trimmed(self.proxy_id);
    let vpn_id = trimmed(self.vpn_id);
    let mut proxy_ids: Vec<String> = Vec::new();
    for id in self.proxy_ids {
      let id = id.trim().to_string();
      if !id.is_empty() && !proxy_ids.contains(&id) {
        proxy_ids.push(id);
      }
    }
    if vpn_id.is_some() && (proxy_id.is_some() || !proxy_ids.is_empty()) {
      return Err(code("PROXY_AND_VPN_MUTUALLY_EXCLUSIVE"));
    }

    let checked = ProfilePatch {
      status_id: Some(self.status_id),
      tags_add: self.tags,
      note: Some(self.note),
      group_id: Some(self.group_id),
      extension_group_id: Some(self.extension_group_id),
      dns_blocklist: Some(self.dns_blocklist),
      dns_server: Some(self.dns_server),
      proxy_bypass_rules: Some(self.proxy_bypass_rules),
      start_urls: Some(self.start_urls),
      launch_hook: Some(self.launch_hook),
      ..Default::default()
    }
    .validated()?;

    if self.startup_mode == Some(crate::profile::startup::Mode::Pages)
      && checked.start_urls.as_ref().is_none_or(Vec::is_empty)
    {
      return Err(code("START_URL_INVALID"));
    }
    let browser = match self.browser.as_deref().map(str::trim) {
      None | Some("") => None,
      Some(engine @ ("camoufox" | "fury" | "wayfern")) => Some(engine.to_string()),
      Some(_) => return Err(code("TEMPLATE_ENGINE_UNSUPPORTED")),
    };
    let camoufox = browser.as_deref() == Some("camoufox");
    let wayfern = matches!(browser.as_deref(), None | Some("wayfern"));
    let mut wayfern_config = self.wayfern_config.map(portable).filter(|_| wayfern);
    if let Some(config) = wayfern_config.as_mut() {
      config.launch_args = crate::wayfern_manager::checked_launch_args(&config.launch_args).await?;
    }
    let camoufox_config = self
      .camoufox_config
      .map(portable_camoufox)
      .filter(|_| camoufox);
    let fury_config = self
      .fury_config
      .map(portable_fury)
      .filter(|_| browser.as_deref() == Some("fury"));

    Ok(Self {
      name_prefix,
      proxy_id,
      vpn_id,
      proxy_ids,
      group_id: checked.group_id.flatten(),
      tags: checked.tags_add,
      status_id: checked.status_id.flatten(),
      note: trimmed(checked.note.flatten()),
      extension_group_id: checked.extension_group_id.flatten(),
      dns_blocklist: checked.dns_blocklist.flatten(),
      dns_server: checked.dns_server.flatten(),
      proxy_bypass_rules: checked.proxy_bypass_rules.unwrap_or_default(),
      start_urls: checked.start_urls.unwrap_or_default(),
      startup_mode: self.startup_mode,
      launch_hook: checked.launch_hook.flatten(),
      ephemeral: self.ephemeral,
      // An ephemeral profile keeps nothing, so there is nothing to clear.
      clear_on_close: self.clear_on_close && !self.ephemeral,
      wayfern_config,
      browser,
      camoufox_config,
      fury_config,
    })
  }

  /// The settings profile creation takes no value for, set right after it.
  pub(crate) fn after_creation(&self) -> ProfilePatch {
    ProfilePatch {
      status_id: self.status_id.clone().map(Some),
      tags_add: self.tags.clone(),
      note: self.note.clone().map(Some),
      extension_group_id: self.extension_group_id.clone().map(Some),
      proxy_bypass_rules: (!self.proxy_bypass_rules.is_empty())
        .then(|| self.proxy_bypass_rules.clone()),
      start_urls: (!self.start_urls.is_empty()).then(|| self.start_urls.clone()),
      restore_session: match self.startup_mode {
        Some(crate::profile::startup::Mode::Session) => Some(true),
        Some(crate::profile::startup::Mode::Blank) => Some(false),
        _ => None,
      },
      clear_on_close: self.clear_on_close.then_some(true),
      ..Default::default()
    }
  }

  /// A profile's settings, without its name, its note or its device: those
  /// belong to that one profile.
  fn from_profile(profile: &BrowserProfile) -> Self {
    Self {
      name_prefix: None,
      proxy_id: profile.proxy_id.clone(),
      vpn_id: profile.vpn_id.clone(),
      proxy_ids: Vec::new(),
      group_id: profile.group_id.clone(),
      tags: profile.tags.clone(),
      status_id: profile.status_id.clone(),
      note: None,
      extension_group_id: profile.extension_group_id.clone(),
      dns_blocklist: profile.dns_blocklist.clone(),
      dns_server: profile.dns_server.clone(),
      proxy_bypass_rules: profile.proxy_bypass_rules.clone(),
      start_urls: profile.start_urls.clone(),
      startup_mode: profile.startup_mode,
      launch_hook: profile.launch_hook.clone(),
      ephemeral: profile.ephemeral,
      clear_on_close: profile.clear_on_close,
      wayfern_config: profile.wayfern_config.clone().map(portable),
      browser: Some(profile.browser.clone()),
      camoufox_config: profile.camoufox_config.clone().map(portable_camoufox),
      fury_config: profile.fury_config.clone().map(portable_fury),
    }
  }
}

pub fn list() -> Vec<ProfileTemplate> {
  let mut templates = ProfileTemplate::store().list();
  templates.sort_by(|a, b| {
    a.position
      .cmp(&b.position)
      .then_with(|| a.name.cmp(&b.name))
  });
  templates
}

pub fn get(template_id: &str) -> Result<ProfileTemplate, String> {
  ProfileTemplate::store()
    .get(template_id)
    .ok_or_else(|| code("TEMPLATE_NOT_FOUND"))
}

pub async fn create(name: &str, settings: TemplateSettings) -> Result<ProfileTemplate, String> {
  let name = checked_name(name)?;
  let settings = settings.checked().await?;
  let template = ProfileTemplate::store().mutate(|templates| {
    if templates.len() >= MAX_TEMPLATES {
      return Err(code("TEMPLATE_LIMIT_REACHED"));
    }
    if templates.iter().any(|t| t.name.eq_ignore_ascii_case(&name)) {
      return Err(code("TEMPLATE_EXISTS"));
    }
    let template = ProfileTemplate {
      id: uuid::Uuid::new_v4().to_string(),
      name,
      settings,
      position: templates.iter().map(|t| t.position + 1).max().unwrap_or(0),
      updated_at: crate::proxy_manager::now_secs(),
      extra: Default::default(),
    };
    templates.push(template.clone());
    Ok(template)
  })?;
  config_entities::changed_locally::<ProfileTemplate>(&template.id);
  config_entities::report_edit::<ProfileTemplate>("template.create", &template.id, &template.name);
  log::info!("Template created template={}", template.id);
  Ok(template)
}

pub async fn update(
  template_id: &str,
  name: &str,
  settings: TemplateSettings,
) -> Result<ProfileTemplate, String> {
  let name = checked_name(name)?;
  let settings = settings.checked().await?;
  let template = ProfileTemplate::store().mutate(|templates| {
    if templates
      .iter()
      .any(|t| t.id != template_id && t.name.eq_ignore_ascii_case(&name))
    {
      return Err(code("TEMPLATE_EXISTS"));
    }
    let template = templates
      .iter_mut()
      .find(|t| t.id == template_id)
      .ok_or_else(|| code("TEMPLATE_NOT_FOUND"))?;
    template.name = name;
    template.settings = settings;
    template.updated_at = crate::proxy_manager::edit_stamp(template.updated_at);
    Ok(template.clone())
  })?;
  config_entities::changed_locally::<ProfileTemplate>(&template.id);
  config_entities::report_edit::<ProfileTemplate>("template.update", &template.id, &template.name);
  Ok(template)
}

pub fn delete(template_id: &str) -> Result<(), String> {
  let removed = ProfileTemplate::store().mutate(|templates| {
    let removed = templates.iter().find(|t| t.id == template_id).cloned();
    templates.retain(|t| t.id != template_id);
    Ok(removed)
  })?;
  let Some(removed) = removed else {
    return Err(code("TEMPLATE_NOT_FOUND"));
  };
  config_entities::deleted_locally::<ProfileTemplate>(template_id, removed.updated_at);
  config_entities::report_edit::<ProfileTemplate>("template.delete", template_id, &removed.name);
  log::info!("Template deleted template={template_id}");
  Ok(())
}

/// Take a template out for the trash, without the side effects of a delete.
pub fn take_for_trash(template_id: &str) -> Result<ProfileTemplate, String> {
  ProfileTemplate::store().mutate(|templates| {
    let position = templates
      .iter()
      .position(|t| t.id == template_id)
      .ok_or_else(|| code("TEMPLATE_NOT_FOUND"))?;
    Ok(templates.remove(position))
  })
}

/// Put back a template the trash kept. `false`, with nothing written, when a
/// template with its id exists.
pub fn restore_from_trash(template: ProfileTemplate) -> Result<bool, String> {
  ProfileTemplate::store().mutate(|templates| {
    if templates.iter().any(|t| t.id == template.id) {
      return Ok(false);
    }
    if templates.len() >= MAX_TEMPLATES {
      return Err(code("TEMPLATE_LIMIT_REACHED"));
    }
    templates.push(template);
    Ok(true)
  })
}

pub async fn save_profile_as_template(
  profile_id: &str,
  name: &str,
) -> Result<ProfileTemplate, String> {
  let profile = ProfileManager::instance()
    .list_profiles()
    .map_err(|e| crate::wrap_backend_error(e, "Failed to list profiles"))?
    .into_iter()
    .find(|profile| profile.id.to_string() == profile_id)
    .ok_or_else(|| code("PROFILE_NOT_FOUND"))?;
  create(name, TemplateSettings::from_profile(&profile)).await
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct BulkCreateResult {
  /// The profiles made, in order.
  #[schema(value_type = Vec<Object>)]
  pub created: Vec<BrowserProfile>,
  /// Why creation stopped before the count was reached: an error code JSON,
  /// as the single-profile errors. `None` when it was not stopped by an error.
  pub error: Option<String>,
  /// The person stopped it before the count was reached.
  pub cancelled: bool,
}

#[derive(Clone, Serialize)]
struct BulkCreateProgress {
  done: u32,
  total: u32,
}

static BULK_RUNNING: AtomicBool = AtomicBool::new(false);
static BULK_CANCEL: AtomicBool = AtomicBool::new(false);

/// The one run that makes many profiles, from a template or from a table.
pub(crate) struct BulkRun(());

impl BulkRun {
  pub(crate) fn start() -> Result<Self, String> {
    if BULK_RUNNING.swap(true, Ordering::SeqCst) {
      return Err(code("BULK_CREATE_BUSY"));
    }
    BULK_CANCEL.store(false, Ordering::SeqCst);
    Ok(Self(()))
  }

  pub(crate) fn is_cancelled(&self) -> bool {
    BULK_CANCEL.load(Ordering::SeqCst)
  }
}

impl Drop for BulkRun {
  fn drop(&mut self) {
    BULK_RUNNING.store(false, Ordering::SeqCst);
  }
}

/// The highest N among the names "base N" already in use, 0 with none.
pub(crate) fn highest_number<'a>(base: &str, existing: impl Iterator<Item = &'a str>) -> u64 {
  let prefix = format!("{} ", base.to_lowercase());
  existing
    .filter_map(|name| {
      let lower = name.to_lowercase();
      lower.strip_prefix(prefix.as_str())?.parse::<u64>().ok()
    })
    .max()
    .unwrap_or(0)
}

/// Names for `count` new profiles: the name as it is for one, else the name
/// with numbers that continue after the highest one already in use, so a
/// second batch never collides with the first.
fn names_for(base: &str, count: u32, existing: &[String]) -> Vec<String> {
  if count == 1 {
    return vec![base.to_string()];
  }
  let highest = highest_number(base, existing.iter().map(String::as_str));
  (1..=u64::from(count))
    .map(|n| format!("{base} {}", highest + n))
    .collect()
}

fn latest_version(browser: &str) -> Option<String> {
  let mut versions = crate::downloaded_browsers_registry::DownloadedBrowsersRegistry::instance()
    .get_downloaded_versions(browser);
  versions.sort_by(|a, b| crate::api_client::compare_versions(b, a));
  versions.into_iter().next()
}

/// A template's extension group has to run in the engine the template names.
/// Template creation only checks that the group exists (`ProfilePatch`), so
/// without this a Camoufox template could take a Chromium group and only find
/// out when a profile from it fails to launch.
fn check_extension_group_compatibility(
  browser: &str,
  extension_group_id: Option<&str>,
) -> Result<(), String> {
  let Some(group_id) = extension_group_id.filter(|id| !id.is_empty()) else {
    return Ok(());
  };
  crate::extension_manager::EXTENSION_MANAGER
    .lock()
    .map_err(|_| code("INTERNAL_ERROR"))?
    .validate_group_compatibility(group_id, browser)
    .map_err(|e| crate::coded_failure("EXTENSION_GROUP_CHANGE_FAILED", e))
}

/// The engine these settings make profiles with and its newest installed
/// build, once the rest of the settings are known to suit it.
pub(crate) async fn ready_engine(settings: &TemplateSettings) -> Result<(String, String), String> {
  let browser = settings.engine().to_string();
  check_extension_group_compatibility(&browser, settings.extension_group_id.as_deref())?;
  let version = latest_version(&browser).ok_or_else(|| {
    let name = crate::browser::BrowserType::from_str(&browser)
      .map(|engine| engine.display_name().to_string())
      .unwrap_or_else(|_| browser.clone());
    serde_json::json!({ "code": "BROWSER_NOT_DOWNLOADED", "params": { "browser": name } })
      .to_string()
  })?;
  let os = if browser == "camoufox" {
    settings
      .camoufox_config
      .as_ref()
      .and_then(|c| c.os.as_deref())
  } else {
    settings
      .wayfern_config
      .as_ref()
      .and_then(|c| c.os.as_deref())
  };
  if !crate::cloud_auth::CLOUD_AUTH
    .is_fingerprint_os_allowed(os)
    .await
  {
    return Err(code("FINGERPRINT_REQUIRES_PRO"));
  }
  Ok((browser, version))
}

/// Make `count` profiles with these settings. Everything is checked first,
/// each proxy once; then the profiles are made one by one until the count is
/// reached, an error stops the run, or the person cancels it. What was made
/// before a stop stays.
pub async fn create_profiles(
  app_handle: &tauri::AppHandle,
  settings: TemplateSettings,
  name: &str,
  count: u32,
) -> Result<BulkCreateResult, String> {
  if !(1..=MAX_BULK_CREATE).contains(&count) {
    return Err(
      serde_json::json!({
        "code": "BULK_CREATE_COUNT_INVALID",
        "params": { "max": MAX_BULK_CREATE.to_string() }
      })
      .to_string(),
    );
  }
  let base = name.trim();
  if base.is_empty() {
    return Err(code("NAME_CANNOT_BE_EMPTY"));
  }
  let run = BulkRun::start()?;

  let settings = settings.checked().await?;
  let after = settings.after_creation().validated()?;
  let (browser, version) = ready_engine(&settings).await?;
  let camoufox = browser == "camoufox";
  let routes: Vec<Option<String>> = if settings.proxy_ids.is_empty() {
    vec![settings.proxy_id.clone()]
  } else {
    settings.proxy_ids.iter().cloned().map(Some).collect()
  };
  for proxy_id in &routes {
    crate::validate_profile_network(proxy_id.as_deref(), settings.vpn_id.as_deref()).await?;
  }

  let manager = ProfileManager::instance();
  let existing: Vec<String> = manager
    .list_profiles()
    .map_err(|e| crate::wrap_backend_error(e, "Failed to list profiles"))?
    .into_iter()
    .map(|profile| profile.name)
    .collect();
  let names = names_for(base, count, &existing);

  let started = std::time::Instant::now();
  let mut created = Vec::with_capacity(names.len());
  let mut error = None;
  let mut cancelled = false;
  for (index, name) in names.iter().enumerate() {
    if run.is_cancelled() {
      cancelled = true;
      break;
    }
    let made = manager
      .create_profile_with_group(
        app_handle,
        name,
        &browser,
        &version,
        "stable",
        routes[index % routes.len()].clone(),
        settings.vpn_id.clone(),
        camoufox.then(|| settings.camoufox_config.clone().unwrap_or_default()),
        (browser == "wayfern").then(|| settings.wayfern_config.clone().unwrap_or_default()),
        settings.group_id.clone(),
        settings.ephemeral,
        settings.dns_blocklist.clone(),
        settings.dns_server.clone(),
        settings.launch_hook.clone(),
      )
      .await
      .and_then(|profile| match &settings.fury_config {
        Some(choices) => manager
          .save_fury_choices(profile, choices)
          .map_err(Into::into),
        None => Ok(profile),
      })
      .and_then(|profile| manager.finish_new_profile(profile, &after));
    match made {
      Ok(profile) => created.push(profile),
      Err(e) => {
        error = Some(crate::wrap_backend_error(e, "Failed to create profile"));
        break;
      }
    }
    let progress = BulkCreateProgress {
      done: index as u32 + 1,
      total: count,
    };
    if let Err(e) = crate::events::emit("profiles-bulk-create-progress", progress) {
      log::debug!("Event emit failed event=profiles-bulk-create-progress err=\"{e}\"");
    }
  }

  let elapsed_ms = started.elapsed().as_millis();
  match &error {
    Some(err) => log::warn!(
      "Profiles created in bulk requested={count} created={} elapsed_ms={elapsed_ms} err=\"{err}\"",
      created.len()
    ),
    None => log::info!(
      "Profiles created in bulk requested={count} created={} cancelled={cancelled} elapsed_ms={elapsed_ms}",
      created.len()
    ),
  }
  if created.is_empty() {
    if let Some(error) = error {
      return Err(error);
    }
  }
  Ok(BulkCreateResult {
    created,
    error,
    cancelled,
  })
}

/// Make profiles from a saved template. The name defaults to the template's
/// name prefix, else its name.
pub async fn create_from_template(
  app_handle: &tauri::AppHandle,
  template_id: &str,
  name: Option<&str>,
  count: u32,
) -> Result<BulkCreateResult, String> {
  let template = get(template_id)?;
  let name = name
    .map(str::trim)
    .filter(|name| !name.is_empty())
    .map(str::to_string)
    .or_else(|| template.settings.name_prefix.clone())
    .unwrap_or_else(|| template.name.clone());
  create_profiles(app_handle, template.settings, &name, count).await
}

#[tauri::command]
pub fn list_profile_templates() -> Vec<ProfileTemplate> {
  list()
}

#[tauri::command]
pub async fn create_profile_template(
  name: String,
  settings: TemplateSettings,
) -> Result<ProfileTemplate, String> {
  create(&name, settings).await
}

#[tauri::command]
pub async fn update_profile_template(
  template_id: String,
  name: String,
  settings: TemplateSettings,
) -> Result<ProfileTemplate, String> {
  update(&template_id, &name, settings).await
}

#[tauri::command]
pub fn delete_profile_template(template_id: String) -> Result<(), String> {
  delete(&template_id)
}

#[tauri::command]
pub async fn save_profile_template_from_profile(
  profile_id: String,
  name: String,
) -> Result<ProfileTemplate, String> {
  save_profile_as_template(&profile_id, &name).await
}

#[tauri::command]
pub async fn bulk_create_profiles(
  app_handle: tauri::AppHandle,
  settings: TemplateSettings,
  name: String,
  count: u32,
) -> Result<BulkCreateResult, String> {
  create_profiles(&app_handle, settings, &name, count).await
}

/// Stop a running bulk creation after the profile being made now.
#[tauri::command]
pub fn cancel_bulk_create_profiles() {
  BULK_CANCEL.store(true, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_fork_templates_are_read_into_this_form() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(TEMPLATES_FILE);
    std::fs::write(
      &path,
      serde_json::json!([
        {
          "id": "a",
          "name": "Windows shop",
          "updated_at": 7,
          "settings": {
            "engine": "camoufox",
            "proxyId": "vpn-v1",
            "extensionGroupId": "g1",
            "ephemeral": false,
            "dnsBlocklist": "",
            "launchHook": "",
            "camoufoxConfig": { "os": "windows", "fingerprint": "{\"seed\":1}", "geoip": true },
            "wayfernConfig": { "os": "macos" }
          }
        },
        { "id": "b", "name": "Ads", "updated_at": 8, "settings": { "engine": "wayfern", "proxyId": "p1" } }
      ])
      .to_string(),
    )
    .unwrap();
    read_fork_templates(dir.path());
    let file: serde_json::Value =
      serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let items: Vec<ProfileTemplate> = serde_json::from_value(file["items"].clone()).unwrap();
    assert_eq!(items.len(), 2);
    let shop = &items[0].settings;
    assert_eq!(items[0].name, "Windows shop");
    assert_eq!(items[0].updated_at, 7);
    assert_eq!(shop.browser.as_deref(), Some("camoufox"));
    assert_eq!(shop.vpn_id.as_deref(), Some("v1"));
    assert_eq!(shop.proxy_id, None);
    assert_eq!(shop.extension_group_id.as_deref(), Some("g1"));
    let camoufox = shop.camoufox_config.as_ref().unwrap();
    assert_eq!(camoufox.os.as_deref(), Some("windows"));
    assert!(camoufox.fingerprint.is_none());
    assert!(shop.wayfern_config.is_none());
    assert_eq!(items[1].settings.proxy_id.as_deref(), Some("p1"));
    assert_eq!(items[1].settings.engine(), "wayfern");

    // Read once more, the file is already in this form and stays as it is.
    let before = std::fs::read_to_string(&path).unwrap();
    read_fork_templates(dir.path());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
  }

  #[test]
  fn names_continue_after_the_highest_number_in_use() {
    let existing = vec![
      "Shop 1".to_string(),
      "shop 7".to_string(),
      "Shop 3b".to_string(),
      "Shopper 9".to_string(),
    ];
    assert_eq!(
      names_for("Shop", 3, &existing),
      ["Shop 8", "Shop 9", "Shop 10"]
    );
    assert_eq!(names_for("Mail", 2, &existing), ["Mail 1", "Mail 2"]);
    assert_eq!(
      names_for("Shop", 1, &existing),
      ["Shop"],
      "one profile keeps the name as typed"
    );
  }

  #[test]
  fn a_template_never_carries_a_device() {
    let config = WayfernConfig {
      fingerprint: Some("{\"a\":1}".to_string()),
      identity_id: Some("id".to_string()),
      identity_overrides: Some("{}".to_string()),
      location: Some("{}".to_string()),
      camera_file: Some("/Users/me/cam.png".to_string()),
      os: Some("windows".to_string()),
      block_images: Some(true),
      ..Default::default()
    };
    let kept = portable(config);
    assert!(kept.fingerprint.is_none() && kept.identity_id.is_none());
    assert!(kept.identity_overrides.is_none() && kept.location.is_none());
    assert!(kept.camera_file.is_none());
    assert_eq!(kept.os.as_deref(), Some("windows"));
    assert_eq!(kept.block_images, Some(true));

    let profile = BrowserProfile {
      name: "Shop".to_string(),
      note: Some("login for shop".to_string()),
      tags: vec!["shop".to_string()],
      wayfern_config: Some(WayfernConfig {
        fingerprint: Some("{}".to_string()),
        ..Default::default()
      }),
      ..Default::default()
    };
    let settings = TemplateSettings::from_profile(&profile);
    assert_eq!(settings.tags, ["shop"]);
    assert_eq!(settings.note, None, "a note belongs to its one profile");
    assert!(settings.wayfern_config.unwrap().fingerprint.is_none());
  }

  #[tokio::test]
  async fn a_template_carries_the_traffic_switches_of_its_engine() {
    let fury = TemplateSettings::from_profile(&BrowserProfile {
      browser: "fury".to_string(),
      fury_config: Some(FuryConfig {
        language: Some("ru-RU".to_string()),
        save_traffic: Some(true),
        block_images: Some(true),
        ..FuryConfig::new_profile()
      }),
      ..Default::default()
    })
    .checked()
    .await
    .unwrap();
    let kept = fury.fury_config.unwrap();
    assert_eq!(kept.save_traffic, Some(true));
    assert_eq!(kept.block_images, Some(true));
    assert_eq!(kept.language.as_deref(), Some("ru-RU"));
    assert!(kept.seed.is_none() && kept.persona.is_none(), "no device");

    let camoufox = TemplateSettings {
      browser: Some("camoufox".to_string()),
      camoufox_config: Some(CamoufoxConfig {
        save_traffic: Some(true),
        ..Default::default()
      }),
      fury_config: Some(kept),
      ..Default::default()
    }
    .checked()
    .await
    .unwrap();
    assert_eq!(camoufox.camoufox_config.unwrap().save_traffic, Some(true));
    assert!(camoufox.fury_config.is_none(), "another engine's settings");
  }

  #[tokio::test]
  async fn settings_are_checked_and_tidied() {
    let settings = TemplateSettings {
      name_prefix: Some("  Shop ".to_string()),
      proxy_ids: vec![" a ".to_string(), "a".to_string(), "".to_string()],
      tags: vec![" x ".to_string(), "x".to_string()],
      ephemeral: true,
      clear_on_close: true,
      start_urls: vec!["shop.example".to_string()],
      ..Default::default()
    }
    .checked()
    .await
    .unwrap();
    assert_eq!(settings.name_prefix.as_deref(), Some("Shop"));
    assert_eq!(settings.proxy_ids, ["a"]);
    assert_eq!(settings.tags, ["x"]);
    assert!(!settings.clear_on_close);
    assert_eq!(settings.start_urls, ["https://shop.example/"]);

    let both = TemplateSettings {
      proxy_id: Some("p".to_string()),
      vpn_id: Some("v".to_string()),
      ..Default::default()
    };
    assert!(both
      .checked()
      .await
      .unwrap_err()
      .contains("PROXY_AND_VPN_MUTUALLY_EXCLUSIVE"));
  }

  #[test]
  fn a_template_group_must_run_in_the_engine_it_names() {
    let tmp = tempfile::tempdir().unwrap();
    let _guard = crate::app_dirs::set_test_data_dir(tmp.path().to_path_buf());

    let mgr = crate::extension_manager::ExtensionManager::new();
    let chromium = mgr
      .add_extension(
        "Chromium".to_string(),
        "test.crx".to_string(),
        crate::extension_manager::minimal_extension_zip(),
      )
      .unwrap();
    let chromium_group = mgr.create_group("Chromium Group".to_string()).unwrap();
    mgr
      .add_extension_to_group(&chromium_group.id, &chromium.id)
      .unwrap();
    // A .zip runs in both engines only when its manifest names a gecko id.
    let mut universal_zip = std::io::Cursor::new(Vec::new());
    {
      let mut writer = zip::ZipWriter::new(&mut universal_zip);
      let options: zip::write::SimpleFileOptions = zip::write::FileOptions::default();
      let manifest = serde_json::json!({
        "manifest_version": 2,
        "name": "Universal",
        "version": "1.0",
        "browser_specific_settings": { "gecko": { "id": "universal@test" } }
      });
      writer.start_file("manifest.json", options).unwrap();
      std::io::Write::write_all(&mut writer, manifest.to_string().as_bytes()).unwrap();
      writer.finish().unwrap();
    }
    let universal = mgr
      .add_extension(
        "Universal".to_string(),
        "test.zip".to_string(),
        universal_zip.into_inner(),
      )
      .unwrap();
    let universal_group = mgr.create_group("Universal Group".to_string()).unwrap();
    mgr
      .add_extension_to_group(&universal_group.id, &universal.id)
      .unwrap();

    // No group is always fine, and a group both engines run passes either.
    assert!(check_extension_group_compatibility("camoufox", None).is_ok());
    assert!(check_extension_group_compatibility("camoufox", Some("")).is_ok());
    assert!(
      check_extension_group_compatibility("camoufox", Some(universal_group.id.as_str())).is_ok()
    );
    assert!(
      check_extension_group_compatibility("wayfern", Some(universal_group.id.as_str())).is_ok()
    );

    // Wayfern runs a Chromium group; Camoufox refuses it before any profile is
    // created, in a form the dialog can translate.
    assert!(
      check_extension_group_compatibility("wayfern", Some(chromium_group.id.as_str())).is_ok()
    );
    let rejected =
      check_extension_group_compatibility("camoufox", Some(chromium_group.id.as_str()))
        .unwrap_err();
    assert!(rejected.contains("EXTENSION_GROUP_CHANGE_FAILED"));
  }
}
