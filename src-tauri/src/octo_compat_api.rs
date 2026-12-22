//! Octo Browser compatible Local Client API.
//!
//! Serves the subset of Octo's local API that automation scripts use
//! (`/api/profiles/start`, `/stop`, `/force_stop`, `/active`) on
//! `127.0.0.1:58888`, so a script written for Octo drives Antidetect profiles
//! unchanged. Like Octo's, it takes no token: it only listens on loopback,
//! rejects requests whose `Host` is not a loopback name (DNS rebinding), and
//! only accepts JSON bodies, which a web page cannot send cross-origin
//! without a CORS preflight this server never answers.
//!
//! Profiles are addressed by their id, with or without dashes (Octo uses
//! 32-character hex ids).
//!
//! The profile, proxy and tag calls of Octo's cloud automation API
//! (`/api/v2/automation/profiles`, `/proxies`, `/tags`: list, read, create,
//! edit, delete, cookie import) are served here too, against local data, with
//! Octo's `{success, msg, data, code}` envelope. What a profile or proxy body
//! may say, and which of Octo's fields mean nothing here, is in `request.rs`.

mod answer;
mod deletion;
mod inline_proxy;
mod profiles;
mod proxies;
mod request;

use axum::{
  extract::{Path, Query, Request, State},
  http::{header, StatusCode},
  middleware::{self, Next},
  response::{IntoResponse, Response},
  routing::{get, patch, post},
  Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::local_api_guard::{scripts_only, serve};
use crate::profile::edit;
use crate::profile::{BrowserProfile, ProfileManager};
use answer::{bad_request, envelope, manager_error, ApiError, ApiResult, Body};
use request::{check_flags, Fields, IGNORED_START_FIELDS};

pub const DEFAULT_PORT: u16 = 58888;

/// What a start through this API recorded, so `/active` can report the
/// endpoint the caller connected to.
#[derive(Clone)]
struct Session {
  headless: bool,
  debug_port: u16,
  ws_endpoint: String,
  start_time: u64,
}

static SESSIONS: LazyLock<Mutex<HashMap<String, Session>>> =
  LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone)]
struct ApiState {
  app_handle: tauri::AppHandle,
}

/// `debug_port` is `true` (pick a free port), `false`/absent (pick one too:
/// automation always needs it) or a fixed port number.
#[derive(Deserialize, Default)]
#[serde(untagged)]
enum DebugPort {
  // Either value picks a free port; the flag is only parsed.
  Flag(#[allow(dead_code)] bool),
  Port(u16),
  /// Octo answers the port as text, and scripts send it back that way.
  Text(String),
  #[default]
  Unset,
}

#[derive(Deserialize)]
struct StartRequest {
  uuid: String,
  #[serde(default)]
  headless: bool,
  #[serde(default)]
  debug_port: DebugPort,
  /// Octo passes extra Chromium switches here. Accepted for compatibility;
  /// engines are launched with their own managed switch set.
  #[serde(default)]
  flags: Vec<String>,
  #[serde(default)]
  url: Option<String>,
  /// Opens a password-protected profile that is locked.
  #[serde(default)]
  password: Option<String>,
  /// What the call that led here already found to have no effect.
  #[serde(skip)]
  ignored: Vec<String>,
  #[serde(flatten)]
  rest: serde_json::Map<String, Value>,
}

#[derive(Deserialize)]
struct UuidRequest {
  uuid: String,
}

#[derive(Serialize)]
struct ProfileState {
  uuid: String,
  state: &'static str,
  headless: bool,
  start_time: u64,
  ws_endpoint: String,
  debug_port: u16,
  browser_pid: Option<u32>,
  browser: String,
  /// The fields of the request that have no effect here.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  ignored: Vec<String>,
}

fn normalize_id(id: &str) -> String {
  id.trim().replace('-', "").to_ascii_lowercase()
}

fn octo_uuid(profile: &BrowserProfile) -> String {
  normalize_id(&profile.id.to_string())
}

fn find_profile(uuid: &str) -> Result<BrowserProfile, ApiError> {
  let wanted = normalize_id(uuid);
  if wanted.is_empty() {
    return Err(bad_request("uuid is required"));
  }
  ProfileManager::instance()
    .list_profiles()
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .into_iter()
    .find(|p| octo_uuid(p) == wanted)
    .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("profile {uuid} not found")))
}

