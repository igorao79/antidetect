//! Octo's profile and proxy bodies in this app's terms.
//!
//! A request is never answered as done while a field that changes what the
//! profile is or how it goes online was dropped: such a field is named in the
//! error, and nothing changes. The fields that mean nothing here are the
//! `IGNORED_*` lists below; an answer names the ones it met.

use super::answer::{coded, ApiError};
use crate::browser::ProxySettings;
use crate::group_bookmarks::GroupBookmark;
use axum::http::StatusCode;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// Where Octo files a profile, how its cards look, and what its cloud keeps
/// of it. A profile here is always kept whole on this computer.
const IGNORED_PROFILE_FIELDS: [&str; 7] = [
  "extra_info",
  "folder",
  "image",
  "images_load_limit",
  "local_cache",
  "pinned_tag",
  "storage_options",
];
/// How Octo's own client waits for its cloud.
pub(super) const IGNORED_START_FIELDS: [&str; 2] = ["only_local", "timeout"];
/// The caller's own label.
pub(super) const IGNORED_PROXY_FIELDS: [&str; 1] = ["external_id"];

/// Browser switches that decide the route or the identity. The engines are
/// started with their own, so a caller must learn that these do not apply; the
/// others are only left out.
const REFUSED_FLAGS: [&str; 13] = [
  "--accept-lang",
  "--disable-extensions-except",
  "--dns",
  "--force-webrtc",
  "--host-",
  "--lang",
  "--load-extension",
  "--no-proxy-server",
  "--profile-directory",
  "--proxy",
  "--user-agent",
  "--user-data-dir",
  "--webrtc",
];

/// Which call a profile body came with: not every field fits every call.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Call {
  Create,
  Edit,
  OneTime,
}

/// The proxy a body names.
#[derive(Debug, PartialEq)]
pub(super) enum ProxyChoice {
  Detach,
  /// The id of a stored proxy, with or without dashes.
  Stored(String),
  New(NewProxy),
}

#[derive(Debug, PartialEq)]
pub(super) struct NewProxy {
  pub settings: ProxySettings,
  /// The provider's "change IP" link.
  pub rotation_url: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct ProfileRequest {
  pub title: Option<String>,
  pub description: Option<String>,
  pub tags: Option<Vec<String>>,
  pub start_pages: Option<Vec<String>>,
  pub bookmarks: Option<Vec<GroupBookmark>>,
  pub password: Option<String>,
  /// A cookie list as text, in any form the cookie import reads.
  pub cookies: Option<String>,
  /// `None` when the body does not mention the proxy.
  pub proxy: Option<ProxyChoice>,
  /// `windows`, `macos` or `linux`.
  pub os: Option<String>,
  /// The language sites see, in the profile's own form.
  pub language: Option<String>,
  pub dns_server: Option<String>,
  /// Not Octo's: the engine, `camoufox` (default), `fury` or `wayfern`.
  pub browser: Option<String>,
  /// Not Octo's, Camoufox only: the language of the browser's own interface.
  pub interface_language: Option<String>,
  /// The fields that mean nothing here.
  pub ignored: Vec<String>,
}

/// The fields of one object, taken one by one so what is left is known.
pub(super) struct Fields {
  prefix: &'static str,
  map: Map<String, Value>,
  refused: Vec<String>,
  ignored: Vec<String>,
}

/// Whether a value asks for nothing.
fn is_nothing(value: &Value) -> bool {
  match value {
    Value::Null => true,
    Value::String(text) => text.trim().is_empty(),
    Value::Array(items) => items.is_empty(),
    Value::Object(map) => map.is_empty(),
    Value::Bool(_) | Value::Number(_) => false,
  }
}

fn invalid(field: &str, wanted: impl std::fmt::Display) -> ApiError {
  coded(
    StatusCode::BAD_REQUEST,
    "VALIDATION_ERROR",
    format!("{field}: {wanted}"),
  )
}

/// The error that names what this app cannot do.
fn refusal(refused: &[String]) -> ApiError {
  let hint = |field: &str| match field {
    "password" => " (set it with POST /api/profiles/password)",
    "cookies" => " (send them to /api/v2/automation/profiles/{uuid}/import_cookies)",
    _ => "",
  };
  let names: Vec<String> = refused
    .iter()
    .map(|field| format!("{field}{}", hint(field)))
    .collect();
  let device = if refused.iter().any(|f| f.starts_with("fingerprint.")) {
    " The device is drawn by the app from fingerprint.os."
  } else {
    ""
  };
  coded(
    StatusCode::BAD_REQUEST,
    "FIELD_NOT_SUPPORTED",
    format!(
      "nothing was done, because these fields have no effect here: {}. Leave them out.{device}",
      names.join(", ")
    ),
  )
}

impl Fields {
  pub fn new(prefix: &'static str, value: Value) -> Result<Self, ApiError> {
    match value {
      Value::Object(map) => Ok(Self {
        prefix,
        map,
        refused: Vec::new(),
        ignored: Vec::new(),
      }),
      _ => {
        let name = prefix.trim_end_matches('.');
        let name = if name.is_empty() { "body" } else { name };
        Err(invalid(name, "an object is expected"))
      }
    }
  }

