//! Which profile a cookie file belongs to, judged by its name alone.
//!
//! The name goes through three questions, each asked of every profile: is it
//! this profile's id, is it this profile's name once the exporter's additions
//! are off, and does exactly one profile's name start the same way. The first
//! question with an answer decides. What looks like an addition may be part of
//! a name: `Shop_cookies.json` is how Owl calls an export of `Shop`, and also
//! the name of a profile `Shop cookies`. Two answers are never settled by a
//! guess: the file comes back unresolved with the profiles that fit.

use regex_lite::Regex;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// Profiles offered for a file whose name only resembles theirs.
const MAX_SUGGESTIONS: usize = 5;

/// Characters a file system refuses in a name; exporters write `_` instead.
const REFUSED_IN_FILE_NAMES: &str = "/\\:*?\"<>|";

const DOLPHIN_PREFIX: &str = "dolphin-anty-cookies-";

const ID: &str = r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}";

static PROFILE_ID: LazyLock<Regex> = LazyLock::new(|| pattern(&format!("(?i){ID}")));

/// An id no profile here has, from another Owl or of a profile since deleted.
static ID_SUFFIX: LazyLock<Regex> =
  LazyLock::new(|| pattern(&format!(r"(?i)^(.+?)[\s_.\-(\[]+{ID}[)\]]?$")));

static ID_PREFIX: LazyLock<Regex> = LazyLock::new(|| pattern(&format!(r"(?i)^{ID}[\s_.\-]+(.+)$")));

static EXTENSION: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)^(.+)\.(?:json|txt|cookies?)$"));

/// `name (1)`, which a browser or the Finder adds to a second copy.
static COPY_COUNTER: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(.+?)\s*\(\d{1,3}\)$"));

static DOLPHIN_ID: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(.+)-\d+$"));

/// What Owl's own exports (`Name_cookies.json`, `Name_storage_state.json`) and
/// most cookie extensions put after the name.
static COOKIES_SUFFIX: LazyLock<Regex> =
  LazyLock::new(|| pattern(r"(?i)^(.+)[\s_.\-](?:cookies?|storage_state)$"));

static COOKIES_PREFIX: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)^cookies?[\s_.\-]+(.+)$"));

static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| {
  // Unix time in seconds or milliseconds, 2001 to 2033.
  let unix = r"1\d{9}(?:\d{3})?";
  // 2026-12-23 or 20261223, then 23.12.2026.
  let year_first = r"20\d\d[_.\-]?(?:0[1-9]|1[0-2])[_.\-]?(?:0[1-9]|[12]\d|3[01])";
  let day_first = r"(?:0[1-9]|[12]\d|3[01])[_.\-](?:0[1-9]|1[0-2])[_.\-]20\d\d";
  // 14:05, 14-05-59, T140559.123Z
  let time = r"[\sT_.\-]+(?:[01]\d|2[0-3])[:_.\-]?[0-5]\d(?:[:_.\-]?[0-5]\d(?:[.,]\d{1,6})?)?Z?";
  pattern(&format!(
    r"^(.+)[\s_.\-](?:{unix}|(?:{year_first}|{day_first})(?:{time})?)$"
  ))
});

fn pattern(source: &str) -> Regex {
  Regex::new(source).expect("a valid pattern")
}

pub struct ProfileName {
  pub id: String,
  pub name: String,
}

/// Why a file has no profile yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Unresolved {
  NoMatch,
  SeveralProfiles,
  SeveralFiles,
  /// The profile it names is not one of those the import is for.
  NotSelected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameMatch {
  Id(String),
  Name(String),
  /// The names only start the same way, which the person should look at.
  SimilarName(String),
  None {
    reason: Unresolved,
    candidates: Vec<String>,
  },
}

impl NameMatch {
  pub fn profile_id(&self) -> Option<&str> {
    match self {
      Self::Id(id) | Self::Name(id) | Self::SimilarName(id) => Some(id),
      Self::None { .. } => None,
    }
  }
}

