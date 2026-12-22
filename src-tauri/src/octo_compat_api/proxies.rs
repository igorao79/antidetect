//! Octo's proxy calls against the stored proxies.

use super::answer::{
  coded, described, envelope, envelope_with, ignored_note, manager_error, ApiError, ApiResult, Body,
};
use super::deletion::{each_once, DeleteRequest, Deleted};
use super::request::{supported_proxy_type, Fields, IGNORED_PROXY_FIELDS};
use super::{normalize_id, ApiState};
use crate::profile::edit;
use axum::{
  extract::{Path, State},
  http::StatusCode,
};
use serde_json::{json, Value};

/// The stored id of a proxy named with or without dashes.
pub(super) fn stored_proxy_id(id: &str) -> Result<String, ApiError> {
  let id = id.trim();
  if edit::checked_proxy_id(id.to_string()).is_ok() {
    return Ok(id.to_string());
  }
  let wanted = normalize_id(id);
  crate::proxy_manager::PROXY_MANAGER
    .get_stored_proxies()
    .into_iter()
    .map(|proxy| proxy.id)
    .find(|own| normalize_id(own) == wanted)
    .ok_or_else(|| {
      coded(
        StatusCode::NOT_FOUND,
        "PROXY_NOT_FOUND",
        format!("proxy {id} not found"),
      )
    })
}

fn proxy_json(proxy: &crate::proxy_manager::StoredProxy) -> serde_json::Value {
  json!({
    "uuid": proxy.id,
    "title": proxy.name,
    "type": proxy.proxy_settings.proxy_type,
    "host": proxy.proxy_settings.host,
    "port": proxy.proxy_settings.port,
    "login": proxy.proxy_settings.username,
  })
}

pub(super) async fn list_proxies() -> ApiResult {
  let proxies = crate::proxy_manager::PROXY_MANAGER.get_stored_proxies();
  Ok(envelope(json!(proxies
    .iter()
    .map(proxy_json)
    .collect::<Vec<_>>())))
}

/// The id a check of a proxy that is not stored is remembered under.
const UNSAVED_PROXY_CHECK: &str = "local-api-check";

/// Check a stored proxy (`uuid`) or one sent as data, the way a launch uses
/// it.
pub(super) async fn check_proxy(Body(body): Body<Value>) -> ApiResult {
  let mut fields = Fields::new("", body)?;
  let (id, settings) = match fields.take::<String>("uuid")? {
    Some(uuid) => {
      let id = stored_proxy_id(&uuid)?;
      let settings = crate::proxy_manager::PROXY_MANAGER
        .get_proxy_settings_by_id(&id)
        .ok_or_else(|| manager_error(crate::backend_error("PROXY_NOT_FOUND")))?;
      (id, settings)
    }
    None => (
      UNSAVED_PROXY_CHECK.to_string(),
      fields.take_new_proxy()?.settings,
    ),
  };
  fields.ignore(&IGNORED_PROXY_FIELDS);
  fields.ignore(&["title"]);
  let ignored = fields.finish()?;
  let check = crate::proxy_manager::PROXY_MANAGER
    .check_proxy_validity(&id, &settings)
    .await
    // Octo answers 400 for a proxy that does not work, whatever the reason.
    .map_err(|e| ApiError(StatusCode::BAD_REQUEST, e))?;
  let supports_udp = match check.udp {
    crate::proxy_udp::UdpSupport::Yes => Some(true),
    crate::proxy_udp::UdpSupport::No => Some(false),
    crate::proxy_udp::UdpSupport::Unknown => None,
  };
  Ok(envelope_with(
    json!({
      "real_ip": check.ip,
      "country": check.country_code,
      "country_full_name": check.country,
      "city_name": check.city,
      "isp": check.isp,
      "timezone": check.timezone,
      "supports_udp": supports_udp,
    }),
    ignored_note(&ignored),
  ))
}

