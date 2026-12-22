//! Proxies a request carries as data instead of naming a stored one. A
//! profile here goes online through a stored proxy, so the data becomes one,
//! or finds the one that is already there. A proxy made for a one-time
//! profile goes when no profile uses it any more.

use super::request::NewProxy;
use crate::proxy_manager::{StoredProxy, PROXY_MANAGER};
use std::sync::Mutex;

/// What marks a proxy as made for one-time profiles. A person reads it as the
/// proxy's note; changing it keeps the proxy.
const ONE_TIME_NOTE: &str = "One-time profile (local API)";

/// One-time proxies whose profile is not stored yet, so a sweep must not take
/// them for left over ones. Held while proxies are found, made or swept.
static PENDING: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn pending() -> std::sync::MutexGuard<'static, Vec<String>> {
  PENDING
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The stored proxy behind the data of one request.
pub(super) struct InlineProxy {
  pub id: String,
  /// Made for this request, so a request that fails takes it back.
  created: bool,
  one_time: bool,
}

impl Drop for InlineProxy {
  fn drop(&mut self) {
    if self.one_time {
      let mut pending = pending();
      if let Some(at) = pending.iter().position(|id| *id == self.id) {
        pending.remove(at);
      }
    }
  }
}

impl InlineProxy {
  /// Undo what the request stored.
  pub fn take_back(self, app_handle: &tauri::AppHandle) {
    if self.created {
      if let Err(e) = PROXY_MANAGER.delete_stored_proxy(app_handle, &self.id) {
        log::warn!(
          "Proxy of a failed request kept proxy={} err=\"{e}\"",
          self.id
        );
      }
    }
  }
}

fn is_same(stored: &StoredProxy, wanted: &NewProxy) -> bool {
  let filled = |value: &Option<String>| value.clone().filter(|v| !v.is_empty());
  let (a, b) = (&stored.proxy_settings, &wanted.settings);
  !stored.is_cloud_managed
    && !stored.is_cloud_derived
    && stored.dynamic_proxy_url.is_none()
    && a.proxy_type.eq_ignore_ascii_case(&b.proxy_type)
    && a.host.eq_ignore_ascii_case(&b.host)
    && a.port == b.port
    && filled(&a.username) == filled(&b.username)
    && filled(&a.password) == filled(&b.password)
    && (wanted.rotation_url.is_none() || wanted.rotation_url == stored.rotation_url)
}

/// A name no stored proxy has: `host:port`, then `host:port (2)`.
fn free_name(stored: &[StoredProxy], wanted: &NewProxy) -> String {
  let base = format!("{}:{}", wanted.settings.host, wanted.settings.port);
  let taken = |name: &str| stored.iter().any(|proxy| proxy.name == name);
  if !taken(&base) {
    return base;
  }
  (2..)
    .map(|n| format!("{base} ({n})"))
    .find(|name| !taken(name))
    .unwrap_or(base)
}

/// Find or make the stored proxy for `wanted`.
pub(super) fn store(
  app_handle: &tauri::AppHandle,
  wanted: NewProxy,
  one_time: bool,
) -> Result<InlineProxy, String> {
  let mut pending = pending();
  let stored = PROXY_MANAGER.get_stored_proxies();
  let (id, created) = match stored.iter().find(|proxy| is_same(proxy, &wanted)) {
    Some(proxy) => (proxy.id.clone(), false),
    None => {
      let name = free_name(&stored, &wanted);
      // Synced, it would reach computers where no profile uses it.
      let proxy = if one_time {
        PROXY_MANAGER.create_local_proxy(name, wanted.settings, ONE_TIME_NOTE.to_string())?
      } else {
        PROXY_MANAGER.create_stored_proxy(app_handle, name, wanted.settings)?
      };
      if wanted.rotation_url.is_some() {
        PROXY_MANAGER.set_rotation_url(&proxy.id, wanted.rotation_url)?;
      }
      (proxy.id, true)
    }
  };
  if one_time {
    pending.push(id.clone());
  }
  Ok(InlineProxy {
    id,
    created,
    one_time,
  })
}

/// The one-time proxies nothing holds: no profile, no request under way.
fn left_over(
  stored: &[StoredProxy],
  used: &std::collections::HashSet<String>,
  pending: &[String],
) -> Vec<String> {
  stored
    .iter()
    .filter(|proxy| !proxy.sync_enabled && proxy.note.as_deref() == Some(ONE_TIME_NOTE))
    .map(|proxy| proxy.id.clone())
    .filter(|id| !used.contains(id) && !pending.contains(id))
    .collect()
}

/// Delete the one-time proxies whose profiles are gone. A browser the person
/// closed leaves its proxy to the next sweep.
pub(super) fn sweep(app_handle: &tauri::AppHandle) {
  let pending = pending();
  let Ok(profiles) = crate::profile::ProfileManager::instance().list_profiles() else {
    return;
  };
  let used = profiles.into_iter().filter_map(|p| p.proxy_id).collect();
  for id in left_over(&PROXY_MANAGER.get_stored_proxies(), &used, &pending) {
    if let Err(e) = PROXY_MANAGER.delete_stored_proxy(app_handle, &id) {
      log::debug!("One-time proxy kept proxy={id} err=\"{e}\"");
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::browser::ProxySettings;

  fn wanted(login: Option<&str>) -> NewProxy {
    NewProxy {
      settings: ProxySettings {
        proxy_type: "socks5".into(),
        host: "Proxy.example".into(),
        port: 1080,
        username: login.map(str::to_string),
        password: login.map(|_| "p".into()),
        vless_uri: None,
      },
      rotation_url: None,
    }
  }

  fn stored(name: &str, login: Option<&str>) -> StoredProxy {
    StoredProxy::new(name.into(), wanted(login).settings)
  }

  #[test]
  fn the_same_proxy_is_stored_once() {
    let plain = stored("Mine", None);
    let empty_login = StoredProxy {
      proxy_settings: ProxySettings {
        username: Some(String::new()),
        ..plain.proxy_settings.clone()
      },
      ..plain.clone()
    };
    assert!(is_same(&plain, &wanted(None)));
    assert!(is_same(&empty_login, &wanted(None)));
    assert!(!is_same(&plain, &wanted(Some("u"))));
    let with_link = NewProxy {
      rotation_url: Some("https://provider.example/rotate".into()),
      ..wanted(None)
    };
    assert!(!is_same(&plain, &with_link));
  }

  #[test]
  fn a_new_proxy_gets_a_free_name() {
    let wanted = wanted(Some("u"));
    let mut list = Vec::new();
    for name in [
      "Proxy.example:1080",
      "Proxy.example:1080 (2)",
      "Proxy.example:1080 (3)",
    ] {
      assert_eq!(free_name(&list, &wanted), name);
      list.push(stored(name, None));
    }
  }

  #[test]
  fn only_unused_one_time_proxies_are_left_over() {
    let one_time = |name: &str| StoredProxy {
      note: Some(ONE_TIME_NOTE.into()),
      sync_enabled: false,
      ..stored(name, None)
    };
    let (own, used, starting, over) = (
      stored("own", None),
      one_time("used"),
      one_time("starting"),
      one_time("over"),
    );
    let list = [own, used.clone(), starting.clone(), over.clone()];
    assert_eq!(
      left_over(&list, &[used.id].into_iter().collect(), &[starting.id]),
      [over.id]
    );
  }
}