/// Match every label (a file name, or a profile name found inside a file).
/// `scope` holds the profiles the import is for; all of the index is looked at
/// regardless, so a file of a profile left out of the selection is never
/// given to a selected one with a similar name.
pub fn match_labels(
  labels: &[&str],
  index: &ProfileIndex,
  scope: Option<&HashSet<String>>,
) -> Vec<NameMatch> {
  let matches = labels
    .iter()
    .map(|label| within_scope(index.find(label), scope))
    .collect();
  without_shared_profiles(matches)
}

fn within_scope(found: NameMatch, scope: Option<&HashSet<String>>) -> NameMatch {
  let Some(scope) = scope else {
    return found;
  };
  match found {
    NameMatch::None { reason, candidates } => NameMatch::None {
      reason,
      candidates: candidates
        .into_iter()
        .filter(|id| scope.contains(id))
        .collect(),
    },
    found if found.profile_id().is_some_and(|id| scope.contains(id)) => found,
    _ => NameMatch::None {
      reason: Unresolved::NotSelected,
      candidates: Vec::new(),
    },
  }
}

/// Two files for one profile: which of them is right is not ours to say.
fn without_shared_profiles(matches: Vec<NameMatch>) -> Vec<NameMatch> {
  let mut files_per_profile: HashMap<String, usize> = HashMap::new();
  for id in matches.iter().filter_map(NameMatch::profile_id) {
    *files_per_profile.entry(id.to_string()).or_default() += 1;
  }
  matches
    .into_iter()
    .map(|found| match found.profile_id() {
      Some(id) if files_per_profile[id] > 1 => NameMatch::None {
        reason: Unresolved::SeveralFiles,
        candidates: vec![id.to_string()],
      },
      _ => found,
    })
    .collect()
}

/// How exactly a name has to agree, strictest first. Every one of them counts
/// as the same name.
const NAME_KEYS: [fn(&str) -> String; 3] = [written_key, caseless_key, spaceless_key];

pub struct ProfileIndex<'a> {
  profiles: &'a [ProfileName],
  /// One map per entry of `NAME_KEYS`.
  by_key: Vec<HashMap<String, Vec<usize>>>,
  words: Vec<String>,
}

