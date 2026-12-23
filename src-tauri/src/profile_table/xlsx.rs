//! The visible sheets of an XLSX workbook, each cell as a person sees it.

use super::reader::{too_large, too_many_rows, unreadable, Sheet};
use calamine::{DataRef, ExcelDateTime, Reader, SheetType, SheetVisible, Xlsx};
use std::io::{Cursor, Read};

type Workbook = Xlsx<Cursor<Vec<u8>>>;

/// The workbook is read into memory once it is open, so what it unpacks to is
/// measured first. A thousand cookie lists of the longest cell take half this.
const MAX_UNPACKED_BYTES: u64 = 64 * 1024 * 1024;
/// A sheet can name a row or a column far away and point at one long text a
/// million times: both are counted before they take memory.
const MAX_TEXT_BYTES: usize = 64 * 1024 * 1024;
const MAX_CELLS: usize = 1_000_000;
/// One row filled below this is a slip of the hand and is left out.
const MAX_SHEET_ROWS: usize = 100_000;

const SECONDS_IN_DAY: f64 = 86_400.0;

pub fn read(bytes: Vec<u8>) -> Result<Vec<Sheet>, String> {
  check_unpacked_size(&bytes, MAX_UNPACKED_BYTES)?;
  let mut workbook: Workbook = Xlsx::new(Cursor::new(bytes)).map_err(|_| unreadable())?;
  let visible: Vec<String> = workbook
    .sheets_metadata()
    .iter()
    .filter(|sheet| sheet.typ == SheetType::WorkSheet && sheet.visible == SheetVisible::Visible)
    .map(|sheet| sheet.name.clone())
    .collect();
  let mut room = Room {
    cells: MAX_CELLS,
    bytes: MAX_TEXT_BYTES,
  };
  let mut sheets = Vec::new();
  let mut is_any_too_long = false;
  for name in visible {
    match read_sheet(&mut workbook, &name, &mut room)? {
      Some(rows) => sheets.push(Sheet {
        name: Some(name),
        rows,
      }),
      None => is_any_too_long = true,
    }
  }
  if is_any_too_long && sheets.iter().all(|sheet| sheet.rows.is_empty()) {
    return Err(too_many_rows());
  }
  Ok(sheets)
}

/// Unpacks every part to nowhere and counts it: the size a part claims in the
/// archive is not trusted.
fn check_unpacked_size(bytes: &[u8], limit: u64) -> Result<(), String> {
  let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| unreadable())?;
  let mut left = limit;
  for index in 0..archive.len() {
    let part = archive.by_index(index).map_err(|_| unreadable())?;
    let unpacked =
      std::io::copy(&mut part.take(left + 1), &mut std::io::sink()).map_err(|_| unreadable())?;
    left = left.checked_sub(unpacked).ok_or_else(too_large)?;
  }
  Ok(())
}

struct Room {
  cells: usize,
  bytes: usize,
}

impl Room {
  fn take(&mut self, cells: usize, bytes: usize) -> Result<(), String> {
    self.cells = self.cells.checked_sub(cells).ok_or_else(too_large)?;
    self.bytes = self.bytes.checked_sub(bytes).ok_or_else(too_large)?;
    Ok(())
  }
}

/// The rows of a sheet, or `None` when it is too long to be a table.
fn read_sheet(
  workbook: &mut Workbook,
  name: &str,
  room: &mut Room,
) -> Result<Option<Vec<Vec<String>>>, String> {
  let mut cells = workbook
    .worksheet_cells_reader(name)
    .map_err(|_| unreadable())?;
  let mut rows = Vec::new();
  let mut stray_row = None;
  while let Some(cell) = cells.next_cell().map_err(|_| unreadable())? {
    let text = cell_text(cell.get_value());
    if text.trim().is_empty() {
      continue;
    }
    let (row, column) = cell.get_position();
    let (row, column) = (row as usize, column as usize);
    if row < MAX_SHEET_ROWS {
      place(&mut rows, (row, column), text, room)?;
    } else if *stray_row.get_or_insert(row) != row {
      return Ok(None);
    }
  }
  Ok(Some(rows))
}

