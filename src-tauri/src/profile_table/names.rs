//! Names nobody else has yet, for the profiles and proxies of a table.

use crate::profile::edit::MAX_NAME_CHARS;
use crate::profile_templates::highest_number;
use std::collections::{HashMap, HashSet};

const FIRST_COPY: u64 = 2;

/// The names in use, told apart as the app does: whatever their case.
pub struct Names {
  taken: HashSet<String>,
  next_copy: HashMap<String, u64>,
}

impl Names {
  pub fn new<'a>(taken: impl Iterator<Item = &'a str>) -> Self {
    Self {
      taken: taken.map(str::to_lowercase).collect(),
      next_copy: HashMap::new(),
    }
  }

  /// Keeps names that are spoken for away from everyone else.
  pub fn reserve<'a>(&mut self, names: impl Iterator<Item = &'a str>) {
    self.taken.extend(names.map(str::to_lowercase));
  }

  pub fn is_taken(&self, name: &str) -> bool {
    self.taken.contains(&name.to_lowercase())
  }

  /// `wanted` while it is free, else `wanted 2`, `wanted 3` and so on, as
  /// clones are named.
  pub fn take(&mut self, wanted: &str) -> String {
    let key = wanted.to_lowercase();
    if self.taken.insert(key.clone()) {
      return wanted.to_string();
    }
    let mut number = self.next_copy.get(&key).copied().unwrap_or(FIRST_COPY);
    let name = loop {
      let candidate = numbered(wanted, number);
      number += 1;
      if self.taken.insert(candidate.to_lowercase()) {
        break candidate;
      }
    };
    self.next_copy.insert(key, number);
    name
  }

  /// `count` names "base N" that go on after the highest number in use.
  pub fn take_series(&mut self, base: &str, count: usize) -> Vec<String> {
    let highest = highest_number(base, self.taken.iter().map(String::as_str));
    (1..=count as u64)
      .map(|step| self.take(&numbered(base, highest.saturating_add(step))))
      .collect()
  }
}

fn numbered(base: &str, number: u64) -> String {
  let suffix = format!(" {number}");
  let room = MAX_NAME_CHARS.saturating_sub(suffix.len());
  base.chars().take(room).chain(suffix.chars()).collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_taken_name_gets_the_next_free_number() {
    let mut names = Names::new(["Shop", "shop 2"].into_iter());
    assert_eq!(names.take("SHOP"), "SHOP 3");
    assert_eq!(names.take("Shop"), "Shop 4");
    assert_eq!(names.take("Mail"), "Mail");
    assert_eq!(names.take("Mail"), "Mail 2");
  }

  #[test]
  fn a_series_goes_on_after_the_highest_number_in_use() {
    let mut names = Names::new(["profile 7", "Profile", "Profile x"].into_iter());
    assert_eq!(names.take_series("Profile", 2), ["Profile 8", "Profile 9"]);
    let mut empty = Names::new(std::iter::empty());
    assert_eq!(empty.take_series("Shop", 1), ["Shop 1"]);
  }

  #[test]
  fn a_numbered_name_stays_within_the_limit() {
    let long = "n".repeat(MAX_NAME_CHARS);
    let mut names = Names::new([long.as_str()].into_iter());
    let name = names.take(&long);
    assert_eq!(name.chars().count(), MAX_NAME_CHARS);
    assert!(name.ends_with("n 2"));
  }
}
