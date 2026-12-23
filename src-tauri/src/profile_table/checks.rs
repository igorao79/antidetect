//! One row of a table with every value checked and in its stored form. The
//! checks are the ones the rest of the app applies to the same values.

use super::plan::KnownProxy;
use crate::browser::ProxySettings;
use crate::cookie_paste::IssueSeverity;
use crate::profile::edit;
use crate::proxy_manager::{ProxyManager, ProxyParseResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What programs write for an account without cookies.
const NO_COOKIES: [&str; 3] = ["[]", "{}", "null"];

/// A row as the dialog sends it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TableRow {
  /// The line it has in the source, counted from 1.
  pub row: u32,
  pub name: Option<String>,
  pub proxy: Option<String>,
  pub proxy_name: Option<String>,
  pub rotation_url: Option<String>,
  pub cookies: Option<String>,
  pub note: Option<String>,
  pub tags: Option<Vec<String>>,
  pub group: Option<String>,
  pub status: Option<String>,
  pub start_urls: Option<Vec<String>>,
  pub totp: Option<String>,
  pub language: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
  /// The row is not created.
  Error,
  Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Issue {
  pub severity: Severity,
  /// The `TableRow` field, as the dialog names it.
  pub field: &'static str,
  pub code: String,
  #[serde(skip_serializing_if = "BTreeMap::is_empty")]
  pub params: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Refusal {
  code: String,
  #[serde(default)]
  params: BTreeMap<String, String>,
}

impl Issue {
  fn new(severity: Severity, field: &'static str, code: &str) -> Self {
    Self {
      severity,
      field,
      code: code.to_string(),
      params: BTreeMap::new(),
    }
  }

  pub fn error(field: &'static str, code: &str) -> Self {
    Self::new(Severity::Error, field, code)
  }

  pub fn warning(field: &'static str, code: &str) -> Self {
    Self::new(Severity::Warning, field, code)
  }

  fn with(mut self, param: &str, value: impl ToString) -> Self {
    self.params.insert(param.to_string(), value.to_string());
    self
  }

  /// What a check of the app refused, under the code it gave.
  fn refused(field: &'static str, error: &str) -> Self {
    match serde_json::from_str::<Refusal>(error) {
      Ok(Refusal { code, params }) => Self {
        params,
        ..Self::error(field, &code)
      },
      Err(_) => Self::error(field, "INTERNAL_ERROR"),
    }
  }

  pub fn as_backend_error(&self) -> String {
    serde_json::json!({ "code": self.code, "params": self.params }).to_string()
  }
}

/// A status or a group, which rows name in words.
#[derive(Debug, Clone, Default)]
pub struct Named {
  pub id: String,
  pub name: String,
}

/// What every row is checked against.
pub struct Rules<'a> {
  pub engine: &'a str,
  /// The tags every profile gets besides its own.
  pub tags: &'a [String],
  pub statuses: &'a [Named],
  pub proxies: &'a [KnownProxy],
  /// The warning for cookies the profiles will not keep.
  pub cookies_lost: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookies {
  pub text: String,
  pub count: usize,
  pub expired: usize,
}

/// The proxy a row asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowProxy {
  /// Named as a stored one, which has this id.
  Stored(String),
  Written(ProxySettings),
}

#[derive(Debug, Default)]
pub struct CheckedRow {
  pub row: u32,
  pub name: Option<String>,
  pub proxy: Option<RowProxy>,
  pub proxy_name: Option<String>,
  pub rotation_url: Option<String>,
  pub cookies: Option<Cookies>,
  pub note: Option<String>,
  pub tags: Vec<String>,
  pub group: Option<String>,
  /// `None` leaves the settings' status, `Some(None)` gives the profile none.
  pub status: Option<Option<String>>,
  pub start_urls: Vec<String>,
  pub totp: Option<String>,
  pub language: Option<String>,
  pub issues: Vec<Issue>,
}

impl CheckedRow {
  pub fn error(&self) -> Option<&Issue> {
    self
      .issues
      .iter()
      .find(|issue| issue.severity == Severity::Error)
  }

  pub fn is_creatable(&self) -> bool {
    self.error().is_none()
  }

  pub fn has_error_in(&self, field: &str) -> bool {
    self
      .issues
      .iter()
      .any(|issue| issue.severity == Severity::Error && issue.field == field)
  }
}

pub fn check_row(source: TableRow, rules: &Rules) -> CheckedRow {
  let mut issues = Vec::new();
  let name = checked_name(source.name, &mut issues);
  let proxy = kept(checked_proxy(source.proxy, rules.proxies), &mut issues);
  let rotation_url = kept(checked_rotation_url(source.rotation_url), &mut issues);
  let cookies = checked_cookies(source.cookies, rules.cookies_lost, &mut issues);
  let note = kept(checked_note(source.note), &mut issues);
  let tags = kept(checked_tags(source.tags, rules.tags), &mut issues);
  let group = kept(checked_group(source.group), &mut issues);
  let status = checked_status(source.status, rules.statuses, &mut issues);
  let start_urls = kept(checked_start_urls(source.start_urls), &mut issues);
  let totp = kept(checked_totp(source.totp), &mut issues);
  let language = kept(checked_language(source.language, rules.engine), &mut issues);
  CheckedRow {
    row: source.row,
    name,
    proxy,
    proxy_name: given(source.proxy_name).and_then(|name| edit::checked_name(&clipped(&name)).ok()),
    rotation_url,
    cookies,
    note,
    tags,
    group,
    status,
    start_urls,
    totp,
    language,
    issues,
  }
}

/// The value, or its default with the problem noted.
fn kept<T: Default>(checked: Result<T, Issue>, issues: &mut Vec<Issue>) -> T {
  checked.unwrap_or_else(|issue| {
    issues.push(issue);
    T::default()
  })
}

fn given(value: Option<String>) -> Option<String> {
  value
    .map(|text| text.trim().to_string())
    .filter(|text| !text.is_empty())
}

fn clipped(name: &str) -> String {
  name.chars().take(edit::MAX_NAME_CHARS).collect()
}

/// A name nobody can see counts as none, and one that is too long is clipped
/// so the row can still be told apart in the list.
fn checked_name(name: Option<String>, issues: &mut Vec<Issue>) -> Option<String> {
  let name = given(name)?;
  let shown = edit::checked_name(&clipped(&name)).ok()?;
  if name.chars().count() > edit::MAX_NAME_CHARS {
    issues.push(Issue::error("name", "NAME_TOO_LONG").with("max", edit::MAX_NAME_CHARS));
  }
  Some(shown)
}

/// A proxy written out, or the name of a stored one, as Owl's own CSV has it. A
/// name may read as an address as well: `Profile 1`, which Owl calls proxies
/// itself, is a host and a port. It is the name unless it is plainly the
/// address of something else.
fn checked_proxy(proxy: Option<String>, stored: &[KnownProxy]) -> Result<Option<RowProxy>, Issue> {
  let Some(text) = given(proxy) else {
    return Ok(None);
  };
  let named: Vec<&KnownProxy> = stored
    .iter()
    .filter(|proxy| proxy.name.trim() == text)
    .collect();
  let read = written_proxy(&text);
  let is_elsewhere = read.as_ref().is_ok_and(|read| {
    is_written_out(&text, read)
      && !named
        .iter()
        .any(|proxy| (&proxy.settings.host, proxy.settings.port) == (&read.host, read.port))
  });
  match named.as_slice() {
    [only] if !is_elsewhere => Ok(Some(RowProxy::Stored(only.id.clone()))),
    [_, _, ..] if !is_elsewhere => Err(Issue::error("proxy", "PROXY_NAME_NOT_UNIQUE")),
    _ => match read {
      // The name of a proxy that is not here, as in another Owl's CSV.
      Ok(_) if !is_elsewhere && text.contains(char::is_whitespace) => {
        Err(Issue::error("proxy", "PROXY_UNREADABLE"))
      }
      read => read.map(|read| Some(RowProxy::Written(read))),
    },
  }
}

fn written_proxy(text: &str) -> Result<ProxySettings, Issue> {
  let unreadable = || Issue::error("proxy", "PROXY_UNREADABLE");
  let mut results = ProxyManager::parse_txt_proxies(text);
  let result = results.pop().ok_or_else(unreadable)?;
  if !results.is_empty() {
    return Err(unreadable());
  }
  match result {
    ProxyParseResult::Parsed(parsed) => ProxyManager::normalize_proxy_settings(ProxySettings {
      proxy_type: parsed.proxy_type,
      host: parsed.host,
      port: parsed.port,
      username: parsed.username,
      password: parsed.password,
      vless_uri: parsed.vless_uri,
    })
    .map_err(|_| unreadable()),
    ProxyParseResult::Ambiguous { .. } => Err(Issue::error("proxy", "PROXY_AMBIGUOUS")),
    ProxyParseResult::Invalid { .. } => Err(unreadable()),
  }
}

/// Whether it can only be a proxy, and not a few words and a number: `My DE
/// proxy 1` reads as a login, a password, a host and a port, and `mail.ru 1`
/// as a host and a port.
fn is_written_out(text: &str, proxy: &ProxySettings) -> bool {
  if proxy.vless_uri.is_some() || crate::proxy_text::is_ip(&proxy.host) {
    return true;
  }
  !text.contains(char::is_whitespace)
    && (proxy.username.is_some() || crate::proxy_text::is_plain_address(&proxy.host))
}

fn checked_rotation_url(url: Option<String>) -> Result<Option<String>, Issue> {
  crate::proxy_rotation::checked_rotation_url(url)
    .map_err(|_| Issue::error("rotationUrl", "ROTATION_URL_INVALID"))
}

/// The text stays as it came: a cookie line may end in an empty value.
fn checked_cookies(
  text: Option<String>,
  lost: Option<&'static str>,
  issues: &mut Vec<Issue>,
) -> Option<Cookies> {
  let text = text.filter(|text| !text.trim().is_empty() && !NO_COOKIES.contains(&text.trim()))?;
  let parsed = crate::cookie_paste::parse_paste(&text, None);
  let count = parsed.cookies.len();
  if count == 0 {
    issues.push(Issue::error("cookies", "COOKIES_UNREADABLE"));
    return None;
  }
  let skipped = parsed
    .issues
    .iter()
    .filter(|issue| matches!(issue.severity, IssueSeverity::Error))
    .count();
  if skipped > 0 {
    issues.push(Issue::warning("cookies", "COOKIES_PARTLY_READ").with("skipped", skipped));
  }
  if parsed.expired_count == count {
    issues.push(Issue::warning("cookies", "COOKIES_ALL_EXPIRED"));
  } else if let Some(code) = lost {
    issues.push(Issue::warning("cookies", code));
  }
  Some(Cookies {
    text,
    count,
    expired: parsed.expired_count,
  })
}

fn checked_note(note: Option<String>) -> Result<Option<String>, Issue> {
  given(note)
    .map(edit::checked_note)
    .transpose()
    .map_err(|error| Issue::refused("note", &error))
}

fn checked_tags(own: Option<Vec<String>>, common: &[String]) -> Result<Vec<String>, Issue> {
  let all = own.unwrap_or_default().into_iter();
  edit::checked_tags(all.chain(common.iter().cloned()).collect())
    .map_err(|error| Issue::refused("tags", &error))
}

fn checked_group(name: Option<String>) -> Result<Option<String>, Issue> {
  given(name)
    .map(|name| crate::group_manager::checked_group_name(&name))
    .transpose()
    .map_err(|_| Issue::error("group", "GROUP_NAME_INVALID"))
}

fn checked_status(
  name: Option<String>,
  statuses: &[Named],
  issues: &mut Vec<Issue>,
) -> Option<Option<String>> {
  let name = given(name)?.to_lowercase();
  let known = statuses
    .iter()
    .find(|status| status.name.trim().to_lowercase() == name);
  if known.is_none() {
    issues.push(Issue::warning("status", "STATUS_UNKNOWN"));
  }
  Some(known.map(|status| status.id.clone()))
}

fn checked_start_urls(urls: Option<Vec<String>>) -> Result<Vec<String>, Issue> {
  crate::profile::manager::checked_start_urls(urls.unwrap_or_default())
    .map_err(|error| Issue::refused("startUrls", &error))
}

fn checked_totp(key: Option<String>) -> Result<Option<String>, Issue> {
  let Some(key) = given(key) else {
    return Ok(None);
  };
  crate::totp::TotpKey::parse(&key)
    .map(|_| Some(key))
    .map_err(|_| Issue::error("totp", "TOTP_INVALID"))
}

fn checked_language(language: Option<String>, engine: &str) -> Result<Option<String>, Issue> {
  let Some(language) = given(language) else {
    return Ok(None);
  };
  edit::checked_language(&language, engine)
    .map(Some)
    .map_err(|_| Issue::error("language", "LANGUAGE_INVALID").with("language", language))
}