  fn full_name(&self, name: &str) -> String {
    format!("{}{name}", self.prefix)
  }

  /// A field in the given form; `None` when it is left out or null.
  pub fn take<T: DeserializeOwned>(&mut self, name: &str) -> Result<Option<T>, ApiError> {
    match self.map.remove(name) {
      None | Some(Value::Null) => Ok(None),
      Some(value) => serde_json::from_value(value)
        .map(Some)
        .map_err(|e| invalid(&self.full_name(name), e)),
    }
  }

  fn refuse(&mut self, name: &str) {
    let name = self.full_name(name);
    self.refused.push(name);
  }

  pub fn ignore(&mut self, names: &[&str]) {
    for name in names {
      if self.map.remove(*name).is_some_and(|v| !is_nothing(&v)) {
        let name = self.full_name(name);
        self.ignored.push(name);
      }
    }
  }

  /// Take over what a nested object refused and ignored.
  fn absorb(&mut self, nested: Fields) {
    let (refused, ignored) = nested.leftovers();
    self.refused.extend(refused);
    self.ignored.extend(ignored);
  }

  fn leftovers(mut self) -> (Vec<String>, Vec<String>) {
    for (name, value) in std::mem::take(&mut self.map) {
      if !is_nothing(&value) {
        self.refuse(&name);
      }
    }
    (self.refused, self.ignored)
  }

  /// What is left here with the fields of `other` on top, for a body that may
  /// carry the same fields in two places, and what was ignored so far.
  pub fn merged(mut self, other: Map<String, Value>) -> (Value, Vec<String>) {
    self.map.extend(other);
    (Value::Object(self.map), self.ignored)
  }

  /// The ignored fields, or an error that names every field without effect.
  pub fn finish(self) -> Result<Vec<String>, ApiError> {
    let (refused, ignored) = self.leftovers();
    if refused.is_empty() {
      Ok(ignored)
    } else {
      Err(refusal(&refused))
    }
  }

  /// A port as Octo's clients send it: a number or its digits.
  pub fn take_port(&mut self) -> Result<Option<u16>, ApiError> {
    let name = self.full_name("port");
    let port = match self.map.remove("port") {
      None | Some(Value::Null) => return Ok(None),
      Some(Value::Number(n)) => n.as_u64().and_then(|n| u16::try_from(n).ok()),
      Some(Value::String(text)) => text.trim().parse().ok(),
      Some(_) => None,
    };
    port
      .filter(|port| *port != 0)
      .map(Some)
      .ok_or_else(|| invalid(&name, "a port from 1 to 65535 is expected"))
  }

  /// A proxy sent as its own data.
  pub fn take_new_proxy(&mut self) -> Result<NewProxy, ApiError> {
    let proxy_type: String = self
      .take("type")?
      .ok_or_else(|| invalid(&self.full_name("type"), "is required"))?;
    let proxy_type = supported_proxy_type(&proxy_type)?;
    let host: Option<String> = self.take("host")?;
    let host = host
      .map(|host| host.trim().to_string())
      .filter(|host| !host.is_empty())
      .ok_or_else(|| invalid(&self.full_name("host"), "is required"))?;
    let port = self
      .take_port()?
      .ok_or_else(|| invalid(&self.full_name("port"), "is required"))?;
    let filled = |value: Option<String>| value.filter(|v| !v.is_empty());
    Ok(NewProxy {
      settings: ProxySettings {
        proxy_type,
        host,
        port,
        username: filled(self.take("login")?),
        password: filled(self.take("password")?),
        vless_uri: None,
      },
      rotation_url: filled(self.take("change_ip_url")?),
    })
  }

