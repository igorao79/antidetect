//! A pasted text or a file into the sheets of a table.

use super::delimited;
use super::xlsx;
use encoding_rs::{Encoding, WINDOWS_1251};
use serde::Serialize;

pub const MAX_ROWS: usize = 1000;
const MIB: usize = 1024 * 1024;
const MAX_INPUT_MIB: usize = 16;
pub const MAX_INPUT_BYTES: usize = MAX_INPUT_MIB * MIB;
const ZIP_MAGIC: &[u8] = b"PK\x03\x04";
const HEADER_ROWS: usize = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
  Csv,
  Tsv,
  Txt,
  Xlsx,
}

/// One sheet. `rows[n]` is line n + 1 of the source, so a blank line stays as
/// an empty row; cells that are blank at the end of a row are left out.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Sheet {
  pub name: Option<String>,
  pub rows: Vec<Vec<String>>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum TableContent {
  Sheets { format: Format, sheets: Vec<Sheet> },
  Json { text: String },
}

pub fn too_many_rows() -> String {
  serde_json::json!({
    "code": "TABLE_TOO_MANY_ROWS",
    "params": { "max": MAX_ROWS.to_string() }
  })
  .to_string()
}

pub fn too_large() -> String {
  serde_json::json!({
    "code": "TABLE_TOO_LARGE",
    "params": { "max": MAX_INPUT_MIB.to_string() }
  })
  .to_string()
}

pub fn unreadable() -> String {
  crate::backend_error("TABLE_UNREADABLE")
}

pub fn read_bytes(bytes: Vec<u8>) -> Result<TableContent, String> {
  if bytes.len() > MAX_INPUT_BYTES {
    return Err(too_large());
  }
  if bytes.starts_with(ZIP_MAGIC) {
    return table(Format::Xlsx, xlsx::read(bytes)?);
  }
  read_text(&decode(&bytes))
}

pub fn read_text(text: &str) -> Result<TableContent, String> {
  if text.len() > MAX_INPUT_BYTES {
    return Err(too_large());
  }
  // No text holds a NUL; an old XLS file and an image do.
  if text.contains('\0') {
    return Err(unreadable());
  }
  let text = text.trim_start_matches('\u{feff}');
  if is_json(text) {
    return Ok(TableContent::Json {
      text: text.to_string(),
    });
  }
  let sheet = |rows| vec![Sheet { name: None, rows }];
  if let Some(rows) = delimited::key_value_lines(text) {
    // A profile takes many lines here, so the limit on rows says nothing.
    return Ok(TableContent::Sheets {
      format: Format::Txt,
      sheets: sheet(rows),
    });
  }
  let (format, rows) = delimited::read(text);
  table(format, sheet(rows))
}

/// The sheets that hold something. A workbook with one long sheet beside the
/// table is still read; the rows chosen from it are counted again later.
fn table(format: Format, sheets: Vec<Sheet>) -> Result<TableContent, String> {
  let sheets: Vec<Sheet> = sheets
    .into_iter()
    .filter(|sheet| filled_rows(sheet) > 0)
    .collect();
  if sheets.is_empty() {
    return Err(crate::backend_error("TABLE_EMPTY"));
  }
  if sheets
    .iter()
    .all(|sheet| filled_rows(sheet) > MAX_ROWS + HEADER_ROWS)
  {
    return Err(too_many_rows());
  }
  Ok(TableContent::Sheets { format, sheets })
}

fn filled_rows(sheet: &Sheet) -> usize {
  sheet.rows.iter().filter(|cells| !cells.is_empty()).count()
}

/// Text in the encoding its byte order mark names, else UTF-8, else the
/// Cyrillic Windows one, which Excel still saves CSV files in.
fn decode(bytes: &[u8]) -> String {
  if let Some((encoding, _)) = Encoding::for_bom(bytes) {
    return encoding.decode(bytes).0.into_owned();
  }
  match std::str::from_utf8(bytes) {
    Ok(text) => text.to_string(),
    Err(_) => WINDOWS_1251
      .decode_without_bom_handling(bytes)
      .0
      .into_owned(),
  }
}

