//! Rows of text whose cells are divided by a tab, a semicolon, a comma or a
//! bar, or not divided at all.

use super::reader::Format;
use crate::proxy_manager::{ProxyManager, ProxyParseResult};
use crate::proxy_text::proxy_type_of;
use crate::xray::XrayProtocol;
use std::collections::HashSet;

/// How many rows are looked at to tell what divides the cells.
const SAMPLE_ROWS: usize = 50;
/// Of two that divide the rows equally well, the later one is taken.
const DELIMITERS: [char; 3] = ['|', ',', ';'];
const MIN_KEY_VALUE_LINES: usize = 2;

pub fn read(text: &str) -> (Format, Vec<Vec<String>>) {
  let delimiter = delimiter_of(text);
  let format = match delimiter {
    Some('\t') => Format::Tsv,
    Some(_) => Format::Csv,
    None => Format::Txt,
  };
  let rows = Records::new(text, delimiter)
    .map(without_blank_end)
    .collect();
  (format, without_empty_end(rows))
}

/// The lines of an export made of `key=value` blocks, one cell each: a value
/// may be a cookie list full of commas. `None` for any other text.
pub fn key_value_lines(text: &str) -> Option<Vec<Vec<String>>> {
  let said = |line: &&str| line.chars().any(char::is_alphanumeric);
  let (pairs, others): (Vec<&str>, Vec<&str>) =
    text.lines().filter(said).partition(|line| is_pair(line));
  let is_blocks = pairs.len() >= MIN_KEY_VALUE_LINES
    && pairs.len() > others.len()
    && split_by(text, '\t').is_none();
  is_blocks.then(|| {
    let rows = text
      .lines()
      .map(|line| without_blank_end(vec![line.to_string()]))
      .collect();
    without_empty_end(rows)
  })
}

fn is_pair(line: &str) -> bool {
  line.split_once('=').is_some_and(|(key, _)| {
    !key.is_empty()
      && key
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
  })
}

fn without_blank_end(mut cells: Vec<String>) -> Vec<String> {
  let filled = cells
    .iter()
    .rposition(|cell| !cell.trim().is_empty())
    .map_or(0, |last| last + 1);
  cells.truncate(filled);
  cells
}

fn without_empty_end(mut rows: Vec<Vec<String>>) -> Vec<Vec<String>> {
  let filled = rows
    .iter()
    .rposition(|cells| !cells.is_empty())
    .map_or(0, |last| last + 1);
  rows.truncate(filled);
  rows
}

/// A tab wins wherever it divides the rows: a table copied from a spreadsheet
/// has cells with commas and semicolons of their own, a cookie list above all.
fn delimiter_of(text: &str) -> Option<char> {
  if split_by(text, '\t').is_some() {
    return Some('\t');
  }
  DELIMITERS
    .into_iter()
    .filter_map(|delimiter| Some((split_by(text, delimiter)?, delimiter)))
    .filter(|(_, delimiter)| !is_in_logins(text, *delimiter))
    .max_by_key(|(fit, _)| *fit)
    .map(|(_, delimiter)| delimiter)
}

/// How well `delimiter` divides the rows: how many have as many cells as the
/// first one, and how many cells that is. `None` when it does not divide the
/// first row or leaves most rows whole.
fn split_by(text: &str, delimiter: char) -> Option<(usize, usize)> {
  let counts: Vec<usize> = Records::new(text, Some(delimiter))
    .filter(|cells| cells.iter().any(|cell| !cell.trim().is_empty()))
    .take(SAMPLE_ROWS)
    .map(|cells| cells.len())
    .collect();
  let columns = *counts.first()?;
  let divided = counts.iter().filter(|count| **count > 1).count();
  if columns < 2 || divided * 2 < counts.len() {
    return None;
  }
  let alike = counts.iter().filter(|count| **count == columns).count();
  Some((alike, columns))
}

/// Whether the text is a list of proxies, one a line, whose logins hold
/// `delimiter`: `user;country.us:pass@host:80`.
fn is_in_logins(text: &str, delimiter: char) -> bool {
  let lines: Vec<&str> = text
    .lines()
    .map(str::trim)
    .filter(|line| !line.is_empty() && !line.starts_with('#'))
    .take(SAMPLE_ROWS)
    .collect();
  let proxies: Vec<&str> = lines
    .iter()
    .copied()
    .filter(|line| is_whole_proxy(line, delimiter))
    .collect();
  let is_list = proxies.len() * 2 > lines.len() && proxies.first() == lines.first();
  is_list && !has_cells(&proxies, delimiter)
}