  /// `{"type": "ip"}` is what a profile does here anyway; every other choice
  /// stays among the leftovers.
  fn drop_when_from_exit(&mut self, name: &str) {
    let from_exit = |value: &Value| {
      value
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind.eq_ignore_ascii_case("ip"))
    };
    if self.map.get(name).is_some_and(from_exit) {
      self.map.remove(name);
    }
  }

  /// Octo's language choice in the profile's own form: a tag, `proxy` to
  /// follow the exit, `system` for this computer's.
  fn take_language(&mut self) -> Option<String> {
    let choice = self.map.remove("languages").filter(|v| !is_nothing(v))?;
    let kind = choice.get("type").and_then(Value::as_str).unwrap_or("");
    let language = match kind.to_ascii_lowercase().as_str() {
      "ip" => Some(crate::interface_language::PROXY_LANGUAGE.to_string()),
      "real" => Some(crate::interface_language::SYSTEM_LANGUAGE.to_string()),
      "manual" => single_language(choice.get("data")),
      _ => None,
    };
    if language.is_none() {
      self.refuse("languages");
    }
    language
  }
}

/// The one language a list names, as in `[en-US] English (United States)`. A
/// profile speaks one, so a list of different ones has no single answer.
fn single_language(data: Option<&Value>) -> Option<String> {
  let entries: Vec<&str> = match data? {
    Value::String(one) => vec![one.as_str()],
    Value::Array(list) => list.iter().map(Value::as_str).collect::<Option<_>>()?,
    _ => return None,
  };
  let tags: Vec<String> = entries
    .into_iter()
    .map(|entry| {
      let entry = entry.trim();
      let tag = entry
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .map_or(entry, |(tag, _)| tag);
      crate::interface_language::clean_tag(tag)
    })
    .collect::<Option<_>>()?;
  let base = |tag: &str| tag.split('-').next().unwrap_or("").to_ascii_lowercase();
  let first = tags.first()?;
  tags
    .iter()
    .all(|tag| base(tag) == base(first))
    .then(|| first.clone())
}

/// Octo's `win`, `mac` and `lin`, or this app's own names.
pub(super) fn fingerprint_os(os: &str) -> Result<String, ApiError> {
  match os.trim().to_ascii_lowercase().as_str() {
    "win" | "windows" => Ok("windows".to_string()),
    "mac" | "macos" => Ok("macos".to_string()),
    "lin" | "linux" => Ok("linux".to_string()),
    other => Err(invalid(
      "fingerprint.os",
      format!("{other} is not supported"),
    )),
  }
}

/// Octo's proxy types in this app's names; its `socks` is SOCKS5.
pub(super) fn supported_proxy_type(proxy_type: &str) -> Result<String, ApiError> {
  let proxy_type = proxy_type.trim().to_ascii_lowercase();
  match proxy_type.as_str() {
    "socks" => Ok("socks5".to_string()),
    "http" | "https" | "socks4" | "socks5" | "ssh" => Ok(proxy_type),
    _ => Err(coded(
      StatusCode::BAD_REQUEST,
      "PROXY_TYPE_UNSUPPORTED",
      format!("unsupported proxy type: {proxy_type}"),
    )),
  }
}

/// Split launch flags: an error for those that decide the route or the
/// identity, otherwise whether any was left out.
pub(super) fn check_flags(field: &str, flags: &[String]) -> Result<bool, ApiError> {
  let refused: Vec<String> = flags
    .iter()
    .map(|flag| flag.trim())
    .filter(|flag| {
      let flag = flag.to_ascii_lowercase();
      REFUSED_FLAGS.iter().any(|name| flag.starts_with(name))
    })
    // The value may hold credentials or an address.
    .map(|flag| format!("{field} {}", flag.split('=').next().unwrap_or(flag)))
    .collect();
  if refused.is_empty() {
    Ok(!flags.is_empty())
  } else {
    Err(refusal(&refused))
  }
}