/// Octo's proxy shape: `type` is `http`, `https`, `socks5` (or `socks4`,
/// `ssh`).
pub(super) async fn create_proxy(
  State(state): State<ApiState>,
  Body(body): Body<Value>,
) -> ApiResult {
  let mut fields = Fields::new("", body)?;
  let title: String = fields.take("title")?.unwrap_or_default();
  let title = edit::checked_name(&title).map_err(manager_error)?;
  let new = fields.take_new_proxy()?;
  fields.ignore(&IGNORED_PROXY_FIELDS);
  let ignored = fields.finish()?;
  let manager = &crate::proxy_manager::PROXY_MANAGER;
  let mut proxy = manager
    .create_stored_proxy(&state.app_handle, title, new.settings)
    .map_err(manager_error)?;
  if new.rotation_url.is_some() {
    proxy = manager
      .set_rotation_url(&proxy.id, new.rotation_url)
      .map_err(manager_error)?;
  }
  Ok(envelope_with(proxy_json(&proxy), ignored_note(&ignored)))
}

/// Octo's proxy edit: only the fields that are sent change, and an empty
/// `login`, `password` or `change_ip_url` clears it.
pub(super) async fn update_proxy(
  State(state): State<ApiState>,
  Path(uuid): Path<String>,
  Body(body): Body<Value>,
) -> ApiResult {
  let id = stored_proxy_id(&uuid)?;
  let current = crate::proxy_manager::PROXY_MANAGER
    .get_proxy_settings_by_id(&id)
    .ok_or_else(|| manager_error(crate::backend_error("PROXY_NOT_FOUND")))?;
  let mut fields = Fields::new("", body)?;
  let title = fields
    .take::<String>("title")?
    .map(|title| edit::checked_name(&title))
    .transpose()
    .map_err(manager_error)?;
  let mut settings = current.clone();
  if let Some(proxy_type) = fields.take::<String>("type")? {
    settings.proxy_type = supported_proxy_type(&proxy_type)?;
  }
  if let Some(host) = fields.take::<String>("host")? {
    settings.host = host.trim().to_string();
  }
  if let Some(port) = fields.take_port()? {
    settings.port = port;
  }
  if let Some(login) = fields.take::<String>("login")? {
    settings.username = Some(login).filter(|v| !v.is_empty());
  }
  if let Some(password) = fields.take::<String>("password")? {
    settings.password = Some(password).filter(|v| !v.is_empty());
  }
  let rotation_url: Option<String> = fields.take("change_ip_url")?;
  fields.ignore(&IGNORED_PROXY_FIELDS);
  let ignored = fields.finish()?;

  let manager = &crate::proxy_manager::PROXY_MANAGER;
  let mut proxy = manager
    .update_stored_proxy(
      &state.app_handle,
      &id,
      title,
      Some(settings).filter(|settings| *settings != current),
    )
    .map_err(manager_error)?;
  if let Some(link) = rotation_url {
    proxy = manager
      .set_rotation_url(&id, Some(link).filter(|link| !link.is_empty()))
      .map_err(manager_error)?;
  }
  Ok(envelope_with(proxy_json(&proxy), ignored_note(&ignored)))
}

pub(super) async fn delete_proxy(
  State(state): State<ApiState>,
  Path(uuid): Path<String>,
) -> ApiResult {
  crate::proxy_manager::PROXY_MANAGER
    .delete_stored_proxy(&state.app_handle, &stored_proxy_id(&uuid)?)
    .map_err(manager_error)?;
  Ok(envelope(json!({ "deleted": 1 })))
}

pub(super) async fn delete_proxies(
  State(state): State<ApiState>,
  Body(req): Body<DeleteRequest>,
) -> ApiResult {
  let mut result = Deleted::default();
  for uuid in each_once(req.uuids) {
    let Ok(id) = stored_proxy_id(&uuid) else {
      result.not_found_uuids.push(uuid);
      continue;
    };
    match crate::proxy_manager::PROXY_MANAGER.delete_stored_proxy(&state.app_handle, &id) {
      Ok(()) => result.deleted_uuids.push(id),
      Err(e) if e.contains("ENTITY_IN_USE") => result.active_uuids.push(id),
      Err(e) => {
        result.failed.insert(id, described(manager_error(e)).2);
      }
    }
  }
  Ok(result.answer())
}