/// Whether the line is one proxy that `delimiter` does not divide.
fn is_whole_proxy(line: &str, delimiter: char) -> bool {
  let Some(ProxyParseResult::Parsed(proxy)) = ProxyManager::parse_txt_proxies(line).pop() else {
    return false;
  };
  let is_inside = [&proxy.username, &proxy.password, &proxy.vless_uri]
    .into_iter()
    .flatten()
    .any(|part| part.contains(delimiter));
  is_inside || !line.contains(delimiter)
}

/// Whether `delimiter` sets cells apart in lines that read as proxies with it
/// inside. A cell before it that is a proxy with a login, or a type, says so:
/// `host:port:user:pass;US`, `socks5;user:pass@host:80`. A proxy after it does
/// not, since `us;er:pass@host:80` ends in one as well: there names differ from
/// line to line, and what repeats is the start of a login.
fn has_cells(proxies: &[&str], delimiter: char) -> bool {
  let divided: Vec<(&str, &str)> = proxies
    .iter()
    .filter(|line| XrayProtocol::from_share_link(line).is_none())
    .filter_map(|line| line.rsplit_once(delimiter))
    .collect();
  let is_certain = divided.iter().any(|(front, _)| {
    front
      .split(delimiter)
      .any(|cell| has_own_login(cell) || proxy_type_of(cell.trim()).is_some())
  });
  let named: Vec<(&str, &str)> = divided
    .into_iter()
    .filter(|(front, last)| !front.contains("://") && has_own_login(last))
    .collect();
  let firsts = named
    .iter()
    .map(|(front, _)| front.split(delimiter).next().unwrap_or(front));
  is_certain
    || mostly_differ(firsts)
    // `US;Shop 1;proxy`. In `user;session.1;ttl.5:pass@host:80` the end repeats.
    || (mostly_differ(named.iter().map(|(front, _)| *front))
      && mostly_differ(named.iter().map(|(_, last)| *last)))
}

fn has_own_login(cell: &str) -> bool {
  matches!(
    ProxyManager::parse_txt_proxies(cell).as_slice(),
    [ProxyParseResult::Parsed(proxy)] if proxy.username.is_some()
  )
}

fn mostly_differ<'a>(texts: impl ExactSizeIterator<Item = &'a str>) -> bool {
  let count = texts.len();
  texts.collect::<HashSet<_>>().len() * 2 > count
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
  Cell,
  Row,
}

struct Records<'a> {
  rest: &'a str,
  delimiter: Option<char>,
  /// Off once a quote was found that nothing closes: the text does not quote
  /// its cells.
  quotes: bool,
}

impl<'a> Records<'a> {
  fn new(text: &'a str, delimiter: Option<char>) -> Self {
    Self {
      rest: text,
      delimiter,
      quotes: true,
    }
  }

  fn cell(&mut self) -> (String, End) {
    if let Some((cell, end, rest)) = self.quoted_cell() {
      self.rest = rest;
      return (cell, end);
    }
    let text = self.rest;
    let stop = text
      .find(|c| matches!(c, '\n' | '\r') || Some(c) == self.delimiter)
      .unwrap_or(text.len());
    let (end, rest) = self.ending(&text[stop..]).unwrap_or((End::Row, ""));
    self.rest = rest;
    (text[..stop].to_string(), end)
  }

  /// A cell in quotes, which may hold line breaks, delimiters and doubled
  /// quotes. `None` when the quote is part of a plain cell.
  fn quoted_cell(&mut self) -> Option<(String, End, &'a str)> {
    if !self.quotes {
      return None;
    }
    let mut rest = self.rest.trim_start_matches(' ').strip_prefix('"')?;
    let mut cell = String::new();
    loop {
      let Some(quote) = rest.find('"') else {
        self.quotes = false;
        return None;
      };
      cell.push_str(&rest[..quote]);
      rest = &rest[quote + 1..];
      let Some(after) = rest.strip_prefix('"') else {
        let (end, rest) = self.ending(rest.trim_start_matches(' '))?;
        return Some((cell, end, rest));
      };
      cell.push('"');
      rest = after;
    }
  }

