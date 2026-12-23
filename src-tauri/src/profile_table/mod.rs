//! Many profiles from one table (fork): a pasted or opened CSV, TSV, TXT, XLSX
//! or JSON is read, shown with its problems, and made into profiles with their
//! proxies, cookies, notes, tags, groups, statuses, start pages and 2FA keys.
//!
//! `read_profile_table` turns the source into rows of text. The dialog says
//! what each column holds and sends `TableRow`s, which `plan` checks; the
//! preview shows that plan and `create` carries it out.

mod checks;
mod create;
mod delimited;
mod names;
mod plan;
#[cfg(test)]
mod plan_tests;
mod preview;
mod reader;
mod xlsx;

use crate::profile::manager::run_blocking;
use crate::profile_templates::TemplateSettings;
use checks::{Named, TableRow};
use create::TableCreateResult;
use plan::{Known, KnownProxy, Plan};
use preview::TablePreview;
use reader::TableContent;
use serde::Deserialize;
use std::io::Read;
use std::path::{Path, PathBuf};
use tauri_plugin_fs::FsExt;

#[derive(Deserialize)]
#[serde(untagged)]
pub enum TableSource {
  Text { text: String },
  Path { path: PathBuf },
}

/// The rows of a pasted text or of a file. A path is read only when the person
/// picked it in the open dialog, which puts it in the file scope, or dropped it
/// onto the window a moment ago.
#[tauri::command]
pub async fn read_profile_table(
  app_handle: tauri::AppHandle,
  source: TableSource,
) -> Result<TableContent, String> {
  match source {
    TableSource::Text { text } => off_thread(move || reader::read_text(&text)).await,
    TableSource::Path { path } => {
      let is_picked = app_handle
        .try_fs_scope()
        .is_some_and(|scope| scope.is_allowed(&path));
      if !is_picked && !crate::dropped_files::is_recent_drop(&path).await {
        log::warn!("Table file read refused, path was neither picked nor dropped");
        return Err(crate::backend_error("TABLE_FILE_NOT_ALLOWED"));
      }
      off_thread(move || reader::read_bytes(file_bytes(&path)?)).await
    }
  }
}

/// What the rows would make, with their problems. Writes nothing.
#[tauri::command]
pub async fn preview_profile_table(
  rows: Vec<TableRow>,
  settings: TemplateSettings,
) -> Result<TablePreview, String> {
  let settings = checked_settings(settings).await?;
  let (plan, known) = make_plan(rows, settings).await?;
  Ok(preview::preview(&plan, &known))
}

/// Make the profiles of every row without an error. Reports how far it is in
/// "profile-table-progress" events.
#[tauri::command]
pub async fn create_profiles_from_table(
  app_handle: tauri::AppHandle,
  rows: Vec<TableRow>,
  settings: TemplateSettings,
) -> Result<TableCreateResult, String> {
  create::create_profiles(&app_handle, rows, settings).await
}

/// Stop after the profile that is being made. What was made stays.
#[tauri::command]
pub fn cancel_create_profiles_from_table() {
  crate::profile_templates::cancel_bulk_create_profiles();
}

fn file_bytes(path: &Path) -> Result<Vec<u8>, String> {
  let unreadable = |_| reader::unreadable();
  let file = std::fs::File::open(path).map_err(unreadable)?;
  let metadata = file.metadata().map_err(unreadable)?;
  if !metadata.is_file() {
    return Err(reader::unreadable());
  }
  let limit = reader::MAX_INPUT_BYTES as u64;
  if metadata.len() > limit {
    return Err(reader::too_large());
  }
  let mut bytes = Vec::new();
  file
    .take(limit + 1)
    .read_to_end(&mut bytes)
    .map_err(unreadable)?;
  Ok(bytes)
}

async fn off_thread<T: Send + 'static>(
  work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
  run_blocking(work)
    .await
    .map_err(|e| crate::backend_error_with_detail("INTERNAL_ERROR", e))?
}

/// The settings with every value checked and their proxies and VPN there.
/// None of them is tried: a proxy that is down now must not stop the rest.
async fn checked_settings(settings: TemplateSettings) -> Result<TemplateSettings, String> {
  let settings = settings.checked().await?;
  for id in settings.proxy_ids.iter().chain(&settings.proxy_id) {
    crate::profile::edit::checked_proxy_id(id.clone())?;
  }
  if let Some(id) = &settings.vpn_id {
    crate::profile::edit::checked_vpn_id(id.clone())?;
  }
  Ok(settings)
}

/// The one plan both the preview and the creation follow.
async fn make_plan(
  rows: Vec<TableRow>,
  settings: TemplateSettings,
) -> Result<(Plan, Known), String> {
  if rows.len() > reader::MAX_ROWS {
    return Err(reader::too_many_rows());
  }
  off_thread(move || {
    let known = Known::load()?;
    Ok((plan::plan(rows, &settings, &known), known))
  })
  .await
}

impl Known {
  fn load() -> Result<Self, String> {
    let profiles = crate::profile::ProfileManager::instance()
      .list_profiles()
      .map_err(|e| crate::wrap_backend_error(e, "Failed to list profiles"))?;
    let groups = crate::group_manager::GROUP_MANAGER
      .lock()
      .map_err(|_| crate::backend_error("INTERNAL_ERROR"))?
      .get_all_groups()
      .map_err(|e| crate::wrap_backend_error(e, "Failed to read groups"))?;
    let proxies = crate::proxy_manager::PROXY_MANAGER.get_stored_proxies();
    Ok(Self {
      profile_names: profiles.into_iter().map(|profile| profile.name).collect(),
      proxies: proxies
        .into_iter()
        .map(|proxy| KnownProxy {
          own: !proxy.is_cloud_managed && !proxy.is_cloud_derived,
          id: proxy.id,
          name: proxy.name,
          settings: proxy.proxy_settings,
          rotation_url: proxy.rotation_url,
        })
        .collect(),
      groups: groups
        .into_iter()
        .map(|group| Named {
          id: group.id,
          name: group.name,
        })
        .collect(),
      statuses: crate::profile_statuses::list()
        .into_iter()
        .map(|status| Named {
          id: status.id,
          name: status.name,
        })
        .collect(),
    })
  }
}
