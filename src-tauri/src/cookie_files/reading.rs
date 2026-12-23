//! What is inside a cookie file: whose cookies they are, of which sites, and
//! what is wrong with them.

use super::CookieFile;
use crate::cookie_manager::UnifiedCookie;
use crate::cookie_paste::{is_cookie_object, json_cookie_array, parse_paste, CookieIssue};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;

/// An issue of a file, once per kind, with how many cookies had it.
#[derive(Debug, Clone, Serialize)]
pub struct FileIssue {
  #[serde(flatten)]
  pub(super) issue: CookieIssue,
  pub(super) count: usize,
}

/// A file, or one profile's share of it.
pub(super) struct Source {
  pub(super) file: usize,
  pub(super) name: String,
  /// What the profile is looked up by.
  pub(super) label: String,
  /// The label is a name found inside the file, not the file's own.
  pub(super) is_part: bool,
  /// What to import when that is not the file as it is.
  pub(super) content: Option<String>,
  pub(super) cookies: usize,
  pub(super) expired: usize,
  pub(super) sites: Vec<String>,
  /// Those of `sites` where every cookie has expired.
  pub(super) expired_sites: Vec<String>,
  pub(super) issues: Vec<FileIssue>,
}

impl Source {
  fn whole(file: usize, name: String, content: &str) -> Self {
    let parsed = parse_paste(content, None);
    let sites = sites_of(parsed.cookies.iter().map(|cookie| cookie.domain.as_str()));
    Self {
      file,
      label: name.clone(),
      name,
      is_part: false,
      content: None,
      cookies: parsed.cookies.len(),
      expired: parsed.expired_count,
      expired_sites: expired_sites(&sites, &parsed.cookies),
      sites,
      issues: one_of_each(parsed.issues),
    }
  }
}

/// A file as one source, or as one per profile when it holds several.
/// `is_profile` says whether a name is that of a profile here.
pub(super) fn read_file(
  index: usize,
  file: CookieFile,
  is_profile: impl Fn(&str) -> bool,
) -> Vec<Source> {
  let lists = keyed_lists(&file.content);
  if lists.is_empty() {
    return vec![Source::whole(index, file.name, &file.content)];
  }
  if !are_profiles(&lists, is_profile) {
    let all = lists.into_iter().flat_map(|(_, list)| list).collect();
    let content = Value::Array(all).to_string();
    let source = Source::whole(index, file.name, &content);
    return vec![Source {
      content: Some(content),
      ..source
    }];
  }
  lists
    .into_iter()
    .map(|(profile, list)| {
      let content = Value::Array(list).to_string();
      let source = Source::whole(index, format!("{} › {profile}", file.name), &content);
      Source {
        label: profile,
        is_part: true,
        content: Some(content),
        ..source
      }
    })
    .filter(|source| !file.imported.contains(&source.name))
    .collect()
}

/// The lists of a file written as `{"<key>": <cookies>, ...}`. Empty for every
/// other shape: all of the file has to read that way.
fn keyed_lists(content: &str) -> Vec<(String, Vec<Value>)> {
  let content = content.trim_start_matches('\u{feff}').trim();
  if !content.starts_with('{') {
    return Vec::new();
  }
  let Ok(value) = serde_json::from_str::<Value>(content) else {
    return Vec::new();
  };
  if json_cookie_array(&value).is_some() {
    return Vec::new();
  }
  let Value::Object(entries) = value else {
    return Vec::new();
  };
  let lists: Option<Vec<(String, Vec<Value>)>> = entries
    .into_iter()
    .map(|(key, cookies)| {
      json_cookie_array(&cookies)
        .filter(|list| list.iter().all(is_cookie_object))
        .map(|list| (key, list))
    })
    .collect();
  lists
    .filter(|lists| lists.iter().any(|(_, list)| !list.is_empty()))
    .unwrap_or_default()
}

/// Whether the keys are profiles. They may also be the sites of one profile's
/// cookies, and a single key is as likely a word such as `data`; the file is
/// one then and goes by its own name.
fn are_profiles(lists: &[(String, Vec<Value>)], is_profile: impl Fn(&str) -> bool) -> bool {
  lists.iter().any(|(key, _)| is_profile(key))
    || (lists.len() > 1 && !lists.iter().any(|(key, _)| looks_like_host(key)))
}

/// `shop.com`, `.shop.com`, `https://shop.com/` or an address in numbers.
fn looks_like_host(key: &str) -> bool {
  let key = key.trim();
  let address = key.split_once("://").map_or(key, |(_scheme, rest)| rest);
  let host = address.split(['/', ':']).next().unwrap_or_default();
  let host = host.trim_start_matches('.');
  if host.parse::<Ipv4Addr>().is_ok() || host.eq_ignore_ascii_case("localhost") {
    return true;
  }
  let Some((name, zone)) = host.rsplit_once('.') else {
    return false;
  };
  let is_zone =
    zone.starts_with("xn--") || (zone.chars().count() > 1 && zone.chars().all(char::is_alphabetic));
  let is_label = |label: &str| {
    !label.is_empty()
      && label
        .chars()
        .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
  };
  is_zone && name.split('.').all(is_label)
}

