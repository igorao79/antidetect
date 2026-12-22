//! Who may use the Octo-compatible local API (fork): any program of this
//! computer (as Octo Browser's own local API, the default), only one that
//! sends the token, or nobody. Kept apart from the app settings, so a script's
//! access never depends on what another window saves there.

use crate::octo_compat_api;
use axum::http::{header, HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const ACCESS_FILE: &str = "local-api.json";
const TOKEN_FILE: &str = "local-api-token.dat";
const TOKEN_MAGIC: &[u8; 6] = b"OWLLAT";
/// The header Octo Browser's clients send their token in.
const OCTO_TOKEN_HEADER: &str = "x-octo-api-token";
/// Where the repository's own scripts look for the token.
pub const TOKEN_ENV: &str = "OWL_LOCAL_API_TOKEN";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
  #[default]
  Open,
  Token,
  Off,
}

#[derive(Debug, Serialize, Deserialize)]
struct Stored {
  access: Access,
}

/// What the Integrations page shows.
#[derive(Debug, Serialize)]
pub struct LocalApi {
  access: Access,
  token: Option<String>,
  /// The port scripts connect to; none while the API is not served.
  port: Option<u16>,
}

fn access_file() -> PathBuf {
  crate::app_dirs::settings_dir().join(ACCESS_FILE)
}

fn token_file() -> PathBuf {
  crate::app_dirs::settings_dir().join(TOKEN_FILE)
}

/// The access in force. A choice that is there and cannot be read never opens
/// the API to everyone: it asks for the token.
pub fn current() -> Access {
  match std::fs::read(access_file()) {
    Ok(bytes) => serde_json::from_slice::<Stored>(&bytes).map_or(Access::Token, |s| s.access),
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Access::Open,
    Err(_) => Access::Token,
  }
}

fn stored_token() -> Option<String> {
  crate::vault::open(&token_file(), TOKEN_MAGIC)
    .inspect_err(|e| log::error!("Local API token not readable err=\"{e}\""))
    .ok()
    .flatten()
}

/// The token for a script the app itself starts, when one is asked for.
pub fn token_for_own_scripts() -> Option<String> {
  stored_token().filter(|_| current() == Access::Token)
}

/// A web page's request says where it comes from; a script's does not. The API
/// is for scripts, so a page is refused whatever it asks.
fn sent_by_a_page(headers: &HeaderMap) -> bool {
  headers.contains_key(header::ORIGIN)
    || headers
      .get("sec-fetch-site")
      .is_some_and(|site| site.as_bytes() != b"none")
}

fn sent_token(headers: &HeaderMap) -> Option<&str> {
  let bearer = headers
    .get(header::AUTHORIZATION)
    .and_then(|value| value.to_str().ok())
    .and_then(|value| value.strip_prefix("Bearer "));
  bearer.or_else(|| headers.get(OCTO_TOKEN_HEADER)?.to_str().ok())
}

fn refusal_for(
  access: Access,
  token: Option<&str>,
  headers: &HeaderMap,
) -> Option<(StatusCode, &'static str)> {
  use subtle::ConstantTimeEq;
  if sent_by_a_page(headers) {
    return Some((StatusCode::FORBIDDEN, "web pages cannot use this API"));
  }
  match access {
    Access::Open => None,
    Access::Off => Some((StatusCode::FORBIDDEN, "the local API is turned off")),
    Access::Token => {
      let matches = token
        .zip(sent_token(headers))
        .is_some_and(|(own, sent)| own.as_bytes().ct_eq(sent.as_bytes()).into());
      (!matches).then_some((StatusCode::UNAUTHORIZED, "token missing or wrong"))
    }
  }
}

/// Why this request is not served, if it is not.
pub fn refusal(headers: &HeaderMap) -> Option<(StatusCode, &'static str)> {
  let access = current();
  let token = if access == Access::Token {
    stored_token()
  } else {
    None
  };
  refusal_for(access, token.as_deref(), headers)
}

