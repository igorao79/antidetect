//! Octo's calls that make, change and delete profiles. A request is done
//! whole or not at all.

use super::answer::{
  bad_request, coded, described, envelope_with, ignored_note, manager_error, ApiError, ApiResult,
  Body,
};
use super::deletion::{each_once, DeleteRequest, Deleted};
use super::proxies::stored_proxy_id;
use super::request::{
  check_flags, Call, Fields, ProfileRequest, ProxyChoice, IGNORED_START_FIELDS,
};
use super::{
  find_profile, inline_proxy, normalize_id, octo_uuid, profile_json, start_profile, ApiState,
  DebugPort, StartRequest,
};
use crate::profile::edit::{self, ProfileEdit};
use crate::profile::patch::{posed_os, ProfilePatch};
use crate::profile::{BrowserProfile, ProfileManager};
use axum::{
  extract::{Path, State},
  http::StatusCode,
  response::IntoResponse,
  Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// The proxy of a request: its stored id, empty to detach, and what the
/// request stored for it.
type RequestProxy = (Option<String>, Option<inline_proxy::InlineProxy>);

fn request_proxy(
  app_handle: &tauri::AppHandle,
  choice: Option<ProxyChoice>,
  one_time: bool,
) -> Result<RequestProxy, ApiError> {
  Ok(match choice {
    None => (None, None),
    Some(ProxyChoice::Detach) => (Some(String::new()), None),
    Some(ProxyChoice::Stored(id)) => (Some(stored_proxy_id(&id)?), None),
    Some(ProxyChoice::New(proxy)) => {
      let stored = inline_proxy::store(app_handle, proxy, one_time).map_err(manager_error)?;
      (Some(stored.id.clone()), Some(stored))
    }
  })
}

/// Refuse an OS an engine does not pose as, so nobody takes the profile for
/// one it is not.
fn refuse_os(browser: &str, os: &str) -> ApiError {
  coded(
    StatusCode::BAD_REQUEST,
    "FINGERPRINT_OS_INVALID",
    format!("fingerprint.os: a {browser} profile here cannot be {os}"),
  )
}

/// The edit a request asks for, without its proxy.
fn profile_edit(request: &mut ProfileRequest) -> ProfileEdit {
  ProfileEdit {
    name: request.title.take(),
    tags: request.tags.take(),
    bookmarks: request.bookmarks.take(),
    language: request.language.take(),
    patch: ProfilePatch {
      note: request
        .description
        .take()
        .map(|text| Some(text).filter(|text| !text.trim().is_empty())),
      start_urls: request.start_pages.take(),
      dns_server: request.dns_server.take().map(Some),
      ..Default::default()
    },
    ..Default::default()
  }
}

/// Octo's profile edit: only the fields that are sent change, all of them or,
/// when one is refused, none.
pub(super) async fn update_profile(
  State(state): State<ApiState>,
  Path(uuid): Path<String>,
  Body(body): Body<Value>,
) -> ApiResult {
  let profile = find_profile(&uuid)?;
  let mut request = ProfileRequest::parse(body, Call::Edit)?;
  let mut edit = profile_edit(&mut request);
  if let Some(os) = request.os.take() {
    match profile.browser.as_str() {
      "camoufox" => {
        let config = profile.camoufox_config.clone().unwrap_or_default();
        // Octo wants the OS beside every fingerprint change, so naming the
        // one the profile has must not give it another device.
        if posed_os(&config).as_deref() != Some(os.as_str()) {
          edit.camoufox_config = Some(crate::camoufox_manager::CamoufoxConfig {
            os: Some(os),
            fingerprint: None,
            ..config
          });
        }
      }
      "fury" if os == crate::profile::types::get_host_os() => {}
      "wayfern" if profile.wayfern_config.as_ref().and_then(|c| c.os.as_ref()) == Some(&os) => {}
      browser => return Err(refuse_os(browser, &os)),
    }
  }
  // Checked without the proxy first: a refused edit stores no proxy either.
  edit
    .clone()
    .checked(&profile)
    .await
    .map_err(manager_error)?;
  let (proxy_id, inline) = request_proxy(&state.app_handle, request.proxy.take(), false)?;
  edit.proxy_id = proxy_id;
  let saved = match edit::apply(&state.app_handle, &profile.id.to_string(), edit).await {
    Ok(saved) => saved,
    Err(e) => {
      if let Some(inline) = inline {
        inline.take_back(&state.app_handle);
      }
      return Err(manager_error(e));
    }
  };
  Ok(envelope_with(
    profile_json(&saved),
    ignored_note(&request.ignored),
  ))
}

pub(super) async fn create_profile(
  State(state): State<ApiState>,
  Body(body): Body<Value>,
) -> ApiResult {
  let request = ProfileRequest::parse(body, Call::Create)?;
  let note = ignored_note(&request.ignored);
  let (profile, cookies) = create_from_request(&state.app_handle, request, false).await?;
  let mut data = profile_json(&profile);
  if let Some(cookies) = cookies {
    data["cookies"] = json!({
      "imported": cookies.cookies_imported,
      "errors": cookies.errors,
    });
  }
  Ok(envelope_with(data, note))
}

/// The engine part of a new profile: what the request says about the device,
/// refused where the engine cannot be that.
fn engine_configs(
  browser: &str,
  request: &mut ProfileRequest,
) -> Result<
  (
    Option<crate::camoufox_manager::CamoufoxConfig>,
    Option<crate::wayfern_manager::WayfernConfig>,
  ),
  ApiError,
> {
  let os = request.os.take();
  let interface_language = match request.interface_language.take() {
    None => None,
    Some(language) => {
      edit::only_for("camoufox", browser, "interface_language").map_err(manager_error)?;
      Some(
        crate::interface_language::clean_tag(&language)
          .ok_or_else(|| bad_request(format!("not a language tag: {language}")))?,
      )
    }
  };
  match browser {
    "camoufox" => Ok((
      Some(crate::camoufox_manager::CamoufoxConfig {
        os,
        interface_language,
        ..Default::default()
      }),
      None,
    )),
    "wayfern" => Ok((
      None,
      Some(crate::wayfern_manager::WayfernConfig {
        os,
        ..Default::default()
      }),
    )),
    // A Fury profile draws its own machine, of this computer's OS.
    "fury" => match os {
      Some(os) if os != crate::profile::types::get_host_os() => Err(refuse_os(browser, &os)),
      _ => Ok((None, None)),
    },
    other => Err(bad_request(format!("unsupported browser: {other}"))),
  }
}

/// A title for a profile sent without one: the next free "Profile N".
fn free_title(profiles: &[BrowserProfile]) -> String {
  let taken: HashSet<String> = profiles.iter().map(|p| p.name.to_lowercase()).collect();
  (profiles.len() + 1..)
    .map(|n| format!("Profile {n}"))
    .find(|title| !taken.contains(&title.to_lowercase()))
    .unwrap_or_default()
}

type CreatedProfile = (
  BrowserProfile,
  Option<crate::cookie_manager::CookieImportResult>,
);

/// Create the whole profile a request describes, or nothing.
async fn create_from_request(
  app_handle: &tauri::AppHandle,
  mut request: ProfileRequest,
  one_time: bool,
) -> Result<CreatedProfile, ApiError> {
  let browser = request.browser.take().unwrap_or("camoufox".to_string());
  let (camoufox_config, wayfern_config) = engine_configs(&browser, &mut request)?;
  let manager = ProfileManager::instance();
  if request.title.is_none() {
    let profiles = manager.list_profiles().map_err(manager_error)?;
    request.title = Some(if one_time {
      format!("One-time {}", uuid::Uuid::new_v4().simple())
    } else {
      free_title(&profiles)
    });
  }
  let mut edit = profile_edit(&mut request)
    .checked(&BrowserProfile {
      browser: browser.clone(),
      ephemeral: one_time,
      ..Default::default()
    })
    .await
    .map_err(manager_error)?;
  if let Some(cookies) = &request.cookies {
    if crate::cookie_paste::parse_paste(cookies, None)
      .cookies
      .is_empty()
    {
      return Err(coded(
        StatusCode::BAD_REQUEST,
        "COOKIE_IMPORT_NO_COOKIES",
        "cookies: none of them can be read",
      ));
    }
  }
  let mut versions = crate::downloaded_browsers_registry::DownloadedBrowsersRegistry::instance()
    .get_downloaded_versions(&browser);
  versions.sort_by(|a, b| crate::api_client::compare_versions(b, a));
  let version = versions
    .into_iter()
    .next()
    .ok_or_else(|| bad_request(format!("{browser} is not downloaded yet")))?;

  let (proxy_id, inline) = request_proxy(app_handle, request.proxy.take(), one_time)?;
  let created = manager
    .create_profile_with_group(
      app_handle,
      &edit.name.take().unwrap_or_default(),
      &browser,
      &version,
      "stable",
      proxy_id.filter(|id| !id.is_empty()),
      None,
      camoufox_config,
      wayfern_config,
      None,
      false,
      None,
      edit.patch.dns_server.take().flatten(),
      None,
    )
    .await
    .map_err(|e| e.to_string());
  let finished = match created {
    Ok(profile) => {
      let finished = finish_profile(app_handle, &profile, edit, request, one_time).await;
      if finished.is_err() {
        discard_profile(app_handle, &profile);
      }
      finished
    }
    Err(e) => Err(e),
  };
  finished.map_err(|e| {
    if let Some(inline) = inline {
      inline.take_back(app_handle);
    }
    manager_error(e)
  })
}

/// What a new profile gets once it exists. The password comes last: a sealed
/// profile takes no cookies.
async fn finish_profile(
  app_handle: &tauri::AppHandle,
  profile: &BrowserProfile,
  edit: ProfileEdit,
  request: ProfileRequest,
  one_time: bool,
) -> Result<CreatedProfile, String> {
  let id = profile.id.to_string();
  if one_time {
    ProfileManager::instance()
      .mark_profile_temporary(&id)
      .map_err(|e| e.to_string())?;
  }
  edit.save(&profile.id)?;
  let cookies = match &request.cookies {
    Some(cookies) => {
      Some(crate::cookie_manager::CookieManager::import_cookies(app_handle, &id, cookies).await?)
    }
    None => None,
  };
  if let Some(password) = request.password {
    crate::profile::password::set_profile_password(id.clone(), password).await?;
  }
  let stored = ProfileManager::instance()
    .find_profile(&id)
    .map_err(|e| e.to_string())?;
  Ok((stored, cookies))
}

/// Delete for good a profile whose request did not go through.
fn discard_profile(app_handle: &tauri::AppHandle, profile: &BrowserProfile) {
  let id = profile.id.to_string();
  if let Err(e) = ProfileManager::instance().delete_profile_permanently(app_handle, &id) {
    log::warn!("Profile of a failed request not deleted profile={id} err=\"{e}\"");
  }
}

/// Octo's one-time start: the launch options beside `profile_data`, which is
/// the body of a profile. This app also takes the profile's fields directly.
struct OneTimeStart {
  profile: ProfileRequest,
  headless: bool,
  debug_port: DebugPort,
  flags: Vec<String>,
  url: Option<String>,
  ignored: Vec<String>,
}

impl OneTimeStart {
  fn parse(body: Value) -> Result<Self, ApiError> {
    let mut fields = Fields::new("", body)?;
    let headless = fields.take("headless")?.unwrap_or(false);
    let debug_port = fields.take("debug_port")?.unwrap_or_default();
    let flags = fields.take("flags")?.unwrap_or_default();
    let url: Option<String> = fields.take("url")?;
    fields.ignore(&IGNORED_START_FIELDS);
    let profile_data: serde_json::Map<String, Value> =
      fields.take("profile_data")?.unwrap_or_default();
    let (body, mut ignored) = fields.merged(profile_data);
    let mut profile = ProfileRequest::parse(body, Call::OneTime)?;
    ignored.append(&mut profile.ignored);

    // An automated browser is opened on one page, and the caller drives it
    // from there.
    let pages = profile.start_pages.take().unwrap_or_default();
    let url = match (url, pages.as_slice()) {
      (Some(url), []) => Some(url),
      (None, []) => None,
      (None, [page]) => crate::profile::manager::checked_start_urls(vec![page.clone()])
        .map_err(manager_error)?
        .pop(),
      _ => {
        return Err(coded(
          StatusCode::BAD_REQUEST,
          "FIELD_NOT_SUPPORTED",
          "start_pages: a one-time profile opens one page; open the others through ws_endpoint",
        ))
      }
    };
    Ok(Self {
      profile,
      headless,
      debug_port,
      flags,
      url,
      ignored,
    })
  }
}

/// Create a profile that lives for one session and start it. Its data stays
/// in memory, and the profile is deleted when its browser stops.
pub(super) async fn start_one_time_profile(
  State(state): State<ApiState>,
  Body(body): Body<Value>,
) -> ApiResult {
  let req = OneTimeStart::parse(body)?;
  check_flags("flags", &req.flags)?;
  inline_proxy::sweep(&state.app_handle);
  let (profile, _) = create_from_request(&state.app_handle, req.profile, true).await?;
  let manager = ProfileManager::instance();

  let started = start_profile(
    State(state.clone()),
    Body(StartRequest {
      uuid: octo_uuid(&profile),
      headless: req.headless,
      debug_port: req.debug_port,
      flags: req.flags,
      url: req.url,
      password: None,
      ignored: req.ignored,
      rest: Default::default(),
    }),
  )
  .await;
  if started.is_err() {
    // Nothing will ever stop a browser that did not start, so nothing else
    // would delete the profile.
    if let Err(e) = manager.delete_profile_permanently(&state.app_handle, &profile.id.to_string()) {
      log::warn!("Could not delete one-time profile {}: {e}", profile.name);
    }
    inline_proxy::sweep(&state.app_handle);
  }
  started
}

/// Moves the profiles to the trash, or erases them with `skip_trash_bin`.
pub(super) async fn delete_profiles(
  State(state): State<ApiState>,
  Body(req): Body<DeleteRequest>,
) -> ApiResult {
  let manager = ProfileManager::instance();
  let profiles = manager.list_profiles().map_err(manager_error)?;
  let by_uuid: HashMap<String, String> = profiles
    .iter()
    .map(|profile| (octo_uuid(profile), profile.id.to_string()))
    .collect();
  let ids: Vec<String> = each_once(req.uuids)
    .into_iter()
    .map(|uuid| by_uuid.get(&normalize_id(&uuid)).cloned().unwrap_or(uuid))
    .collect();
  let split = crate::profile::bulk_lock::split(&profiles, &ids);
  let mut result = Deleted {
    protected_uuids: split.skipped.iter().map(|id| normalize_id(id)).collect(),
    ..Default::default()
  };
  for id in split.allowed {
    let uuid = normalize_id(&id);
    if !by_uuid.contains_key(&uuid) {
      result.not_found_uuids.push(id);
      continue;
    }
    if crate::browser_runner::browser_is_running_for(&id) {
      result.active_uuids.push(uuid);
      continue;
    }
    let deleted = if req.skip_trash_bin {
      manager.delete_profile_permanently(&state.app_handle, &id)
    } else {
      manager.delete_profile(&state.app_handle, &id)
    };
    match deleted {
      Ok(()) => result.deleted_uuids.push(uuid),
      Err(e) => {
        result.failed.insert(uuid, described(manager_error(e)).2);
      }
    }
  }
  Ok(result.answer())
}

#[derive(Deserialize)]
pub(super) struct PasswordRequest {
  uuid: String,
  password: String,
  /// Needed to change a password that is set.
  #[serde(default)]
  old_password: Option<String>,
}

pub(super) async fn set_password(Body(req): Body<PasswordRequest>) -> ApiResult {
  let id = find_profile(&req.uuid)?.id.to_string();
  match req.old_password.filter(|old| !old.is_empty()) {
    Some(old) => crate::profile::password::change_profile_password(id, old, req.password).await,
    None => crate::profile::password::set_profile_password(id, req.password).await,
  }
  .map_err(manager_error)?;
  Ok(Json(json!({ "msg": "Profile password has been set" })).into_response())
}

pub(super) async fn clear_password(Body(req): Body<PasswordRequest>) -> ApiResult {
  let id = find_profile(&req.uuid)?.id.to_string();
  crate::profile::password::remove_profile_password(id, req.password)
    .await
    .map_err(manager_error)?;
  Ok(Json(json!({ "msg": "Profile password has been cleared" })).into_response())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_one_time_profile_is_read_from_profile_data_and_from_the_body() {
    let nested = OneTimeStart::parse(json!({
      "profile_data": {
        "title": "Once",
        "fingerprint": { "os": "win" },
        "proxy": { "uuid": "p1" },
        "start_pages": ["example.com"]
      },
      "headless": true,
      "timeout": 120
    }))
    .unwrap();
    assert!(nested.headless);
    assert_eq!(nested.ignored, ["timeout"]);
    assert_eq!(nested.url.as_deref(), Some("https://example.com/"));
    assert_eq!(nested.profile.os.as_deref(), Some("windows"));
    assert_eq!(
      nested.profile.proxy,
      Some(ProxyChoice::Stored("p1".to_string()))
    );
    let flat = OneTimeStart::parse(json!({
      "browser": "camoufox",
      "fingerprint": { "os": "win" },
      "url": "https://example.com"
    }))
    .unwrap();
    assert_eq!(flat.profile.os.as_deref(), Some("windows"));
    assert_eq!(flat.url.as_deref(), Some("https://example.com"));

    for body in [
      json!({ "profile_data": { "start_pages": ["a.example", "b.example"] } }),
      json!({ "profile_data": { "password": "secret-1" } }),
      json!({ "profile_data": { "fingerprint": { "cpu": 4 } } }),
      json!({ "unknown": 1 }),
    ] {
      let (_, code, _) = described(OneTimeStart::parse(body).err().unwrap());
      assert_eq!(code, "FIELD_NOT_SUPPORTED");
    }
  }

  #[test]
  fn the_os_a_profile_has_comes_from_its_choice_or_its_device() {
    let config = |os: Option<&str>, fingerprint: Option<&str>| {
      posed_os(&crate::camoufox_manager::CamoufoxConfig {
        os: os.map(str::to_string),
        fingerprint: fingerprint.map(str::to_string),
        ..Default::default()
      })
    };
    let windows = r#"{"navigator.platform":"Win32"}"#;
    assert_eq!(
      config(Some("linux"), Some(windows)).as_deref(),
      Some("linux")
    );
    assert_eq!(config(None, Some(windows)).as_deref(), Some("windows"));
    assert_eq!(config(None, None), None);
  }

  #[test]
  fn an_engine_is_never_made_as_an_os_it_cannot_be() {
    let other = ["windows", "macos"]
      .into_iter()
      .find(|os| *os != crate::profile::types::get_host_os())
      .unwrap();
    let configs = |browser: &str, os: &str| {
      let mut request =
        ProfileRequest::parse(json!({ "fingerprint": { "os": os } }), Call::Create).unwrap();
      engine_configs(browser, &mut request)
    };
    assert!(configs("fury", other).is_err());
    assert!(configs("fury", &crate::profile::types::get_host_os()).is_ok());
    let (camoufox, _) = configs("camoufox", other).unwrap();
    assert_eq!(camoufox.unwrap().os.as_deref(), Some(other));
    assert!(configs("netscape", other).is_err());
  }

  #[test]
  fn a_profile_without_a_title_gets_a_free_one() {
    let named = |name: &str| BrowserProfile {
      name: name.into(),
      ..Default::default()
    };
    assert_eq!(free_title(&[]), "Profile 1");
    assert_eq!(free_title(&[named("profile 2")]), "Profile 3");
  }
}