fn site_of(domain: &str) -> &str {
  let host = domain.trim_start_matches('.');
  host.strip_prefix("www.").unwrap_or(host)
}

/// The sites cookies belong to, the ones with the most cookies first.
fn sites_of<'a>(domains: impl Iterator<Item = &'a str>) -> Vec<String> {
  let mut counts: HashMap<&str, usize> = HashMap::new();
  for domain in domains {
    *counts.entry(site_of(domain)).or_default() += 1;
  }
  let mut sites: Vec<(&str, usize)> = counts.into_iter().collect();
  sites.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
  sites
    .into_iter()
    .map(|(site, _)| site.to_string())
    .collect()
}

fn expired_sites(sites: &[String], cookies: &[UnifiedCookie]) -> Vec<String> {
  let now = crate::proxy_manager::now_secs() as i64;
  let live: HashSet<&str> = cookies
    .iter()
    .filter(|cookie| cookie.expires == 0 || cookie.expires > now)
    .map(|cookie| site_of(&cookie.domain))
    .collect();
  sites
    .iter()
    .filter(|site| !live.contains(site.as_str()))
    .cloned()
    .collect()
}

/// The first issue of every kind, in the order they came up. A file can raise
/// the same one for each of thousands of cookies.
pub(super) fn one_of_each(issues: Vec<CookieIssue>) -> Vec<FileIssue> {
  let mut counts: HashMap<String, usize> = HashMap::new();
  for issue in &issues {
    *counts.entry(issue.code.clone()).or_default() += 1;
  }
  issues
    .into_iter()
    .filter_map(|issue| {
      let count = counts.remove(&issue.code)?;
      Some(FileIssue { issue, count })
    })
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  const SHOP: &str = r#"[{"name":"sid","value":"a","domain":".shop.com","path":"/"}]"#;
  const BANK: &str = r#"[{"name":"sid","value":"b","domain":".bank.com","path":"/"}]"#;

  fn file(name: &str, content: &str) -> CookieFile {
    CookieFile {
      name: name.to_string(),
      content: content.to_string(),
      imported: Vec::new(),
    }
  }

  fn read(name: &str, content: &str, profiles: &[&str]) -> Vec<Source> {
    read_file(4, file(name, content), |key| profiles.contains(&key))
  }

  fn labels(sources: &[Source]) -> Vec<&str> {
    sources.iter().map(|source| source.label.as_str()).collect()
  }

  #[test]
  fn a_file_is_read_whole_under_its_own_name() {
    for content in [
      SHOP,
      r#"{"cookies":[{"name":"sid","value":"a","domain":"shop.com"}],"origins":[]}"#,
      r#"{"code":0,"data":{"cookies":"[{\"name\":\"sid\",\"value\":\"a\",\"domain\":\".shop.com\"}]"},"msg":"success"}"#,
      // Octo's documented "Mozilla" cookies.
      r#"[{"Host raw":"https://.shop.com/","Name raw":"sid","Content raw":"a","Expires raw":"0"}]"#,
      ".shop.com\tTRUE\t/\tFALSE\t0\tsid\ta",
    ] {
      let sources = read("Shop.txt", content, &[]);
      assert_eq!(labels(&sources), ["Shop.txt"], "{content}");
      assert_eq!(sources[0].cookies, 1, "{content}");
      assert_eq!(sources[0].sites, ["shop.com"]);
      assert!(sources[0].content.is_none() && !sources[0].is_part);
    }
  }

  #[test]
  fn a_file_of_several_profiles_is_split_by_profile() {
    let encoded = serde_json::to_string(BANK).unwrap();
    let content = format!(r#"{{"Shop 1":{SHOP},"Bank":{encoded},"Empty":[]}}"#);
    let sources = read("all.json", &content, &[]);

    let shop = sources.iter().find(|s| s.label == "Shop 1").unwrap();
    assert_eq!(shop.name, "all.json › Shop 1");
    assert_eq!(shop.sites, ["shop.com"]);
    let bank = sources.iter().find(|s| s.label == "Bank").unwrap();
    assert_eq!(bank.sites, ["bank.com"]);
    let part = parse_paste(bank.content.as_deref().unwrap(), None);
    assert_eq!(part.cookies[0].value, "b");
    let empty = sources.iter().find(|s| s.label == "Empty").unwrap();
    assert_eq!(empty.cookies, 0);
    assert_eq!(sources.len(), 3);
    assert!(sources.iter().all(|source| source.file == 4));
    assert!(sources.iter().all(|source| source.is_part));
  }

  #[test]
  fn a_split_reads_every_shape_a_whole_file_may_have() {
    let raw = r#"[{"Host raw":"https://.shop.com/","Name raw":"sid","Content raw":"a"}]"#;
    let content = format!(r#"{{"Shop":{raw},"Bank":{{"cookies":{BANK}}}}}"#);
    let sources = read("all.json", &content, &[]);
    assert_eq!(sources.len(), 2);
    assert!(sources.iter().all(|source| source.cookies == 1));
  }

  #[test]
  fn a_file_keyed_by_site_stays_one_and_keeps_its_name() {
    let content = format!(r#"{{"shop.com":{SHOP},".bank.com":{BANK}}}"#);
    let sources = read("Acc 5.json", &content, &["Acc 5"]);
    assert_eq!(labels(&sources), ["Acc 5.json"]);
    assert_eq!(sources[0].name, "Acc 5.json");
    assert!(!sources[0].is_part);
    let whole = parse_paste(sources[0].content.as_deref().unwrap(), None);
    assert_eq!(whole.cookies.len(), 2);
    assert_eq!(sources[0].cookies, 2);
  }

  #[test]
  fn a_wrapper_word_does_not_hide_the_name_of_the_file() {
    for key in ["data", "cookie", "Shop 1"] {
      let content = format!(r#"{{"{key}":{SHOP}}}"#);
      let sources = read("Acc 5.json", &content, &["Acc 5"]);
      assert_eq!(labels(&sources), ["Acc 5.json"], "{key}");
      assert_eq!(sources[0].cookies, 1, "{key}");
    }
  }

  #[test]
  fn a_key_that_is_a_profile_here_splits_the_file() {
    let single = format!(r#"{{"Shop 1":{SHOP}}}"#);
    assert_eq!(labels(&read("a.json", &single, &["Shop 1"])), ["Shop 1"]);
    let sites = format!(r#"{{"shop.com":{SHOP},"bank.com":{BANK}}}"#);
    assert_eq!(read("a.json", &sites, &["shop.com"]).len(), 2);
  }

  #[test]
  fn a_part_already_imported_is_left_out() {
    let content = format!(r#"{{"Shop":{SHOP},"Bank":{BANK}}}"#);
    let file = CookieFile {
      imported: vec!["all.json › Shop".to_string()],
      ..file("all.json", &content)
    };
    assert_eq!(labels(&read_file(0, file, |_| false)), ["Bank"]);
  }

  #[test]
  fn an_object_that_is_not_all_cookie_lists_is_left_alone() {
    for content in [
      r#"{"Shop":[{"name":"sid","value":"a","domain":"shop.com"}],"version":2}"#,
      r#"{"Shop":[{"value":"no name"}]}"#,
      r#"{"Shop":[],"Bank":[]}"#,
      r#"{"code":-1,"data":{},"msg":"failed"}"#,
      "{}",
      "{broken",
    ] {
      assert!(keyed_lists(content).is_empty(), "{content}");
    }
  }

  #[test]
  fn a_host_is_told_from_a_profile_name() {
    for host in [
      "shop.com",
      ".shop.com",
      "https://www.shop.co.uk/",
      "shop.com:8080",
      "магазин.рф",
      "xn--80aaxitdbjk.xn--p1ai",
      "127.0.0.1",
      "localhost",
    ] {
      assert!(looks_like_host(host), "{host}");
    }
    for name in [
      "Shop",
      "Shop 1",
      "v1.2",
      "Acc 5.main",
      "Shop.",
      ".",
      "",
      "a.b",
    ] {
      assert!(!looks_like_host(name), "{name:?}");
    }
  }

  #[test]
  fn sites_are_counted_once_and_the_busiest_comes_first() {
    let domains = [".b.com", "a.com", "www.b.com", ".c.com", "b.com"];
    assert_eq!(sites_of(domains.into_iter()), ["b.com", "a.com", "c.com"]);
  }

  #[test]
  fn a_site_with_a_live_cookie_has_not_expired() {
    let content = r#"[
      {"name":"a","value":"1","domain":".old.com","expirationDate":1500000000},
      {"name":"a","value":"1","domain":".shop.com","expirationDate":1500000000},
      {"name":"b","value":"1","domain":"www.shop.com"}
    ]"#;
    let sources = read("Shop.json", content, &[]);
    assert_eq!(sources[0].sites, ["shop.com", "old.com"]);
    assert_eq!(sources[0].expired, 2);
    assert_eq!(sources[0].expired_sites, ["old.com"]);
  }

  #[test]
  fn an_issue_is_listed_once_with_its_count() {
    let content = r#"[
      {"name":"a","value":"1"},
      {"name":"b","value":"1"},
      {"name":"sid","value":"a","domain":"shop.com"}
    ]"#;
    let sources = read("Shop.json", content, &[]);
    let codes: Vec<&str> = sources[0]
      .issues
      .iter()
      .map(|found| found.issue.code.as_str())
      .collect();
    let distinct: HashSet<&str> = codes.iter().copied().collect();
    assert_eq!(codes.len(), distinct.len(), "{codes:?}");
    assert!(
      sources[0].issues.iter().any(|found| found.count == 2),
      "{:?}",
      sources[0].issues
    );
  }

  #[test]
  fn an_issue_keeps_its_shape_on_the_wire() {
    let sources = read("Shop.txt", "not cookies at all", &[]);
    let wire = serde_json::to_value(&sources[0].issues[0]).unwrap();
    assert_eq!(wire["code"], "UNRECOGNIZED_FORMAT");
    assert_eq!(wire["count"], 1);
    assert!(wire["params"].is_object());
  }
}