fn proxy_choice(value: Value, body: &mut Fields) -> Result<ProxyChoice, ApiError> {
  if let Value::String(id) = value {
    return Ok(ProxyChoice::Stored(id));
  }
  let mut fields = Fields::new("proxy.", value)?;
  let id: Option<String> = fields.take("uuid")?;
  let choice = match id.filter(|id| !id.trim().is_empty()) {
    // Data beside an id would be dropped, so it stays among the leftovers.
    Some(id) => ProxyChoice::Stored(id),
    None => ProxyChoice::New(fields.take_new_proxy()?),
  };
  fields.ignore(&IGNORED_PROXY_FIELDS);
  fields.ignore(&["title"]);
  body.absorb(fields);
  Ok(choice)
}

/// Octo's bookmarks: `[{"name", "url"}]`.
#[derive(serde::Deserialize)]
struct OctoBookmark {
  #[serde(alias = "title")]
  name: String,
  url: String,
}

impl ProfileRequest {
  pub fn parse(body: Value, call: Call) -> Result<Self, ApiError> {
    let mut fields = Fields::new("", body)?;
    let mut request = Self {
      title: fields.take("title")?,
      description: fields.take("description")?,
      tags: fields.take("tags")?,
      start_pages: fields.take("start_pages")?,
      bookmarks: fields.take::<Vec<OctoBookmark>>("bookmarks")?.map(|list| {
        list
          .into_iter()
          .map(|bookmark| GroupBookmark {
            title: bookmark.name,
            url: bookmark.url,
            folder: None,
          })
          .collect()
      }),
      proxy: match fields.map.remove("proxy") {
        None => None,
        Some(value) if is_nothing(&value) => Some(ProxyChoice::Detach),
        Some(value) => Some(proxy_choice(value, &mut fields)?),
      },
      ..Default::default()
    };
    if let Some(fingerprint) = fields.map.remove("fingerprint") {
      if !is_nothing(&fingerprint) {
        request.read_fingerprint(fingerprint, &mut fields)?;
      }
    }
    if call != Call::Edit {
      request.browser = fields.take("browser")?;
      request.interface_language = fields.take("interface_language")?;
    }
    // Only a new profile that stays takes these; elsewhere they are leftovers.
    if call == Call::Create {
      request.password = fields
        .take::<String>("password")?
        .filter(|password| !password.is_empty());
      request.cookies = match fields.map.remove("cookies") {
        Some(Value::String(text)) => Some(text).filter(|text| !text.trim().is_empty()),
        Some(value) if !is_nothing(&value) => Some(value.to_string()),
        _ => None,
      };
    }
    let flags: Vec<String> = fields.take("launch_args")?.unwrap_or_default();
    if check_flags("launch_args", &flags)? {
      fields.ignored.push("launch_args".to_string());
    }
    fields.ignore(&IGNORED_PROFILE_FIELDS);
    request.ignored = fields.finish()?;
    Ok(request)
  }