fn place(
  rows: &mut Vec<Vec<String>>,
  (row, column): (usize, usize),
  text: String,
  room: &mut Room,
) -> Result<(), String> {
  if rows.len() <= row {
    rows.resize_with(row + 1, Vec::new);
  }
  let cells = &mut rows[row];
  room.take((column + 1).saturating_sub(cells.len()), text.len())?;
  if cells.len() <= column {
    cells.resize(column + 1, String::new());
  }
  cells[column] = text;
  Ok(())
}

fn cell_text(value: &DataRef<'_>) -> String {
  match value {
    // A formula that failed left no value, only its error's name.
    DataRef::Empty | DataRef::Error(_) => String::new(),
    DataRef::Int(number) => number.to_string(),
    DataRef::Float(number) => number_text(*number),
    DataRef::String(text) => text.clone(),
    DataRef::SharedString(text) => text.to_string(),
    DataRef::Bool(true) => "TRUE".to_string(),
    DataRef::Bool(false) => "FALSE".to_string(),
    DataRef::DateTime(moment) => moment_text(moment),
    DataRef::DateTimeIso(text) | DataRef::DurationIso(text) => text.clone(),
  }
}

/// A number with the 15 digits a spreadsheet keeps, so 0.1 + 0.2 is 0.3 and a
/// port is 8080.
fn number_text(number: f64) -> String {
  let kept = format!("{number:.14e}").parse().unwrap_or(number);
  format!("{kept}")
}

/// The day, the time, or both, whichever the cell holds.
fn moment_text(moment: &ExcelDateTime) -> String {
  if moment.is_duration() {
    let seconds = (moment.as_f64() * SECONDS_IN_DAY).round() as i64;
    return format!(
      "{}:{:02}:{:02}",
      seconds / 3600,
      seconds / 60 % 60,
      seconds % 60
    );
  }
  let (year, month, day, hour, minute, second, _) = moment.to_ymd_hms_milli();
  let date = format!("{year:04}-{month:02}-{day:02}");
  let time = if second == 0 {
    format!("{hour:02}:{minute:02}")
  } else {
    format!("{hour:02}:{minute:02}:{second:02}")
  };
  let is_day_only = (hour, minute, second) == (0, 0, 0);
  match (moment.as_f64() < 1.0, is_day_only) {
    (true, _) => time,
    (false, true) => date,
    (false, false) => format!("{date} {time}"),
  }
}

#[cfg(test)]
mod tests {
  use super::super::reader::{read_bytes, Format, TableContent};
  use super::*;
  use std::io::Write;

  const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
  const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
  const RELATIONS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
  const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

  /// One sheet of a test workbook: its name, whether it is hidden, its rows.
  type TestSheet<'a> = (&'a str, bool, &'a str);