/// Store the choice. The token lives as long as the choice that needs it, so
/// leaving that choice and coming back makes a new one.
fn store(access: Access) -> Result<(), String> {
  let failed = |e: String| crate::coded_failure("SETTINGS_SAVE_FAILED", e);
  match access {
    Access::Token if stored_token().is_none() => {
      let token = crate::settings_manager::SettingsManager::random_token();
      crate::vault::seal(&token_file(), TOKEN_MAGIC, &token).map_err(failed)?;
    }
    Access::Token => {}
    Access::Open | Access::Off => match std::fs::remove_file(token_file()) {
      Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(failed(e.to_string())),
      _ => {}
    },
  }
  let json = serde_json::to_vec(&Stored { access }).map_err(|e| failed(e.to_string()))?;
  crate::app_dirs::write_owner_only(&access_file(), &json).map_err(|e| failed(e.to_string()))
}

fn shown() -> LocalApi {
  LocalApi {
    access: current(),
    token: token_for_own_scripts(),
    port: octo_compat_api::port().filter(|_| current() != Access::Off),
  }
}

#[tauri::command]
pub async fn get_local_api() -> Result<LocalApi, String> {
  crate::profile::manager::run_blocking(shown)
    .await
    .map_err(|e| crate::coded_failure("SETTINGS_LOAD_FAILED", e))
}

#[tauri::command]
pub async fn set_local_api_access(
  app_handle: tauri::AppHandle,
  access: Access,
) -> Result<LocalApi, String> {
  let shown = crate::profile::manager::run_blocking(move || store(access).map(|()| shown()))
    .await
    .map_err(|e| crate::coded_failure("SETTINGS_SAVE_FAILED", e))??;
  log::info!("Local API access changed access={access:?}");
  octo_compat_api::spawn(app_handle);
  Ok(shown)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
    pairs
      .iter()
      .map(|&(name, value)| {
        (
          header::HeaderName::from_static(name),
          value.parse().unwrap(),
        )
      })
      .collect()
  }

  fn status(access: Access, pairs: &[(&'static str, &str)]) -> Option<u16> {
    refusal_for(access, Some("secret"), &headers(pairs)).map(|(status, _)| status.as_u16())
  }

  #[test]
  fn scripts_work_as_before_until_a_token_is_asked_for() {
    assert_eq!(status(Access::Open, &[]), None);
    // What Node's fetch sends.
    assert_eq!(status(Access::Open, &[("sec-fetch-mode", "cors")]), None);
    assert_eq!(status(Access::Off, &[]), Some(403));
    assert_eq!(status(Access::Token, &[]), Some(401));
    let bearer = |token| [("authorization", token)];
    assert_eq!(status(Access::Token, &bearer("Bearer secret")), None);
    assert_eq!(status(Access::Token, &bearer("Bearer secre")), Some(401));
    assert_eq!(
      status(Access::Token, &[("x-octo-api-token", "secret")]),
      None
    );
    // No token stored: nothing opens it.
    let nothing = refusal_for(Access::Token, None, &headers(&bearer("Bearer ")));
    assert_eq!(nothing.map(|(status, _)| status.as_u16()), Some(401));
  }

  #[test]
  fn a_web_page_is_refused_whatever_the_setting() {
    for access in [Access::Open, Access::Token] {
      for page in [
        ("origin", "https://example.com"),
        ("origin", "null"),
        ("sec-fetch-site", "cross-site"),
      ] {
        let sent = [page, ("authorization", "Bearer secret")];
        assert_eq!(status(access, &sent), Some(403), "{page:?}");
      }
    }
    // The person's own address bar.
    assert_eq!(status(Access::Open, &[("sec-fetch-site", "none")]), None);
  }

  #[test]
  fn the_choice_is_kept_and_the_token_lives_with_it() {
    let root = tempfile::tempdir().unwrap();
    let _guard = crate::app_dirs::set_test_data_dir(root.path().to_path_buf());
    assert_eq!(current(), Access::Open);
    store(Access::Token).unwrap();
    let first = token_for_own_scripts().unwrap();
    store(Access::Token).unwrap();
    assert_eq!(token_for_own_scripts().as_deref(), Some(first.as_str()));
    let on_disk = std::fs::read(token_file()).unwrap();
    assert!(!String::from_utf8_lossy(&on_disk).contains(&first));

    store(Access::Off).unwrap();
    assert_eq!((current(), stored_token()), (Access::Off, None));
    store(Access::Token).unwrap();
    assert_ne!(token_for_own_scripts().unwrap(), first);

    std::fs::write(access_file(), b"{").unwrap();
    assert_eq!(current(), Access::Token, "never open by accident");
  }
}