  fn read_fingerprint(&mut self, value: Value, body: &mut Fields) -> Result<(), ApiError> {
    let mut fields = Fields::new("fingerprint.", value)?;
    self.os = fields
      .take::<String>("os")?
      .map(|os| fingerprint_os(&os))
      .transpose()?;
    self.language = fields.take_language();
    self.dns_server = fields
      .take::<String>("dns")?
      .filter(|dns| !dns.trim().is_empty());
    for name in ["timezone", "geolocation", "webrtc"] {
      fields.drop_when_from_exit(name);
    }
    // Every profile has its own noise; only switching it off is a wish.
    if let Some(noise) = fields.map.remove("noise") {
      match noise {
        Value::Object(kinds) => {
          for (kind, on) in kinds {
            if on == Value::Bool(false) {
              fields.refuse(&format!("noise.{kind}"));
            }
          }
        }
        Value::Bool(false) => fields.refuse("noise"),
        _ => {}
      }
    }
    body.absorb(fields);
    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn message(error: ApiError) -> String {
    assert_eq!(error.0, StatusCode::BAD_REQUEST);
    let body: Value = serde_json::from_str(&error.1).unwrap();
    format!(
      "{} {}",
      body["code"].as_str().unwrap(),
      body["message"].as_str().unwrap()
    )
  }

  fn refused(body: Value, call: Call) -> String {
    message(ProfileRequest::parse(body, call).unwrap_err())
  }

  fn new_proxy(proxy_type: &str, login: Option<&str>) -> ProxyChoice {
    ProxyChoice::New(NewProxy {
      settings: ProxySettings {
        proxy_type: proxy_type.into(),
        host: "192.0.2.1".into(),
        port: 5555,
        username: login.map(str::to_string),
        password: login.map(|_| "p".to_string()),
        vless_uri: None,
      },
      rotation_url: None,
    })
  }

  #[test]
  fn a_proxy_is_an_id_or_its_own_data() {
    let proxy = |value: Value| {
      ProfileRequest::parse(json!({ "proxy": value }), Call::Create)
        .unwrap()
        .proxy
    };
    let stored = || Some(ProxyChoice::Stored("p1".to_string()));
    assert_eq!(proxy(json!({ "uuid": "p1" })), stored());
    assert_eq!(proxy(json!("p1")), stored());
    assert_eq!(proxy(Value::Null), Some(ProxyChoice::Detach));
    assert_eq!(
      proxy(
        json!({ "type": "socks", "host": " 192.0.2.1 ", "port": "5555", "login": "", "password": "" })
      ),
      Some(new_proxy("socks5", None))
    );
    assert_eq!(
      proxy(
        json!({ "type": "HTTP", "host": "192.0.2.1", "port": 5555, "login": "u", "password": "p", "external_id": "7" })
      ),
      Some(new_proxy("http", Some("u")))
    );
    assert_eq!(
      ProfileRequest::parse(json!({}), Call::Edit).unwrap().proxy,
      None
    );
    for (value, wanted) in [
      (json!({ "type": "vpn", "conf": "x" }), "vpn"),
      (json!({ "type": "http", "host": "h" }), "proxy.port"),
      (
        json!({ "type": "http", "host": "h", "port": 0 }),
        "proxy.port",
      ),
      (
        json!({ "type": "http", "host": "h", "port": 70000 }),
        "proxy.port",
      ),
      (json!({ "host": "h", "port": 1 }), "proxy.type"),
      (json!({ "uuid": "p1", "type": "http" }), "proxy.type"),
      (json!(5), "proxy"),
    ] {
      let error = refused(json!({ "proxy": value }), Call::Create);
      assert!(error.contains(wanted), "{error}");
    }
  }

  #[test]
  fn a_profile_edit_tells_a_detached_proxy_from_an_untouched_one() {
    let edit = |body: Value| ProfileRequest::parse(body, Call::Edit).unwrap();
    let untouched = edit(json!({ "title": "New" }));
    assert_eq!(untouched.proxy, None);
    assert_eq!(untouched.title.as_deref(), Some("New"));
    assert_eq!(
      edit(json!({ "proxy": null })).proxy,
      Some(ProxyChoice::Detach)
    );
    assert_eq!(
      edit(json!({ "proxy": { "uuid": "p1" } })).proxy,
      Some(ProxyChoice::Stored("p1".to_string()))
    );
  }

  #[test]
  fn octo_os_names_map_to_fingerprint_os() {
    for (sent, stored) in [("win", "windows"), ("mac", "macos"), ("lin", "linux")] {
      assert_eq!(fingerprint_os(sent).ok().as_deref(), Some(stored));
    }
    assert!(fingerprint_os("android").is_err());
    let without = ProfileRequest::parse(json!({ "fingerprint": {} }), Call::Create).unwrap();
    assert_eq!(without.os, None);
  }

  #[test]
  fn a_field_without_effect_is_named_with_all_the_others() {
    let error = refused(
      json!({
        "title": "Shop",
        "extensions": ["abc"],
        "fingerprint": {
          "os": "win",
          "cpu": 4,
          "user_agent": "UA",
          "noise": { "canvas": false, "webgl": true },
          "webrtc": { "type": "real" }
        },
        "unknown_field": 1
      }),
      Call::Create,
    );
    assert!(error.starts_with("FIELD_NOT_SUPPORTED"), "{error}");
    for field in [
      "extensions",
      "fingerprint.cpu",
      "fingerprint.user_agent",
      "fingerprint.noise.canvas",
      "fingerprint.webrtc",
      "unknown_field",
    ] {
      assert!(error.contains(field), "{field}: {error}");
    }
    assert!(!error.contains("webgl"), "{error}");
  }

  #[test]
  fn what_a_profile_does_anyway_and_what_asks_for_nothing_is_accepted() {
    let request = ProfileRequest::parse(
      json!({
        "title": "Shop",
        "description": "d",
        "start_pages": ["https://example.com"],
        "bookmarks": [{ "name": "Mail", "url": "https://mail.example" }],
        "extensions": [],
        "launch_args": ["--start-maximized"],
        "storage_options": { "cookies": true },
        "folder": "test",
        "image": null,
        "fingerprint": {
          "os": "mac",
          "languages": { "type": "ip" },
          "timezone": { "type": "ip" },
          "geolocation": { "type": "IP" },
          "webrtc": { "type": "ip" },
          "noise": { "webgl": true },
          "dns": "1.1.1.1",
          "screen": null
        }
      }),
      Call::Create,
    )
    .unwrap();
    assert_eq!(request.os.as_deref(), Some("macos"));
    assert_eq!(request.language.as_deref(), Some("proxy"));
    assert_eq!(request.dns_server.as_deref(), Some("1.1.1.1"));
    assert_eq!(request.bookmarks.unwrap()[0].title, "Mail");
    let mut ignored = request.ignored;
    ignored.sort();
    assert_eq!(ignored, ["folder", "launch_args", "storage_options"]);
  }

  #[test]
  fn a_profile_speaks_the_one_language_a_list_names() {
    let language = |data: Value| {
      ProfileRequest::parse(
        json!({ "fingerprint": { "languages": { "type": "manual", "data": data } } }),
        Call::Edit,
      )
      .map(|request| request.language)
      .map_err(message)
    };
    let us = Ok(Some("en-US".to_string()));
    assert_eq!(language(json!(["[en-US] English (United States)"])), us);
    assert_eq!(language(json!(["en-US", "en"])), us);
    assert_eq!(language(json!("en-US")), us);
    for wrong in [json!(["en-US", "de-DE"]), json!([]), json!(["(ru)"])] {
      assert!(language(wrong)
        .unwrap_err()
        .contains("fingerprint.languages"));
    }
  }

  #[test]
  fn passwords_and_cookies_are_taken_only_where_they_can_be_kept() {
    let body = json!({ "password": "secret-1", "cookies": [{ "name": "a" }] });
    let created = ProfileRequest::parse(body.clone(), Call::Create).unwrap();
    assert_eq!(created.password.as_deref(), Some("secret-1"));
    assert_eq!(created.cookies.as_deref(), Some(r#"[{"name":"a"}]"#));
    for call in [Call::Edit, Call::OneTime] {
      let error = refused(body.clone(), call);
      assert!(error.contains("password"), "{error}");
      assert!(error.contains("import_cookies"), "{error}");
      assert!(!error.contains("secret-1"), "{error}");
    }
    let empty = json!({ "password": "", "cookies": [] });
    assert!(ProfileRequest::parse(empty, Call::Edit).is_ok());
  }

  #[test]
  fn a_flag_that_decides_the_route_or_the_identity_is_refused_without_its_value() {
    let flags = |list: &[&str]| {
      let list: Vec<String> = list.iter().map(|flag| flag.to_string()).collect();
      check_flags("flags", &list).map_err(message)
    };
    assert_eq!(flags(&[]), Ok(false));
    assert_eq!(
      flags(&["--no-sandbox", "--disable-dev-shm-usage"]),
      Ok(true)
    );
    let error = flags(&["--Proxy-Server=http://user:secret@host:1", "--lang=ru"]).unwrap_err();
    assert!(error.contains("--Proxy-Server"), "{error}");
    assert!(error.contains("--lang"), "{error}");
    assert!(!error.contains("secret"), "{error}");
  }

  #[test]
  fn a_wrong_type_names_its_field() {
    assert!(refused(json!({ "tags": "one" }), Call::Create).contains("tags"));
    assert!(refused(json!([1]), Call::Create).contains("body"));
    assert!(
      refused(json!({ "fingerprint": { "os": "android" } }), Call::Create)
        .contains("fingerprint.os")
    );
  }
}