fn now_secs() -> u64 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .unwrap_or_default()
    .as_secs()
}

async fn free_port() -> Result<u16, ApiError> {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
    .await
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
  listener
    .local_addr()
    .map(|addr| addr.port())
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// The endpoint an automation library connects to: CDP for Wayfern (Chromium),
/// WebDriver BiDi for Camoufox (Firefox).
async fn ws_endpoint(browser: &str, port: u16) -> String {
  if browser == "camoufox" {
    return format!("ws://127.0.0.1:{port}/session");
  }
  let url = format!("http://127.0.0.1:{port}/json/version");
  let client = reqwest::Client::builder()
    .no_proxy()
    .timeout(std::time::Duration::from_secs(2))
    .build();
  if let Ok(client) = client {
    // The browser needs a moment after spawn before DevTools answers.
    for _ in 0..30 {
      if let Ok(resp) = client.get(&url).send().await {
        if let Ok(body) = resp.json::<serde_json::Value>().await {
          if let Some(ws) = body.get("webSocketDebuggerUrl").and_then(|v| v.as_str()) {
            return ws.to_string();
          }
        }
      }
      tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
  }
  format!("ws://127.0.0.1:{port}/devtools/browser")
}

async fn start_profile(State(state): State<ApiState>, Body(req): Body<StartRequest>) -> ApiResult {
  let profile = find_profile(&req.uuid)?;
  let mut rest = Fields::new("", Value::Object(req.rest))?;
  rest.ignore(&IGNORED_START_FIELDS);
  let mut ignored = req.ignored;
  ignored.extend(rest.finish()?);
  if check_flags("flags", &req.flags)? {
    ignored.push("flags".to_string());
  }
  if crate::browser_runner::browser_is_running_for(&profile.id.to_string()) {
    return Err(ApiError(
      StatusCode::CONFLICT,
      "profile is already running".to_string(),
    ));
  }
  if let Some(candidate) = req.url.as_deref() {
    if !crate::mcp_server::is_navigable_url(candidate) {
      return Err(bad_request("url must be http, https or about:blank"));
    }
  }
  if !req.flags.is_empty() {
    log::info!(
      "Local API custom flags ignored profile={} count={}",
      profile.id,
      req.flags.len()
    );
  }

  let port = match req.debug_port {
    DebugPort::Port(port) if port >= 1024 => port,
    DebugPort::Port(_) => return Err(bad_request("debug_port must be 1024-65534")),
    DebugPort::Text(text) => text
      .trim()
      .parse()
      .ok()
      .filter(|port| *port >= 1024)
      .ok_or_else(|| bad_request("debug_port must be 1024-65534"))?,
    DebugPort::Flag(_) | DebugPort::Unset => free_port().await?,
  };
  if let Some(password) = req.password.filter(|password| !password.is_empty()) {
    crate::profile::password::unlock_profile(profile.id.to_string(), password)
      .await
      .map_err(manager_error)?;
  }

  crate::team_lock::acquire_team_lock_if_needed(&profile)
    .await
    .map_err(|e| ApiError(StatusCode::CONFLICT, e.to_string()))?;

  let launched = crate::browser_runner::launch_browser_profile_impl(
    state.app_handle.clone(),
    profile.clone(),
    req.url,
    crate::browser_runner::LaunchOptions::automation(Some(port), req.headless),
  )
  .await;
  let launched = match launched {
    Ok(launched) => launched,
    Err(e) => {
      // Taken above, so nothing else gives it back. A browser that did start
      // (another launch won) keeps it.
      if !crate::browser_runner::browser_is_running_for(&profile.id.to_string()) {
        crate::team_lock::release_team_lock_if_needed(&profile).await;
      }
      return Err(ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()));
    }
  };

  let session = Session {
    headless: req.headless,
    debug_port: port,
    ws_endpoint: ws_endpoint(&launched.browser, port).await,
    start_time: now_secs(),
  };
  let uuid = octo_uuid(&launched);
  if let Ok(mut sessions) = SESSIONS.lock() {
    sessions.insert(uuid.clone(), session.clone());
  }

  Ok(
    Json(ProfileState {
      uuid,
      state: "STARTED",
      headless: session.headless,
      start_time: session.start_time,
      ws_endpoint: session.ws_endpoint,
      debug_port: session.debug_port,
      browser_pid: launched.process_id,
      browser: launched.browser,
      ignored,
    })
    .into_response(),
  )
}

async fn stop_profile(State(state): State<ApiState>, Body(req): Body<UuidRequest>) -> ApiResult {
  let profile = find_profile(&req.uuid)?;
  crate::browser_runner::BrowserRunner::instance()
    .kill_browser_process(state.app_handle.clone(), &profile)
    .await
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
  crate::team_lock::release_team_lock_if_needed(&profile).await;
  if let Ok(mut sessions) = SESSIONS.lock() {
    sessions.remove(&octo_uuid(&profile));
  }
  if profile.temporary {
    inline_proxy::sweep(&state.app_handle);
  }
  Ok(Json(json!({ "msg": "Profile stopped" })).into_response())
}

fn profile_json(profile: &BrowserProfile) -> serde_json::Value {
  json!({
    "uuid": octo_uuid(profile),
    "title": profile.name,
    "tags": profile.tags,
    "description": profile.note,
    "start_pages": profile.start_urls,
    "has_password": profile.password_protected,
    "browser": profile.browser,
    "version": profile.version,
    "proxy": profile.proxy_id.as_ref().map(|id| json!({ "uuid": id })),
    "status": if crate::browser_runner::browser_is_running_for(&profile.id.to_string()) { 1 } else { 0 },
    "created_at": profile.created_at,
    "updated_at": profile.updated_at,
  })
}

/// Octo's list filters. Without `page_len` the whole list is returned.
#[derive(Deserialize, Default)]
struct ListQuery {
  /// Part of a title, in any letter case.
  #[serde(default)]
  search: Option<String>,
  /// Comma-separated tags; a profile is listed when it carries all of them.
  #[serde(default)]
  search_tags: Option<String>,
  #[serde(default)]
  page: usize,
  #[serde(default)]
  page_len: Option<usize>,
}

fn matches_query(profile: &BrowserProfile, query: &ListQuery) -> bool {
  let title_matches = query.search.as_deref().is_none_or(|search| {
    profile
      .name
      .to_lowercase()
      .contains(&search.trim().to_lowercase())
  });
  let tags_match = query.search_tags.as_deref().is_none_or(|tags| {
    tags
      .split(',')
      .map(str::trim)
      .filter(|tag| !tag.is_empty())
      .all(|tag| profile.tags.iter().any(|own| own == tag))
  });
  title_matches && tags_match
}

/// The `page` of `items` that `page_len` asks for, or all of them.
fn page_of<T>(items: Vec<T>, page: usize, page_len: Option<usize>) -> Vec<T> {
  match page_len {
    Some(len) => items
      .into_iter()
      .skip(page.saturating_mul(len))
      .take(len)
      .collect(),
    None => items,
  }
}

async fn list_profiles(Query(query): Query<ListQuery>) -> ApiResult {
  let profiles: Vec<BrowserProfile> = ProfileManager::instance()
    .list_profiles()
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .into_iter()
    .filter(|p| !p.temporary && matches_query(p, &query))
    .collect();
  let total_count = profiles.len();
  let data: Vec<serde_json::Value> = page_of(profiles, query.page, query.page_len)
    .iter()
    .map(profile_json)
    .collect();
  Ok(
    Json(json!({
      "success": true,
      "msg": "",
      "data": data,
      "code": null,
      "total_count": total_count,
      "page": query.page,
    }))
    .into_response(),
  )
}

async fn get_profile(Path(uuid): Path<String>) -> ApiResult {
  Ok(envelope(profile_json(&find_profile(&uuid)?)))
}

/// The cookie calls answer 400 for whatever stopped them.
fn cookie_error(error: String) -> ApiError {
  ApiError(StatusCode::BAD_REQUEST, error)
}

/// Octo's cookie import: `cookies` is a list in the browser-extension export
/// shape (`domain`, `name`, `value`, `path`, `expirationDate`, ...).
#[derive(Deserialize)]
struct ImportCookiesRequest {
  cookies: Vec<serde_json::Value>,
}

async fn import_cookies(
  State(state): State<ApiState>,
  Path(uuid): Path<String>,
  Body(req): Body<ImportCookiesRequest>,
) -> ApiResult {
  let profile = find_profile(&uuid)?;
  if crate::browser_runner::browser_is_running_for(&profile.id.to_string()) {
    return Err(ApiError(
      StatusCode::CONFLICT,
      "the profile is running; stop it before importing cookies".to_string(),
    ));
  }
  let content = serde_json::Value::Array(req.cookies).to_string();
  let result = crate::cookie_manager::CookieManager::import_cookies(
    &state.app_handle,
    &profile.id.to_string(),
    &content,
  )
  .await
  .map_err(cookie_error)?;
  Ok(envelope(json!({
    "imported": result.cookies_imported,
    "replaced": result.cookies_replaced,
    "errors": result.errors,
  })))
}

/// Antidetect extension: the profile's cookies in the shape `import_cookies`
/// takes, so they can be moved between profiles by a script.
async fn export_cookies(Path(uuid): Path<String>) -> ApiResult {
  let profile = find_profile(&uuid)?;
  let exported =
    crate::cookie_manager::CookieManager::export_cookies(&profile.id.to_string(), "json")
      .map_err(cookie_error)?;
  let cookies: serde_json::Value = serde_json::from_str(&exported)
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
  Ok(envelope(cookies))
}

/// Tags are the names profiles carry; a tag's `uuid` is its name.
async fn list_tags() -> ApiResult {
  let tags = crate::tag_manager::TAG_MANAGER
    .lock()
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .get_all_tags()
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
  Ok(envelope(json!(tags
    .iter()
    .map(|tag| json!({ "uuid": tag, "name": tag }))
    .collect::<Vec<_>>())))
}

/// Scripts ask this to learn whether the client is up and signed in. There is
/// no account here: the name is the one this app has on its Owl server.
async fn username() -> ApiResult {
  let name = crate::workspace::current().map_or("Owl".to_string(), |info| info.member.name);
  Ok(Json(json!({ "username": name })).into_response())
}

/// The installed version and the newest one. The app updates itself, so
/// nothing here ever requires an update.
async fn app_version() -> ApiResult {
  let current = crate::app_auto_updater::AppAutoUpdater::get_current_version();
  let latest = crate::app_auto_updater::check_for_app_updates()
    .await
    .map_err(manager_error)?
    .map_or_else(|| current.clone(), |update| update.new_version);
  Ok(
    Json(json!({ "current": current, "latest": latest, "update_required": false })).into_response(),
  )
}

#[derive(Deserialize)]
struct CreateTagRequest {
  name: String,
}

/// A tag exists here once a profile carries it, so there is nothing to store;
/// the answer is the tag a profile can be given.
async fn create_tag(Body(req): Body<CreateTagRequest>) -> ApiResult {
  let name = edit::checked_tags(vec![req.name])
    .map_err(manager_error)?
    .pop()
    .ok_or_else(|| bad_request("name is required"))?;
  Ok(envelope(json!({ "uuid": name, "name": name })))
}

/// The robot's own request, with the profiles named the way this API names
/// them.
#[derive(Deserialize)]
struct CookieRobotBody {
  uuids: Vec<String>,
  #[serde(flatten)]
  request: crate::cookie_robot::CookieRobotRequest,
}

fn cookie_robot_json() -> serde_json::Value {
  serde_json::to_value(crate::cookie_robot::status()).unwrap_or_default()
}

/// Not part of Octo's API: start the Cookie Robot on a set of profiles.
async fn start_cookie_robot(
  State(state): State<ApiState>,
  Body(req): Body<CookieRobotBody>,
) -> ApiResult {
  let mut request = req.request;
  request.profile_ids.clear();
  for uuid in &req.uuids {
    request.profile_ids.push(find_profile(uuid)?.id.to_string());
  }
  crate::cookie_robot::start(state.app_handle.clone(), request).map_err(|e| {
    let status = if e.contains("COOKIE_ROBOT_ALREADY_RUNNING") {
      StatusCode::CONFLICT
    } else {
      StatusCode::BAD_REQUEST
    };
    ApiError(status, e)
  })?;
  Ok(envelope(cookie_robot_json()))
}

#[derive(Deserialize)]
struct SynchronizerStartRequest {
  /// The profile whose input is mirrored.
  leader: String,
  followers: Vec<String>,
  #[serde(default)]
  headless: bool,
}

#[derive(Deserialize)]
struct SynchronizerStopRequest {
  session_id: String,
}

/// Not part of Octo's API: start the profiles and mirror the leader's input
/// in the followers.
async fn start_synchronizer(
  State(state): State<ApiState>,
  Body(req): Body<SynchronizerStartRequest>,
) -> ApiResult {
  let leader = find_profile(&req.leader)?.id.to_string();
  let mut followers = Vec::new();
  for uuid in &req.followers {
    followers.push(find_profile(uuid)?.id.to_string());
  }
  let session = crate::synchronizer::SynchronizerManager::instance()
    .start_session_with(state.app_handle.clone(), leader, followers, req.headless)
    .await
    .map_err(bad_request)?;
  Ok(envelope(json!(session)))
}

async fn stop_synchronizer(
  State(state): State<ApiState>,
  Body(req): Body<SynchronizerStopRequest>,
) -> ApiResult {
  crate::synchronizer::SynchronizerManager::instance()
    .stop_session(state.app_handle.clone(), &req.session_id)
    .await
    .map_err(|e| ApiError(StatusCode::NOT_FOUND, e))?;
  Ok(envelope(json!({ "stopped": true })))
}

#[cfg(debug_assertions)]
#[derive(Deserialize)]
struct SynchronizerBidiRequest {
  uuid: String,
  method: String,
  #[serde(default)]
  params: serde_json::Value,
}

/// Debug builds only: send a WebDriver BiDi command to a Camoufox profile of a
/// running synchronizer session through the session the synchronizer holds,
/// the only one the browser takes. The scenarios drive a leader and read a
/// follower this way.
#[cfg(debug_assertions)]
async fn synchronizer_bidi(Body(req): Body<SynchronizerBidiRequest>) -> ApiResult {
  let profile = find_profile(&req.uuid)?;
  let port = running_debug_port(&profile)
    .await
    .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Profile is not running".to_string()))?;
  let result = crate::synchronizer_bidi::call_held(port, &req.method, req.params)
    .await
    .map_err(bad_request)?;
  Ok(envelope(result))
}

async fn cookie_robot_status() -> ApiResult {
  Ok(envelope(cookie_robot_json()))
}

async fn stop_cookie_robot() -> ApiResult {
  let stopped = crate::cookie_robot::stop();
  Ok(envelope(json!({ "stopped": stopped })))
}

/// The debug port of a running profile this API did not start itself (the
/// app restarted, or the profile was launched from the UI), read back from the
/// browser process.
async fn running_debug_port(profile: &BrowserProfile) -> Option<u16> {
  let profiles_dir = ProfileManager::instance().get_profiles_dir();
  let path = crate::ephemeral_dirs::get_effective_profile_path(profile, &profiles_dir);
  let path = path.to_string_lossy();
  match profile.browser.as_str() {
    "camoufox" => crate::camoufox_manager::CamoufoxManager::instance()
      .find_camoufox_by_profile(&path)
      .await
      .ok()
      .flatten()
      .and_then(|instance| instance.cdp_port),
    "fury" => crate::fury::process::find_by_profile(&path).and_then(|process| process.cdp_port),
    _ => None,
  }
}

async fn active_profiles() -> ApiResult {
  let profiles = ProfileManager::instance()
    .list_profiles()
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
  let sessions = SESSIONS.lock().map(|s| s.clone()).unwrap_or_default();
  let mut active = Vec::new();
  for profile in profiles {
    if !crate::browser_runner::browser_is_running_for(&profile.id.to_string()) {
      continue;
    }
    let uuid = octo_uuid(&profile);
    let session = match sessions.get(&uuid) {
      Some(session) => session.clone(),
      None => {
        let debug_port = running_debug_port(&profile).await.unwrap_or(0);
        Session {
          headless: false,
          debug_port,
          ws_endpoint: if debug_port == 0 {
            String::new()
          } else {
            ws_endpoint(&profile.browser, debug_port).await
          },
          start_time: profile.last_launch.unwrap_or(0),
        }
      }
    };
    active.push(ProfileState {
      state: "STARTED",
      headless: session.headless,
      start_time: session.start_time,
      ws_endpoint: session.ws_endpoint,
      debug_port: session.debug_port,
      browser_pid: profile.process_id,
      browser: profile.browser.clone(),
      ignored: Vec::new(),
      uuid,
    });
  }
  Ok(Json(active).into_response())
}

/// Reject requests addressed to anything but a loopback host name (a page on
/// a rebound DNS name reaches this socket with its own name in `Host`), and
/// those the person's choice does not let in.
async fn require_access(request: Request, next: Next) -> Response {
  let host = request
    .headers()
    .get(header::HOST)
    .and_then(|h| h.to_str().ok())
    .unwrap_or_default();
  let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
  if !matches!(name, "127.0.0.1" | "localhost" | "[::1]") {
    return ApiError(StatusCode::FORBIDDEN, "forbidden host".to_string()).into_response();
  }
  match crate::local_api_access::refusal(request.headers()) {
    Some((status, reason)) => ApiError(status, reason.to_string()).into_response(),
    None => next.run(request).await,
  }
}

fn router(app_handle: tauri::AppHandle) -> Router {
  let router = Router::new()
    .route("/api/profiles/start", post(start_profile))
    .route("/api/profiles/stop", post(stop_profile))
    .route("/api/profiles/force_stop", post(stop_profile))
    .route("/api/profiles/active", get(active_profiles))
    .route(
      "/api/profiles/one_time/start",
      post(profiles::start_one_time_profile),
    )
    .route(
      "/api/profiles/password",
      post(profiles::set_password).delete(profiles::clear_password),
    )
    .route("/api/proxies/check", post(proxies::check_proxy))
    .route("/api/username", get(username))
    .route("/api/update", get(app_version))
    .route(
      "/api/v2/automation/profiles",
      get(list_profiles)
        .post(profiles::create_profile)
        .delete(profiles::delete_profiles),
    )
    .route(
      "/api/v2/automation/profiles/{uuid}",
      get(get_profile).patch(profiles::update_profile),
    )
    .route(
      "/api/v2/automation/profiles/{uuid}/import_cookies",
      post(import_cookies),
    )
    .route(
      "/api/v2/automation/profiles/{uuid}/cookies",
      get(export_cookies),
    )
    .route("/api/v2/automation/tags", get(list_tags).post(create_tag))
    .route(
      "/api/v2/automation/proxies",
      get(proxies::list_proxies)
        .post(proxies::create_proxy)
        .delete(proxies::delete_proxies),
    )
    .route(
      "/api/v2/automation/proxies/{uuid}",
      patch(proxies::update_proxy).delete(proxies::delete_proxy),
    )
    .route(
      "/api/v2/automation/synchronizer",
      post(start_synchronizer).delete(stop_synchronizer),
    )
    .route(
      "/api/v2/automation/cookie_robot",
      get(cookie_robot_status)
        .post(start_cookie_robot)
        .delete(stop_cookie_robot),
    );
  #[cfg(debug_assertions)]
  let router = router.route(
    "/api/v2/automation/synchronizer/bidi",
    post(synchronizer_bidi),
  );
  router
    .layer(middleware::from_fn(require_access))
    .with_state(ApiState { app_handle })
}

/// The port the API is served on. `ANTIDETECT_LOCAL_API_PORT` overrides it;
/// `0` turns the API off.
pub fn port() -> Option<u16> {
  let port = std::env::var("ANTIDETECT_LOCAL_API_PORT")
    .ok()
    .and_then(|v| v.parse::<u16>().ok())
    .unwrap_or(DEFAULT_PORT);
  (port != 0).then_some(port)
}

static SERVER: Mutex<Option<tauri::async_runtime::JoinHandle<()>>> = Mutex::new(None);

/// Serve the API as the person's choice says, now and after every change of
/// it: turned off, it leaves the port to others. A busy port (for example Octo
/// Browser itself running) is logged and skipped.
pub fn spawn(app_handle: tauri::AppHandle) {
  let mut server = SERVER.lock().unwrap_or_else(|e| e.into_inner());
  let access = crate::local_api_access::current();
  let served = port().filter(|_| access != crate::local_api_access::Access::Off);
  let Some(port) = served else {
    if let Some(running) = server.take() {
      running.abort();
    }
    log::info!("Octo-compatible local API disabled");
    return;
  };
  // A running server reads the choice at every request.
  if server
    .as_ref()
    .is_some_and(|running| !running.inner().is_finished())
  {
    return;
  }
  *server = Some(tauri::async_runtime::spawn(async move {
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
      Ok(listener) => listener,
      Err(e) => {
        log::warn!("Octo-compatible local API not started on 127.0.0.1:{port}: {e}");
        return;
      }
    };
    log::info!("Octo-compatible local API listening on 127.0.0.1:{port}");
    if let Err(e) = serve(listener, scripts_only(router(app_handle))).await {
      log::error!("Octo-compatible local API stopped: {e}");
    }
  }));
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn ids_match_with_or_without_dashes() {
    assert_eq!(
      normalize_id("5A1B2C3D-0000-4000-8000-00000000ABCD"),
      "5a1b2c3d00004000800000000000abcd"
    );
    assert_eq!(
      normalize_id(" 5a1b2c3d00004000800000000000abcd "),
      "5a1b2c3d00004000800000000000abcd"
    );
  }

  #[test]
  fn a_page_is_cut_only_when_a_length_is_asked_for() {
    let items: Vec<u32> = (0..7).collect();
    assert_eq!(page_of(items.clone(), 0, None), items);
    assert_eq!(page_of(items.clone(), 1, Some(3)), vec![3, 4, 5]);
    assert_eq!(page_of(items.clone(), 2, Some(3)), vec![6]);
    assert!(page_of(items, 9, Some(3)).is_empty());
  }

  #[test]
  fn proxy_types_are_checked_in_any_letter_case() {
    for (sent, stored) in [("SOCKS5", "socks5"), ("ssh", "ssh"), ("socks", "socks5")] {
      assert_eq!(
        request::supported_proxy_type(sent).ok().as_deref(),
        Some(stored)
      );
    }
    assert!(request::supported_proxy_type("vless").is_err());
  }

  #[test]
  fn debug_port_accepts_octo_shapes() {
    let flag: StartRequest = serde_json::from_str(r#"{"uuid":"x","debug_port":true}"#).unwrap();
    assert!(matches!(flag.debug_port, DebugPort::Flag(true)));
    let port: StartRequest = serde_json::from_str(r#"{"uuid":"x","debug_port":9222}"#).unwrap();
    assert!(matches!(port.debug_port, DebugPort::Port(9222)));
    let text: StartRequest = serde_json::from_str(r#"{"uuid":"x","debug_port":"9222"}"#).unwrap();
    assert!(matches!(text.debug_port, DebugPort::Text(port) if port == "9222"));
    let unset: StartRequest = serde_json::from_str(r#"{"uuid":"x"}"#).unwrap();
    assert!(matches!(unset.debug_port, DebugPort::Unset));
    assert!(!unset.headless);
  }
}