  /// What ends a cell at the start of `text`, and what follows it.
  fn ending(&self, text: &'a str) -> Option<(End, &'a str)> {
    let mut chars = text.chars();
    match chars.next() {
      None => Some((End::Row, "")),
      Some('\n') => Some((End::Row, chars.as_str())),
      Some('\r') => {
        let rest = chars.as_str();
        Some((End::Row, rest.strip_prefix('\n').unwrap_or(rest)))
      }
      found if found == self.delimiter => Some((End::Cell, chars.as_str())),
      Some(_) => None,
    }
  }
}

impl Iterator for Records<'_> {
  type Item = Vec<String>;

  fn next(&mut self) -> Option<Vec<String>> {
    if self.rest.is_empty() {
      return None;
    }
    let mut cells = Vec::new();
    loop {
      let (cell, end) = self.cell();
      cells.push(cell);
      if end == End::Row {
        return Some(cells);
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const COOKIES: &str = r#"[{"name":"sid","value":"a,b;c|d","domain":".example.test"}]"#;

  #[test]
  fn cells_are_divided_by_what_the_text_uses() {
    for (delimiter, format) in [
      ('\t', Format::Tsv),
      (';', Format::Csv),
      (',', Format::Csv),
      ('|', Format::Csv),
    ] {
      let text = format!("name{delimiter}note\r\nShop{delimiter}first\r\n");
      let expected = vec![vec!["name", "note"], vec!["Shop", "first"]];
      assert_eq!(read(&text), (format, to_owned(&expected)), "{delimiter:?}");
    }
  }

  #[test]
  fn a_quoted_cell_keeps_line_breaks_delimiters_and_quotes() {
    let text = "name,note\nShop,\"two\r\nlines, \"\"quoted\"\"\"\nMail, \"spaced\" \n";
    let (_, rows) = read(text);
    assert_eq!(rows[1], ["Shop", "two\r\nlines, \"quoted\""]);
    assert_eq!(rows[2], ["Mail", "spaced"]);
  }

  #[test]
  fn a_quote_inside_a_plain_cell_is_text() {
    let (_, rows) = read("name\tnote\n\"Big\" shop\t5\" screen\nMail\t\"open");
    assert_eq!(rows[1], ["\"Big\" shop", "5\" screen"]);
    assert_eq!(rows[2], ["Mail", "\"open"]);
  }

  #[test]
  fn a_cookie_list_survives_a_paste_from_a_spreadsheet() {
    let quoted = format!("\"{}\"", COOKIES.replace('"', "\"\""));
    for cell in [COOKIES, quoted.as_str()] {
      for text in [
        format!("Shop\t{cell}"),
        format!("name\tcookies\nShop\t{cell}\nMail\t{cell}"),
      ] {
        let (format, rows) = read(&text);
        assert_eq!(format, Format::Tsv);
        assert_eq!(rows.last().unwrap()[1], COOKIES);
      }
    }
    let (_, rows) = read(&format!("name;cookies\nShop;{quoted}"));
    assert_eq!(rows[1], ["Shop", COOKIES]);
  }

  #[test]
  fn a_list_of_proxies_stays_one_column() {
    let text = "192.0.2.1:8000:user:pass\n192.0.2.2:8000:user:pa,ss\n192.0.2.3:8000:user:pass\n";
    let (format, rows) = read(text);
    assert_eq!(format, Format::Txt);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1], ["192.0.2.2:8000:user:pa,ss"]);
  }

  type Line<'a> = &'a dyn Fn(usize) -> String;

  fn assert_columns(lines: &[String], columns: usize) {
    let (format, rows) = read(&lines.join("\n"));
    let expected = if columns == 1 {
      Format::Txt
    } else {
      Format::Csv
    };
    assert_eq!(format, expected, "{lines:?}");
    assert_eq!(rows.len(), lines.len());
    assert!(rows.iter().all(|cells| cells.len() == columns), "{rows:?}");
    if columns == 1 {
      assert_eq!(rows.concat(), lines);
    }
  }

  #[test]
  fn a_delimiter_inside_every_login_divides_nothing() {
    for d in [';', ',', '|'] {
      let in_password = |n: usize| format!("user:pa{d}ss@192.0.2.{n}:8000");
      let host_first = |n: usize| format!("gw.example.test:823:user{d}sessid.{n}:pass");
      let with_scheme = |n: usize| format!("socks5://user{n}{d}cc.us:pass@gw.example.test:1080");
      let link =
        |n: usize| format!("trojan://secret@gw{n}.example.test:443?security=tls#Berlin{d}{n}");
      let lists: [Line; 4] = [&in_password, &host_first, &with_scheme, &link];
      for line in lists {
        for count in [1, 3] {
          assert_columns(&(1..=count).map(line).collect::<Vec<_>>(), 1);
        }
      }
    }
  }

  #[test]
  fn a_login_that_starts_alike_in_every_line_is_not_divided() {
    for d in [';', ',', '|'] {
      let sessions =
        |n: usize| format!("user__cr.us{d}sessid.{n}{d}ttl.30:pass@gw.example.test:823");
      let one_login = |n: usize| format!("us{d}er:pass@192.0.2.{n}:80");
      let lists: [Line; 2] = [&sessions, &one_login];
      for line in lists {
        for count in [2, 3] {
          assert_columns(&(1..=count).map(line).collect::<Vec<_>>(), 1);
        }
      }
    }
    let mixed = |n: usize| format!("us;er:pa,ss@192.0.2.{n}:80");
    assert_columns(&(1..=3).map(mixed).collect::<Vec<_>>(), 1);
  }

  #[test]
  fn a_table_without_a_header_is_divided_around_its_proxies() {
    for d in [';', ',', '|'] {
      let name_first = |n: usize| format!("Shop{n}{d}user:pass@192.0.2.{n}:8000");
      let name_last = |n: usize| format!("192.0.2.{n}:8000:user:pass{d}Shop{n}");
      let country_last = |n: usize| format!("192.0.2.{n}:8000:user:pass{d}US");
      let date_last = |n: usize| format!("socks5://192.0.2.{n}:8000:user:pass{d}2027-01-01");
      let type_first = |n: usize| format!("SOCKS5{d}user:pass@192.0.2.{n}:1080");
      let country_first = |n: usize| format!("US{d}Shop{n}{d}user:pass@192.0.2.{n}:8000");
      let with_scheme = |n: usize| format!("US{d}socks5://user:pass@192.0.2.{n}:8000");
      let fields = |n: usize| format!("192.0.2.{n}{d}8000{d}user{d}pass");
      let tables: [(Line, usize); 8] = [
        (&name_first, 2),
        (&name_last, 2),
        (&country_last, 2),
        (&date_last, 2),
        (&type_first, 2),
        (&country_first, 3),
        (&with_scheme, 2),
        (&fields, 4),
      ];
      for (line, columns) in tables {
        for count in [1, 3] {
          assert_columns(&(1..=count).map(line).collect::<Vec<_>>(), columns);
        }
      }
      let with_header = format!("name{d}proxy\nShop{d}user:pass@192.0.2.1:8000");
      let (_, rows) = read(&with_header);
      assert_eq!(rows[1], ["Shop", "user:pass@192.0.2.1:8000"]);
    }
  }

  #[test]
  fn blank_lines_keep_the_numbers_of_the_rows_below() {
    let (_, rows) = read("\nname,note\n\n,,\nShop,first,,\n\n , \n");
    let expected: Vec<Vec<&str>> = vec![
      vec![],
      vec!["name", "note"],
      vec![],
      vec![],
      vec!["Shop", "first"],
    ];
    assert_eq!(rows, to_owned(&expected));
  }

  #[test]
  fn blocks_of_key_value_lines_stay_whole_lines() {
    let text = format!(
      "id=1\nname=Shop, main\ncookie={COOKIES}\n\n******************\nid=2\nname=Mail\ncookie=\n"
    );
    let rows = key_value_lines(&text).expect("blocks");
    assert_eq!(rows.len(), 8);
    assert_eq!(rows[1], ["name=Shop, main"]);
    assert_eq!(rows[2], [format!("cookie={COOKIES}")]);
    assert!(rows[3].is_empty());
    assert_eq!(rows[4], ["******************"]);
    assert_eq!(rows[7], ["cookie="]);
  }

  #[test]
  fn a_table_with_equals_signs_is_not_taken_for_blocks() {
    assert!(key_value_lines("sid=1\tShop\nsid=2\tMail").is_none());
    assert!(key_value_lines("name,url\nShop,https://example.test/?a=1").is_none());
    assert!(key_value_lines("sid=1").is_none());
  }

  fn to_owned(rows: &[Vec<&str>]) -> Vec<Vec<String>> {
    rows
      .iter()
      .map(|cells| cells.iter().map(|cell| cell.to_string()).collect())
      .collect()
  }
}
