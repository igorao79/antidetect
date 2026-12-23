//! Carries out a table's plan, one profile at a time. A row that fails takes
//! back whatever was made only for it, and the rows after it go on.

use super::checks::{CheckedRow, TableRow};
use super::plan::{GroupUse, NewProxy, Plan, PlannedRow, Route};
use super::{checked_settings, make_plan};
use crate::camoufox_manager::{CamoufoxConfig, CamoufoxManager};
use crate::cookie_manager::{CookieManager, CookieWriteMode};
use crate::fury::FuryConfig;
use crate::profile::patch::ProfilePatch;
use crate::profile::{BrowserProfile, ProfileManager};
use crate::profile_templates::{ready_engine, BulkRun, TemplateSettings};
use crate::proxy_manager::PROXY_MANAGER;
use async_trait::async_trait;
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};

const PROGRESS_EVENT: &str = "profile-table-progress";

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct CreatedRow {
  pub row: u32,
  pub id: String,
  pub name: String,
  /// What the profile was made without, as backend errors.
  pub warnings: Vec<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct FailedRow {
  pub row: u32,
  pub name: String,
  pub error: String,
}

#[derive(Debug, Default, Serialize)]
pub struct TableCreateResult {
  pub created: Vec<CreatedRow>,
  pub failed: Vec<FailedRow>,
  pub cancelled: bool,
}

#[derive(Serialize)]
struct Progress {
  done: usize,
  total: usize,
}

pub async fn create_profiles(
  app_handle: &tauri::AppHandle,
  rows: Vec<TableRow>,
  settings: TemplateSettings,
) -> Result<TableCreateResult, String> {
  let run = BulkRun::start()?;
  let started = std::time::Instant::now();
  let settings = checked_settings(settings).await?;
  let (browser, version) = ready_engine(&settings).await?;
  let (plan, _) = make_plan(rows, settings.clone()).await?;
  let owl = Owl {
    app_handle,
    common: settings.after_creation().validated()?,
    settings,
    browser,
    version,
  };

  let result = carry_out(&owl, &plan, &|| run.is_cancelled()).await;
  if !result.created.is_empty() {
    owl.announce();
  }
  log::info!(
    "Profiles created from a table rows={} created={} failed={} errors={:?} warnings={:?} cancelled={} elapsed_ms={}",
    plan.rows.len(),
    result.created.len(),
    result.failed.len(),
    codes(result.failed.iter().map(|row| &row.error)),
    codes(result.created.iter().flat_map(|row| &row.warnings)),
    result.cancelled,
    started.elapsed().as_millis()
  );
  Ok(result)
}

/// The codes alone: what comes with them can hold a name or an address.
fn codes<'a>(errors: impl Iterator<Item = &'a String>) -> BTreeSet<String> {
  errors
    .map(|error| {
      serde_json::from_str::<serde_json::Value>(error)
        .ok()
        .and_then(|error| Some(error.get("code")?.as_str()?.to_string()))
        .unwrap_or_else(|| "UNCODED".to_string())
    })
    .collect()
}

/// The profile a row asks for, with its proxy and group resolved to ids.
struct NewProfile<'a> {
  row: &'a PlannedRow,
  proxy_id: Option<String>,
  vpn_id: Option<String>,
  group_id: Option<String>,
}