impl<'a> ProfileIndex<'a> {
  pub fn new(profiles: &'a [ProfileName]) -> Self {
    let by_key = NAME_KEYS
      .iter()
      .map(|key| {
        let mut map: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, profile) in profiles.iter().enumerate() {
          map.entry(key(&profile.name)).or_default().push(index);
        }
        map
      })
      .collect();
    let words = profiles.iter().map(|p| words_key(&p.name)).collect();
    Self {
      profiles,
      by_key,
      words,
    }
  }

  /// Whether a name is, by itself, that of a profile here.
  pub fn has(&self, label: &str) -> bool {
    self.id_in(label).is_some() || self.same_name(&possible_names(label)).is_some()
  }

  fn find(&self, label: &str) -> NameMatch {
    if let Some(id) = self.id_in(label) {
      return NameMatch::Id(id);
    }
    let names = possible_names(label);
    if let Some(found) = self.same_name(&names) {
      return found;
    }
    self.similar_name(names.last().map(String::as_str).unwrap_or_default())
  }

  fn id_in(&self, label: &str) -> Option<String> {
    PROFILE_ID.find_iter(label).find_map(|found| {
      self
        .profiles
        .iter()
        .find(|profile| profile.id.eq_ignore_ascii_case(found.as_str()))
        .map(|profile| profile.id.clone())
    })
  }

  /// `names` are the ways to read one label, from the full one to the
  /// shortest. All of them are looked up: when they lead to different profiles
  /// the person decides, with the profile of the full name offered first.
  fn same_name(&self, names: &[String]) -> Option<NameMatch> {
    let mut hits: Vec<usize> = Vec::new();
    for hit in names.iter().filter_map(|name| self.spelled(name)).flatten() {
      if !hits.contains(hit) {
        hits.push(*hit);
      }
    }
    match hits.as_slice() {
      [] => None,
      [only] => Some(NameMatch::Name(self.profiles[*only].id.clone())),
      several => Some(self.unresolved(Unresolved::SeveralProfiles, several)),
    }
  }

  /// The profiles of this name, in the strictest spelling that has any.
  fn spelled(&self, name: &str) -> Option<&[usize]> {
    NAME_KEYS
      .iter()
      .zip(&self.by_key)
      .find_map(|(key, profiles)| {
        let key = key(name);
        if key.is_empty() {
          return None;
        }
        profiles.get(&key).map(Vec::as_slice)
      })
  }

  fn similar_name(&self, name: &str) -> NameMatch {
    let words = words_key(name);
    if words.is_empty() || words == "cookies" || words == "cookie" {
      return self.unresolved(Unresolved::NoMatch, &[]);
    }
    let related: Vec<(usize, Relation)> = self
      .words
      .iter()
      .enumerate()
      .filter_map(|(index, other)| relation(&words, other).map(|found| (index, found)))
      .collect();
    let same_start: Vec<usize> = related
      .iter()
      .filter(|(_, found)| *found == Relation::SameStart)
      .map(|(index, _)| *index)
      .collect();
    match same_start.as_slice() {
      [only] => NameMatch::SimilarName(self.profiles[*only].id.clone()),
      [] => {
        let near: Vec<usize> = related.iter().map(|(index, _)| *index).collect();
        self.unresolved(Unresolved::NoMatch, &near)
      }
      several => self.unresolved(Unresolved::SeveralProfiles, several),
    }
  }

  fn unresolved(&self, reason: Unresolved, hits: &[usize]) -> NameMatch {
    let shown = match reason {
      Unresolved::NoMatch => MAX_SUGGESTIONS.min(hits.len()),
      _ => hits.len(),
    };
    NameMatch::None {
      reason,
      candidates: hits[..shown]
        .iter()
        .map(|index| self.profiles[*index].id.clone())
        .collect(),
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Relation {
  SameStart,
  /// `Acc` and `Acc 3`: a number tells profiles of a series apart, so the
  /// shorter name is a suggestion and never a match.
  SameSeries,
}

fn relation(one: &str, other: &str) -> Option<Relation> {
  if other.is_empty() {
    return None;
  }
  if one == other {
    return Some(Relation::SameStart);
  }
  let (short, long) = if one.len() < other.len() {
    (one, other)
  } else {
    (other, one)
  };
  let rest = long.strip_prefix(short)?.strip_prefix(' ')?;
  if rest.starts_with(|c: char| c.is_numeric()) {
    Some(Relation::SameSeries)
  } else {
    Some(Relation::SameStart)
  }
}

/// The names a label may stand for, from the label as it is to what is left
/// once everything an exporter adds is off.
fn possible_names(label: &str) -> Vec<String> {
  let mut names = vec![label.trim().to_string()];
  let mut current = names[0].clone();
  loop {
    if let Some(name) = dolphin_name(&current) {
      names.push(name);
      return names;
    }
    let Some(shorter) = without_one_addition(&current) else {
      return names;
    };
    // A profile name may itself end with a separator (`Shop-_cookies`).
    let trimmed = shorter.trim_end_matches(is_separator).to_string();
    if trimmed.is_empty() {
      return names;
    }
    if trimmed != shorter {
      names.push(shorter);
    }
    names.push(trimmed.clone());
    current = trimmed;
  }
}

fn is_separator(c: char) -> bool {
  c.is_whitespace() || matches!(c, '_' | '-' | '.')
}

/// `dolphin-anty-cookies-<Name>-<Id>`. Nothing more is taken off the name:
/// whatever it ends with is the person's.
fn dolphin_name(label: &str) -> Option<String> {
  let start = label.get(..DOLPHIN_PREFIX.len())?;
  if !start.eq_ignore_ascii_case(DOLPHIN_PREFIX) || EXTENSION.is_match(label) {
    return None;
  }
  let counted = COPY_COUNTER.replace(label, "$1");
  let rest = counted.get(DOLPHIN_PREFIX.len()..)?;
  let name = DOLPHIN_ID.replace(rest, "$1").trim().to_string();
  (!name.is_empty()).then_some(name)
}

fn without_one_addition(label: &str) -> Option<String> {
  [
    &*EXTENSION,
    &*ID_SUFFIX,
    &*ID_PREFIX,
    &*COPY_COUNTER,
    &*COOKIES_SUFFIX,
    &*COOKIES_PREFIX,
    &*TIMESTAMP,
  ]
  .iter()
  .find_map(|addition| addition.captures(label))
  .and_then(|found| found.get(1))
  .map(|name| name.as_str().to_string())
}

/// The name as an exporter would write it into a file name.
fn written_key(name: &str) -> String {
  let written: String = name
    .chars()
    .map(|c| {
      if c.is_control() || REFUSED_IN_FILE_NAMES.contains(c) {
        '_'
      } else {
        c
      }
    })
    .collect();
  written.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn caseless_key(name: &str) -> String {
  written_key(name).to_lowercase()
}

/// Without spaces and `_`, except between two digits: `Acc 1 1` is not
/// `Acc 11`.
fn spaceless_key(name: &str) -> String {
  let mut key = String::with_capacity(name.len());
  let mut gap = false;
  for c in caseless_key(name).chars() {
    if c == ' ' || c == '_' {
      gap = true;
      continue;
    }
    if gap && c.is_numeric() && key.ends_with(|last: char| last.is_numeric()) {
      key.push(' ');
    }
    gap = false;
    key.push(c);
  }
  key
}

/// The words of a name with one space between them.
fn words_key(name: &str) -> String {
  name
    .to_lowercase()
    .split(|c: char| !c.is_alphanumeric())
    .filter(|word| !word.is_empty())
    .collect::<Vec<_>>()
    .join(" ")
}

#[cfg(test)]
mod tests {
  use super::*;

  const UUID: &str = "3f2b8c1e-9d4a-4c55-8a77-0f6d2e1b9a10";

  fn profiles(names: &[&str]) -> Vec<ProfileName> {
    names
      .iter()
      .enumerate()
      .map(|(index, name)| ProfileName {
        id: format!("p{index}"),
        name: (*name).to_string(),
      })
      .collect()
  }

  fn find(label: &str, names: &[&str]) -> NameMatch {
    match_all(&[label], &profiles(names), None).remove(0)
  }

  fn match_all(
    labels: &[&str],
    list: &[ProfileName],
    scope: Option<&HashSet<String>>,
  ) -> Vec<NameMatch> {
    match_labels(labels, &ProfileIndex::new(list), scope)
  }

  fn name(index: usize) -> NameMatch {
    NameMatch::Name(format!("p{index}"))
  }

  fn similar(index: usize) -> NameMatch {
    NameMatch::SimilarName(format!("p{index}"))
  }

  fn unresolved(reason: Unresolved, candidates: &[usize]) -> NameMatch {
    NameMatch::None {
      reason,
      candidates: candidates.iter().map(|i| format!("p{i}")).collect(),
    }
  }

  #[test]
  fn takes_off_what_each_exporter_adds() {
    for label in [
      "Shop 7",
      "Shop 7.txt",
      "Shop 7.json",
      "Shop 7.cookies",
      "Shop 7.cookies.json",
      "Shop 7_cookies.json",
      "Shop 7_cookies.txt",
      "Shop 7_storage_state.json",
      "Shop 7 - cookies.txt",
      "Shop 7 cookie.txt",
      "cookies_Shop 7.txt",
      "Cookies - Shop 7.json",
      "dolphin-anty-cookies-Shop 7-48210377.txt",
      "Dolphin-Anty-Cookies-Shop 7-48210377 (2).txt",
      "Shop 7 (1).txt",
      "Shop 7_cookies (12).json",
      "Shop 7_cookies.json.txt",
      "  Shop 7.txt  ",
    ] {
      assert_eq!(find(label, &["Other", "Shop 7"]), name(1), "{label}");
    }
  }

  #[test]
  fn takes_off_a_trailing_timestamp() {
    for label in [
      "Shop_1767225600.json",
      "Shop-1767225600123.txt",
      "Shop_2026-12-23.txt",
      "Shop 20261223.txt",
      "Shop_23.12.2026.txt",
      "Shop_2026-12-23_14-05.txt",
      "Shop 2026-12-23 14.05.59.txt",
      "Shop_20261223T140559.123Z.json",
      "Shop_cookies_2026-12-23.json",
      "cookies_Shop_20261223_140559.json",
      "Shop - cookies - 2026-12-23 (1).txt",
    ] {
      assert_eq!(find(label, &["Shop", "Other"]), name(0), "{label}");
    }
  }

  #[test]
  fn a_number_that_is_no_timestamp_stays_part_of_the_name() {
    // A phone number, an id and a day that does not exist.
    for label in ["Shop_79991234567.txt", "Shop_4821.txt", "Shop_20261399.txt"] {
      assert_eq!(
        find(label, &["Shop"]),
        unresolved(Unresolved::NoMatch, &[0]),
        "{label}"
      );
    }
  }

  #[test]
  fn letter_case_and_spaces_do_not_matter() {
    for label in ["SHOP moscow.txt", "shop_moscow.txt", "ShopMoscow.txt"] {
      assert_eq!(find(label, &["Shop  Moscow"]), name(0), "{label}");
    }
    assert_eq!(find("магазин_7.txt", &["Магазин 7"]), name(0));
  }

  #[test]
  fn an_underscore_stands_for_a_character_file_systems_refuse() {
    assert_eq!(find("a_b_ c.txt", &["a/b: c"]), name(0));
    assert_eq!(find("who_.txt", &["who?"]), name(0));
  }

  #[test]
  fn an_owl_profile_id_decides_before_any_name() {
    let mut list = profiles(&["Shop"]);
    list.push(ProfileName {
      id: UUID.to_string(),
      name: "Renamed".to_string(),
    });
    let upper = UUID.to_uppercase();
    let labels = [format!("Shop_{UUID}.json"), format!("{upper}.txt")];
    for label in &labels {
      assert_eq!(
        match_all(&[label.as_str()], &list, None),
        [NameMatch::Id(UUID.to_string())],
        "{label}"
      );
    }
  }

  #[test]
  fn an_unknown_id_is_taken_off_whatever_it_starts_with() {
    let digits = UUID.replacen(|c: char| c.is_ascii_hexdigit(), "7", 1);
    let letters = UUID.replacen(|c: char| c.is_ascii_hexdigit(), "b", 1);
    for id in [digits, letters] {
      for label in [
        format!("{id}_Shop.txt"),
        format!("Shop_{id}.json"),
        format!("Shop ({id}).txt"),
        format!("Shop_{id}_cookies.json"),
      ] {
        assert_eq!(find(&label, &["Bank", "Shop"]), name(1), "{label}");
      }
      assert_eq!(
        find(&format!("{id}.txt"), &["Shop", "Bank"]),
        unresolved(Unresolved::NoMatch, &[])
      );
    }
  }

  /// The file, then the profile of its shortened name and that of its full one.
  const SHORTENED_AND_FULL: [(&str, [&str; 2]); 10] = [
    // Owl's own exports of `Shop`.
    ("Shop_cookies.json", ["Shop", "Shop cookies"]),
    ("Shop_storage_state.json", ["Shop", "Shop storage state"]),
    // A second download of `Shop.txt`, by a browser.
    ("Shop (2).txt", ["Shop", "Shop (2)"]),
    ("Shop cookies.txt", ["Shop", "Shop cookies"]),
    ("Shop_(2).json", ["Shop", "Shop (2)"]),
    ("Shop(2).txt", ["Shop", "Shop (2)"]),
    ("shop (2).txt", ["shop", "Shop (2)"]),
    ("FB_2026-12-20.txt", ["FB", "FB 2026-12-20"]),
    (
      "Telegram_1234567890.txt",
      ["Telegram", "Telegram 1234567890"],
    ),
    ("Cookies_Shop.json", ["Shop", "Cookies Shop"]),
  ];

  #[test]
  fn a_full_and_a_shortened_name_of_two_profiles_are_left_to_the_person() {
    let both = unresolved(Unresolved::SeveralProfiles, &[1, 0]);
    for (label, names) in SHORTENED_AND_FULL {
      assert_eq!(find(label, &names), both, "{label}");
    }
  }

  #[test]
  fn either_name_matches_when_no_profile_has_the_other() {
    for (label, [short, full]) in SHORTENED_AND_FULL {
      assert_eq!(find(label, &["Bank", short]), name(1), "{label}");
      assert_eq!(find(label, &["Bank", full]), name(1), "{label}");
    }
  }

  #[test]
  fn every_length_of_a_name_is_looked_up() {
    let names = ["Shop", "Shop cookies", "Bank", "Shop cookies (1)"];
    assert_eq!(
      find("Shop cookies (1)_cookies.json", &names),
      unresolved(Unresolved::SeveralProfiles, &[3, 1, 0])
    );
    assert_eq!(
      find("Shop-_cookies.json", &["Shop-", "Shop"]),
      unresolved(Unresolved::SeveralProfiles, &[0, 1])
    );
    assert_eq!(find("Shop-_cookies.json", &["Shop-", "Bank"]), name(0));
  }

  #[test]
  fn a_selection_does_not_settle_which_name_was_meant() {
    let list = profiles(&["Shop", "Shop cookies"]);
    let scope = HashSet::from(["p1".to_string()]);
    assert_eq!(
      match_all(&["Shop_cookies.json"], &list, Some(&scope)),
      [unresolved(Unresolved::SeveralProfiles, &[1])]
    );
  }

  #[test]
  fn a_dolphin_name_loses_only_its_own_id() {
    let names = ["Acc", "Acc-5", "cookies-x"];
    assert_eq!(
      find("dolphin-anty-cookies-Acc-5-900.txt", &names),
      name(1),
      "the profile Acc-5 with the id 900"
    );
    assert_eq!(find("dolphin-anty-cookies-Acc-900.txt", &names), name(0));
    assert_eq!(
      find("dolphin-anty-cookies-cookies-x-900.txt", &names),
      name(2)
    );
  }

  #[test]
  fn a_dot_inside_a_name_is_not_an_extension() {
    assert_eq!(find("shop.ru.txt", &["shop", "shop.ru"]), name(1));
    assert_eq!(find("v1.2", &["v1.2"]), name(0));
  }

  #[test]
  fn numbers_never_run_together() {
    let names = ["Acc 1 1", "Acc 11"];
    assert_eq!(find("acc_1_1.txt", &names), name(0));
    assert_eq!(find("acc11.txt", &names), name(1));
  }

  #[test]
  fn the_same_name_twice_is_left_to_the_person() {
    assert_eq!(
      find("Shop.txt", &["Shop", "Other", "shop"]),
      name(0),
      "the file is spelled exactly like one of them"
    );
    assert_eq!(
      find("SHOP.txt", &["Shop", "Other", "shop"]),
      unresolved(Unresolved::SeveralProfiles, &[0, 2])
    );
    assert_eq!(
      find("Shop.txt", &["Shop", "Shop"]),
      unresolved(Unresolved::SeveralProfiles, &[0, 1])
    );
  }

  #[test]
  fn a_unique_common_start_is_a_similar_name() {
    assert_eq!(
      find("Shop Moscow old.txt", &["Shop Moscow", "Bank"]),
      similar(0)
    );
    assert_eq!(find("Shop.txt", &["Shop Moscow", "Bank"]), similar(0));
    assert_eq!(find("Shop-Moscow.txt", &["Shop Moscow"]), similar(0));
  }

  #[test]
  fn a_common_start_of_several_profiles_is_left_to_the_person() {
    assert_eq!(
      find("Shop.txt", &["Shop Moscow", "Bank", "Shop Kazan"]),
      unresolved(Unresolved::SeveralProfiles, &[0, 2])
    );
  }

  #[test]
  fn a_common_start_ends_at_a_word() {
    assert_eq!(
      find("Shopping.txt", &["Shop"]),
      unresolved(Unresolved::NoMatch, &[])
    );
  }

  #[test]
  fn a_series_is_told_apart_by_its_number() {
    assert_eq!(
      find("Acc 3.txt", &["Acc", "Acc 1", "Acc 30"]),
      unresolved(Unresolved::NoMatch, &[0])
    );
    assert_eq!(
      find("Acc.txt", &["Acc 1", "Acc 2"]),
      unresolved(Unresolved::NoMatch, &[0, 1])
    );
  }

  #[test]
  fn suggestions_are_few() {
    let names: Vec<String> = (0..40).map(|n| format!("Acc {n}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    assert_eq!(
      find("Acc.txt", &names),
      unresolved(Unresolved::NoMatch, &[0, 1, 2, 3, 4])
    );
  }

  #[test]
  fn a_label_without_a_name_matches_nothing() {
    for label in ["", "  ", "cookies.txt", "cookies (3).json", ".txt", "---"] {
      assert_eq!(
        find(label, &["Cookies shop", "Shop", ""]),
        unresolved(Unresolved::NoMatch, &[]),
        "{label:?}"
      );
    }
  }

  #[test]
  fn two_files_for_one_profile_are_both_left_to_the_person() {
    let list = profiles(&["Shop", "Bank"]);
    let found = match_all(&["Shop.txt", "Bank.txt", "Shop (1).txt"], &list, None);
    assert_eq!(
      found,
      [
        unresolved(Unresolved::SeveralFiles, &[0]),
        name(1),
        unresolved(Unresolved::SeveralFiles, &[0]),
      ]
    );
  }

  #[test]
  fn a_file_of_a_profile_left_out_never_moves_to_a_selected_one() {
    let list = profiles(&["Shop", "Shop Moscow"]);
    let scope = HashSet::from(["p1".to_string()]);
    assert_eq!(
      match_all(&["Shop.txt", "Shop Moscow.txt"], &list, Some(&scope)),
      [unresolved(Unresolved::NotSelected, &[]), name(1)]
    );
  }

  #[test]
  fn an_index_has_a_name_in_any_spelling_but_not_a_similar_one() {
    let list = profiles(&["Shop Moscow", "Bank"]);
    let index = ProfileIndex::new(&list);
    for name in ["Shop Moscow", "shop_moscow", "Bank cookies"] {
      assert!(index.has(name), "{name}");
    }
    for name in ["Shop", "bank.com", "data", ""] {
      assert!(!index.has(name), "{name:?}");
    }
  }

  #[test]
  fn suggestions_come_from_the_selection() {
    let list = profiles(&["Shop", "Shop"]);
    let scope = HashSet::from(["p1".to_string()]);
    assert_eq!(
      match_all(&["Shop.txt"], &list, Some(&scope)),
      [unresolved(Unresolved::SeveralProfiles, &[1])]
    );
  }
}