  fn zipped(parts: &[(String, String)]) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(&mut bytes);
    let options: zip::write::SimpleFileOptions =
      zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (path, content) in parts {
      writer.start_file(path.as_str(), options).unwrap();
      writer.write_all(content.as_bytes()).unwrap();
    }
    writer.finish().unwrap();
    bytes.into_inner()
  }

  fn workbook(sheets: &[TestSheet]) -> Vec<u8> {
    let listed: String = sheets
      .iter()
      .enumerate()
      .map(|(index, (name, hidden, _))| {
        let state = if *hidden { r#" state="hidden""# } else { "" };
        let id = index + 1;
        format!(r#"<sheet name="{name}" sheetId="{id}"{state} r:id="rId{id}"/>"#)
      })
      .collect();
    let related: String = (1..=sheets.len())
      .map(|id| {
        format!(
          r#"<Relationship Id="rId{id}" Type="{RELATIONS}/worksheet" Target="worksheets/sheet{id}.xml"/>"#
        )
      })
      .collect();
    // Style 1 is a day, style 2 a day with its time.
    let styles = format!(
      r#"{HEAD}<styleSheet xmlns="{MAIN}"><cellXfs count="3"><xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="22"/></cellXfs></styleSheet>"#
    );
    let own_parts = [
      (
        "_rels/.rels".to_string(),
        format!(
          r#"{HEAD}<Relationships xmlns="{PACKAGE}"><Relationship Id="rId1" Type="{RELATIONS}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
        ),
      ),
      (
        "xl/workbook.xml".to_string(),
        format!(
          r#"{HEAD}<workbook xmlns="{MAIN}" xmlns:r="{RELATIONS}"><sheets>{listed}</sheets></workbook>"#
        ),
      ),
      (
        "xl/_rels/workbook.xml.rels".to_string(),
        format!(r#"{HEAD}<Relationships xmlns="{PACKAGE}">{related}</Relationships>"#),
      ),
      ("xl/styles.xml".to_string(), styles),
      (
        "xl/sharedStrings.xml".to_string(),
        format!(
          r#"{HEAD}<sst xmlns="{MAIN}"><si><t>first</t></si><si><r><t>a &amp; </t></r><r><t>b</t></r></si></sst>"#
        ),
      ),
    ];
    let pages = sheets.iter().enumerate().map(|(index, (_, _, rows))| {
      (
        format!("xl/worksheets/sheet{}.xml", index + 1),
        format!(r#"{HEAD}<worksheet xmlns="{MAIN}"><sheetData>{rows}</sheetData></worksheet>"#),
      )
    });
    zipped(&own_parts.into_iter().chain(pages).collect::<Vec<_>>())
  }

  fn text_cell(at: &str, text: &str) -> String {
    format!(r#"<c r="{at}" t="inlineStr"><is><t>{text}</t></is></c>"#)
  }

  #[test]
  fn numbers_and_dates_read_as_a_person_sees_them() {
    let cells = [
      text_cell("A1", "Shop"),
      r#"<c r="B1"><v>8080</v></c>"#.to_string(),
      r#"<c r="C1"><v>0.30000000000000004</v></c>"#.to_string(),
      r#"<c r="D1"><v>79990000000</v></c>"#.to_string(),
      r#"<c r="E1" s="1"><v>45292</v></c>"#.to_string(),
      r#"<c r="F1" s="2"><v>45292.5</v></c>"#.to_string(),
      r#"<c r="G1" t="b"><v>1</v></c>"#.to_string(),
    ]
    .concat();
    let sheets = read(workbook(&[(
      "Data",
      false,
      &format!(r#"<row r="1">{cells}</row>"#),
    )]))
    .unwrap();
    assert_eq!(
      sheets[0].rows,
      [[
        "Shop",
        "8080",
        "0.3",
        "79990000000",
        "2024-01-01",
        "2024-01-01 12:00",
        "TRUE"
      ]]
    );
  }

  #[test]
  fn rows_and_columns_keep_their_places_and_blank_ends_are_dropped() {
    let rows = format!(
      r#"<row r="2">{}{}</row><row r="4">{}</row><row r="9">{}</row>"#,
      text_cell("A2", "name"),
      text_cell("C2", "note"),
      text_cell("B4", "x"),
      text_cell("A9", " "),
    );
    let sheets = read(workbook(&[("Data", false, &rows)])).unwrap();
    let expected: Vec<Vec<&str>> = vec![vec![], vec!["name", "", "note"], vec![], vec!["", "x"]];
    assert_eq!(sheets[0].rows, expected);
  }

  #[test]
  fn text_kept_in_the_shared_list_is_found_there() {
    let row = r#"<row r="1"><c r="A1" t="s"><v>1</v></c><c r="B1" t="s"><v>0</v></c></row>"#;
    let sheets = read(workbook(&[("Data", false, row)])).unwrap();
    assert_eq!(sheets[0].rows[0][1], "first");
    assert!(sheets[0].rows[0][0].starts_with("a &"));
    assert!(sheets[0].rows[0][0].ends_with('b'));
  }

  #[test]
  fn hidden_and_empty_sheets_are_left_out() {
    let row = |text: &str| format!(r#"<row r="1">{}</row>"#, text_cell("A1", text));
    let bytes = workbook(&[
      ("Accounts", false, &row("shop")),
      ("Secret", true, &row("hidden")),
      ("Blank", false, ""),
      ("Mail", false, &row("mail")),
    ]);
    let TableContent::Sheets { format, sheets } = read_bytes(bytes).unwrap() else {
      panic!("read as JSON");
    };
    assert_eq!(format, Format::Xlsx);
    let names: Vec<_> = sheets
      .iter()
      .filter_map(|sheet| sheet.name.as_deref())
      .collect();
    assert_eq!(names, ["Accounts", "Mail"]);
  }

  #[test]
  fn a_workbook_that_unpacks_to_too_much_is_refused_before_it_is_opened() {
    let bytes = zipped(&[("xl/sharedStrings.xml".to_string(), "a".repeat(10_000))]);
    assert!(bytes.len() < 1_000);
    assert!(check_unpacked_size(&bytes, 10_000).is_ok());
    assert!(check_unpacked_size(&bytes, 9_999)
      .unwrap_err()
      .contains("TABLE_TOO_LARGE"));
  }

  #[test]
  fn a_formula_that_failed_reads_as_an_empty_cell() {
    let row = format!(
      r#"<row r="1">{}<c r="B1" t="e"><f>1/0</f><v>#DIV/0!</v></c><c r="C1" t="e"><v>#N/A</v></c>{}</row>"#,
      text_cell("A1", "Shop"),
      text_cell("D1", "note"),
    );
    let sheets = read(workbook(&[("Data", false, &row)])).unwrap();
    assert_eq!(sheets[0].rows, [["Shop", "", "", "note"]]);
  }

  #[test]
  fn a_stray_cell_far_below_is_left_out() {
    let rows = format!(
      r#"<row r="1">{}</row><row r="1048576">{}</row>"#,
      text_cell("A1", "Shop"),
      text_cell("C1048576", "stray"),
    );
    let sheets = read(workbook(&[("Data", false, &rows)])).unwrap();
    assert_eq!(sheets[0].rows, [["Shop"]]);
  }

  #[test]
  fn a_sheet_too_long_to_be_a_table_does_not_hide_the_others() {
    let long = format!(
      r#"<row r="1">{}</row><row r="100001">{}</row><row r="100002">{}</row>"#,
      text_cell("A1", "log"),
      text_cell("A100001", "log"),
      text_cell("A100002", "log"),
    );
    let short = format!(r#"<row r="1">{}</row>"#, text_cell("A1", "Shop"));
    let sheets = read(workbook(&[("Log", false, &long), ("Data", false, &short)])).unwrap();
    assert_eq!(sheets.len(), 1);
    assert_eq!(sheets[0].name.as_deref(), Some("Data"));

    let refused = read(workbook(&[("Log", false, &long)])).unwrap_err();
    assert!(refused.contains("TABLE_TOO_MANY_ROWS"), "{refused}");
  }

  #[test]
  fn cells_far_to_the_right_are_counted_before_they_take_memory() {
    let mut room = Room {
      cells: 10,
      bytes: 10,
    };
    let mut rows = Vec::new();
    place(&mut rows, (0, 7), "x".to_string(), &mut room).unwrap();
    assert!(place(&mut rows, (1, 7), "x".to_string(), &mut room)
      .unwrap_err()
      .contains("TABLE_TOO_LARGE"));
  }

  #[test]
  fn a_zip_that_is_no_workbook_is_refused() {
    let bytes = zipped(&[("notes.txt".to_string(), "hello".to_string())]);
    assert!(read(bytes).unwrap_err().contains("TABLE_UNREADABLE"));
  }
}