/// What carrying out a plan does to Owl's data.
#[async_trait]
trait Workshop: Sync {
  fn make_proxy(&self, proxy: &NewProxy) -> Result<String, String>;
  fn drop_proxy(&self, id: &str);
  fn make_group(&self, name: &str) -> Result<String, String>;
  fn drop_group(&self, id: &str);
  /// Makes the whole profile or nothing.
  async fn make_profile(&self, profile: NewProfile<'_>) -> Result<String, String>;
  async fn add_cookies(&self, profile_id: &str, text: &str) -> Result<(), String>;
  fn add_totp(&self, profile_id: &str, key: &str) -> Result<(), String>;
  fn set_rotation_url(&self, proxy_id: &str, url: &str) -> Result<(), String>;
  fn report_progress(&self, done: usize, total: usize);
}

/// The ids of the plan's proxies and groups made so far.
#[derive(Default)]
struct Made {
  proxies: HashMap<usize, String>,
  groups: HashMap<usize, String>,
}

/// What one row had to make first.
#[derive(Default)]
struct MadeForRow {
  proxy: Option<usize>,
  group: Option<usize>,
}

impl MadeForRow {
  fn take_back(self, workshop: &impl Workshop, made: &mut Made) {
    if let Some(id) = self.proxy.and_then(|index| made.proxies.remove(&index)) {
      workshop.drop_proxy(&id);
    }
    if let Some(id) = self.group.and_then(|index| made.groups.remove(&index)) {
      workshop.drop_group(&id);
    }
  }
}

async fn carry_out(
  workshop: &impl Workshop,
  plan: &Plan,
  is_cancelled: &(dyn Fn() -> bool + Sync),
) -> TableCreateResult {
  let total = plan
    .rows
    .iter()
    .filter(|row| row.checked.is_creatable())
    .count();
  let mut result = TableCreateResult::default();
  let mut made = Made::default();
  let mut done = 0;
  for row in &plan.rows {
    if let Some(issue) = row.checked.error() {
      result.failed.push(failed(row, issue.as_backend_error()));
      continue;
    }
    if is_cancelled() {
      result.cancelled = true;
      break;
    }
    match make_row(workshop, plan, row, &mut made).await {
      Ok(created) => result.created.push(created),
      Err(error) => result.failed.push(failed(row, error)),
    }
    done += 1;
    workshop.report_progress(done, total);
  }
  result
}

fn failed(row: &PlannedRow, error: String) -> FailedRow {
  FailedRow {
    row: row.checked.row,
    name: row.name.clone(),
    error,
  }
}

async fn make_row(
  workshop: &impl Workshop,
  plan: &Plan,
  row: &PlannedRow,
  made: &mut Made,
) -> Result<CreatedRow, String> {
  let mut own = MadeForRow::default();
  let profile = match with_ids(workshop, plan, row, made, &mut own) {
    Ok(profile) => profile,
    Err(error) => {
      own.take_back(workshop, made);
      return Err(error);
    }
  };
  let proxy_id = profile.proxy_id.clone();
  match workshop.make_profile(profile).await {
    Ok(id) => Ok(CreatedRow {
      row: row.checked.row,
      name: row.name.clone(),
      warnings: add_extras(workshop, &row.checked, &id, proxy_id).await,
      id,
    }),
    Err(error) => {
      own.take_back(workshop, made);
      Err(error)
    }
  }
}

fn with_ids<'a>(
  workshop: &impl Workshop,
  plan: &Plan,
  row: &'a PlannedRow,
  made: &mut Made,
  own: &mut MadeForRow,
) -> Result<NewProfile<'a>, String> {
  let (proxy_id, vpn_id) = match &row.route {
    Route::None => (None, None),
    Route::Vpn(id) => (None, Some(id.clone())),
    Route::Stored(id) => (Some(id.clone()), None),
    Route::New(index) => {
      if !made.proxies.contains_key(index) {
        let id = workshop.make_proxy(&plan.proxies[*index])?;
        made.proxies.insert(*index, id);
        own.proxy = Some(*index);
      }
      (made.proxies.get(index).cloned(), None)
    }
  };
  let group_id = match &row.group {
    GroupUse::None => None,
    GroupUse::Stored(id) => Some(id.clone()),
    GroupUse::New(index) => {
      if !made.groups.contains_key(index) {
        let id = workshop.make_group(&plan.groups[*index])?;
        made.groups.insert(*index, id);
        own.group = Some(*index);
      }
      made.groups.get(index).cloned()
    }
  };
  Ok(NewProfile {
    row,
    proxy_id,
    vpn_id,
    group_id,
  })
}

/// What a profile can do without: it stays when one of these fails.
async fn add_extras(
  workshop: &impl Workshop,
  row: &CheckedRow,
  profile_id: &str,
  proxy_id: Option<String>,
) -> Vec<String> {
  let mut warnings = Vec::new();
  if let Some(cookies) = &row.cookies {
    if cookies.expired < cookies.count {
      warnings.extend(workshop.add_cookies(profile_id, &cookies.text).await.err());
    }
  }
  if let Some(key) = &row.totp {
    warnings.extend(workshop.add_totp(profile_id, key).err());
  }
  if let (Some(url), Some(id)) = (&row.rotation_url, proxy_id) {
    warnings.extend(workshop.set_rotation_url(&id, url).err());
  }
  warnings
}