fn is_json(text: &str) -> bool {
  text.trim_start().starts_with(['{', '['])
    && serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok()
}

#[cfg(test)]
mod tests {
  use super::*;

  fn sheet_of(content: TableContent) -> (Format, Vec<Vec<String>>) {
    match content {
      TableContent::Sheets { format, mut sheets } => (format, sheets.remove(0).rows),
      TableContent::Json { .. } => panic!("read as JSON"),
    }
  }

  fn utf16(text: &str, big_endian: bool) -> Vec<u8> {
    std::iter::once('\u{feff}')
      .chain(text.chars())
      .collect::<String>()
      .encode_utf16()
      .flat_map(|unit| {
        if big_endian {
          unit.to_be_bytes()
        } else {
          unit.to_le_bytes()
        }
      })
      .collect()
  }

  #[test]
  fn text_is_read_in_every_encoding_excel_saves() {
    let text = "Имя,Заметка\nМагазин,привет";
    let expected = vec![vec!["Имя", "Заметка"], vec!["Магазин", "привет"]];
    let with_bom = [b"\xef\xbb\xbf".as_slice(), text.as_bytes()].concat();
    let windows_1251 = WINDOWS_1251.encode(text).0.into_owned();

    for bytes in [
      text.as_bytes().to_vec(),
      with_bom,
      utf16(text, false),
      utf16(text, true),
      windows_1251,
    ] {
      let (format, rows) = sheet_of(read_bytes(bytes).unwrap());
      assert_eq!(format, Format::Csv);
      assert_eq!(rows, expected);
    }
  }

  #[test]
  fn json_goes_back_as_text_and_broken_json_does_not() {
    let json = "\u{feff}\n[{\"name\":\"Shop\"}]";
    assert_eq!(
      read_text(json).unwrap(),
      TableContent::Json {
        text: "\n[{\"name\":\"Shop\"}]".to_string()
      }
    );
    let (format, rows) = sheet_of(read_text("[1] first").unwrap());
    assert_eq!(format, Format::Txt);
    assert_eq!(rows, vec![vec!["[1] first"]]);
  }

  #[test]
  fn a_file_that_is_no_table_is_refused() {
    let old_xls = [
      b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1".as_slice(),
      [0u8; 64].as_slice(),
    ]
    .concat();
    for bytes in [old_xls, b"PK\x03\x04 not a workbook".to_vec()] {
      assert!(read_bytes(bytes).unwrap_err().contains("TABLE_UNREADABLE"));
    }
    for blank in ["", " \n\t\n\r\n"] {
      assert!(read_text(blank).unwrap_err().contains("TABLE_EMPTY"));
    }
  }

  #[test]
  fn a_table_over_the_limits_is_refused() {
    let full = format!("name\n{}", "a\n".repeat(MAX_ROWS));
    assert!(read_text(&full).is_ok());
    let longer = format!("{full}a\n");
    assert!(read_text(&longer)
      .unwrap_err()
      .contains("TABLE_TOO_MANY_ROWS"));
    let huge = vec![b'a'; MAX_INPUT_BYTES + 1];
    assert!(read_bytes(huge).unwrap_err().contains("TABLE_TOO_LARGE"));
  }

  #[test]
  fn many_lines_of_key_value_blocks_are_no_long_table() {
    let block = "id=1\nname=Shop\n---\n".repeat(MAX_ROWS);
    let (format, rows) = sheet_of(read_text(&block).unwrap());
    assert_eq!(format, Format::Txt);
    assert_eq!(rows.len(), 3 * MAX_ROWS);
  }

  #[test]
  fn the_answer_has_the_shape_the_dialog_reads() {
    let content = read_text("a\tb").unwrap();
    assert_eq!(
      serde_json::to_value(content).unwrap(),
      serde_json::json!({
        "kind": "sheets",
        "format": "tsv",
        "sheets": [{ "name": null, "rows": [["a", "b"]] }]
      })
    );
    assert_eq!(
      serde_json::to_value(read_text("{}").unwrap()).unwrap(),
      serde_json::json!({ "kind": "json", "text": "{}" })
    );
  }
}