/// The settings every profile gets, with what its own row says over them.
fn patch_for(common: &ProfilePatch, row: &CheckedRow) -> ProfilePatch {
  let own_pages = (!row.start_urls.is_empty()).then(|| row.start_urls.clone());
  ProfilePatch {
    status_id: row.status.clone().or_else(|| common.status_id.clone()),
    // The checked row holds the settings' tags already.
    tags_add: row.tags.clone(),
    note: row.note.clone().map(Some).or_else(|| common.note.clone()),
    // The startup mode of the settings would hide the row's own pages.
    restore_session: common.restore_session.filter(|_| own_pages.is_none()),
    start_urls: own_pages.or_else(|| common.start_urls.clone()),
    ..common.clone()
  }
}

/// The Camoufox config the settings and the row ask for.
fn camoufox_config_for(settings: &TemplateSettings, row: &CheckedRow) -> CamoufoxConfig {
  let common = settings.camoufox_config.clone().unwrap_or_default();
  CamoufoxConfig {
    language: row.language.clone().or_else(|| common.language.clone()),
    ..common
  }
}

/// What the settings and the row choose for a Fury profile.
fn fury_choices_for(settings: &TemplateSettings, row: &CheckedRow) -> FuryConfig {
  let common = settings.fury_config.clone().unwrap_or_default();
  FuryConfig {
    language: row.language.clone().or_else(|| common.language.clone()),
    ..common
  }
}

/// A new profile with everything creation takes no value for.
fn finished(
  mut profile: BrowserProfile,
  common: &ProfilePatch,
  settings: &TemplateSettings,
  row: &CheckedRow,
) -> BrowserProfile {
  patch_for(common, row).apply_to(&mut profile);
  let fury_config = profile
    .fury_config
    .as_ref()
    .map(|device| device.with_choices_of(&fury_choices_for(settings, row)));
  BrowserProfile {
    fury_config,
    updated_at: Some(crate::proxy_manager::edit_stamp(profile.updated_at)),
    ..profile
  }
}

/// The same config without a location, which a fingerprint is drawn from.
fn unplaced(config: &CamoufoxConfig) -> CamoufoxConfig {
  CamoufoxConfig {
    geoip: Some(serde_json::Value::Bool(false)),
    ..config.clone()
  }
}

struct Owl<'a> {
  app_handle: &'a tauri::AppHandle,
  settings: TemplateSettings,
  /// What the settings say that creation takes no value for.
  common: ProfilePatch,
  browser: String,
  version: String,
}

impl Owl<'_> {
  /// The config a Camoufox profile is made with, its fingerprint drawn
  /// already: creation would measure the proxy's exit to place a new one, and
  /// every launch does so anyway.
  async fn camoufox_config(&self, row: &CheckedRow) -> Result<Option<CamoufoxConfig>, String> {
    if self.browser != "camoufox" {
      return Ok(None);
    }
    let config = camoufox_config_for(&self.settings, row);
    let build = BrowserProfile {
      browser: self.browser.clone(),
      version: self.version.clone(),
      ..Default::default()
    };
    let fingerprint = CamoufoxManager::instance()
      .generate_fingerprint_config(self.app_handle, &build, &unplaced(&config))
      .await
      .map_err(|e| crate::wrap_backend_error(e, "Failed to generate fingerprint"))?;
    Ok(Some(CamoufoxConfig {
      fingerprint: Some(fingerprint),
      ..config
    }))
  }

  fn finish(&self, profile: BrowserProfile, row: &CheckedRow) -> Result<(), String> {
    let profile = finished(profile, &self.common, &self.settings, row);
    ProfileManager::instance()
      .write_profile(&profile)
      .map(|_| ())
      .map_err(|e| crate::wrap_backend_error(e, "Failed to save profile"))
  }

  /// What every row leaves for the end: listing all profiles is slow.
  fn announce(&self) {
    ProfileManager::instance().rebuild_tags();
    if let Err(e) = crate::events::emit_empty("profiles-changed") {
      log::warn!("Event emit failed event=profiles-changed err=\"{e}\"");
    }
  }
}

#[async_trait]
impl Workshop for Owl<'_> {
  fn make_proxy(&self, proxy: &NewProxy) -> Result<String, String> {
    PROXY_MANAGER
      .create_stored_proxy(self.app_handle, proxy.name.clone(), proxy.settings.clone())
      .map(|stored| stored.id)
      .map_err(|e| crate::coded_failure("PROXY_SAVE_FAILED", e))
  }

  fn drop_proxy(&self, id: &str) {
    if let Err(e) = PROXY_MANAGER.delete_stored_proxy(self.app_handle, id) {
      log::warn!("Proxy of a failed row not removed proxy={id} err=\"{e}\"");
    }
  }

  fn make_group(&self, name: &str) -> Result<String, String> {
    crate::group_manager::GROUP_MANAGER
      .lock()
      .map_err(|_| crate::backend_error("INTERNAL_ERROR"))?
      .create_group(self.app_handle, name.to_string())
      .map(|group| group.id)
      .map_err(|e| crate::coded_failure("GROUP_SAVE_FAILED", e))
  }

  fn drop_group(&self, id: &str) {
    let dropped = crate::group_manager::GROUP_MANAGER
      .lock()
      .map_err(|e| e.to_string())
      .and_then(|groups| {
        groups
          .delete_group(self.app_handle, id.to_string())
          .map_err(|e| e.to_string())
      });
    if let Err(e) = dropped {
      log::warn!("Group of a failed row not removed group={id} err=\"{e}\"");
    }
  }

  async fn make_profile(&self, new: NewProfile<'_>) -> Result<String, String> {
    let manager = ProfileManager::instance();
    let settings = &self.settings;
    let row = &new.row.checked;
    let camoufox_config = self.camoufox_config(row).await?;
    let profile = manager
      .create_profile_with_group(
        self.app_handle,
        &new.row.name,
        &self.browser,
        &self.version,
        "stable",
        new.proxy_id,
        new.vpn_id,
        camoufox_config,
        (self.browser == "wayfern").then(|| settings.wayfern_config.clone().unwrap_or_default()),
        new.group_id,
        settings.ephemeral,
        settings.dns_blocklist.clone(),
        settings.dns_server.clone(),
        settings.launch_hook.clone(),
      )
      .await
      .map_err(|e| crate::wrap_backend_error(e, "Failed to create profile"))?;
    let id = profile.id.to_string();
    if let Err(error) = self.finish(profile, row) {
      if let Err(e) = manager.delete_profile_permanently(self.app_handle, &id) {
        log::warn!("Profile of a failed row not removed profile={id} err=\"{e}\"");
      }
      return Err(error);
    }
    Ok(id)
  }

  async fn add_cookies(&self, profile_id: &str, text: &str) -> Result<(), String> {
    if self.settings.ephemeral {
      return Err(crate::backend_error("COOKIES_NOT_KEPT"));
    }
    let profile = ProfileManager::instance()
      .find_profile(profile_id)
      .map_err(|e| crate::wrap_backend_error(e, "Failed to read profile"))?;
    CookieManager::import_paste_into(&profile, text, None, CookieWriteMode::Merge, false)
      .await
      .map(|_| ())
  }

  fn add_totp(&self, profile_id: &str, key: &str) -> Result<(), String> {
    crate::profile_totp::add(profile_id, "", key)
      .map(|_| ())
      .map_err(|e| crate::wrap_backend_error(e, "Failed to save 2FA key"))
  }

  /// A stored proxy that has a link already keeps it.
  fn set_rotation_url(&self, proxy_id: &str, url: &str) -> Result<(), String> {
    let has_link = PROXY_MANAGER
      .get_stored_proxies()
      .iter()
      .any(|proxy| proxy.id == proxy_id && proxy.rotation_url.is_some());
    if has_link {
      return Ok(());
    }
    PROXY_MANAGER
      .set_rotation_url(proxy_id, Some(url.to_string()))
      .map(|_| ())
      .map_err(|e| crate::coded_failure("PROXY_SAVE_FAILED", e))
  }

  fn report_progress(&self, done: usize, total: usize) {
    if let Err(e) = crate::events::emit(PROGRESS_EVENT, Progress { done, total }) {
      log::debug!("Event emit failed event={PROGRESS_EVENT} err=\"{e}\"");
    }
  }
}

#[cfg(test)]
#[path = "create_tests.rs"]
mod tests;
