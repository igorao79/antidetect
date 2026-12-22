//! Block and allow lists as one sorted table of names, shared by every worker
//! (fork).
//!
//! A list holds up to ~700k names, and each profile's worker reads its own.
//! The first worker to load a list writes the sorted table beside it, and the
//! ones after it map that file into memory: the system keeps one copy for all
//! of them, and a start no longer sorts the names again. The table is named
//! after the list's size and time of change, so an updated list gets a new
//! one.

use std::fs::{File, Metadata};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use hyper::body::Bytes;

/// Layout: magic, number of names, bytes of all names (both `u32`), where each
/// name starts (`u32` each), the names. Numbers are little-endian.
const MAGIC: &[u8; 8] = b"OWLNAME1";
const HEADER: usize = MAGIC.len() + 2 * WORD;
const WORD: usize = std::mem::size_of::<u32>();
const EXTENSION: &str = "idx";

/// Domain names, sorted and without repeats, found by binary search.
#[derive(Default)]
pub(crate) struct DomainSet {
  table: Bytes,
  count: usize,
}

impl DomainSet {
  /// The names of a list file: from its table when there is one.
  pub(crate) fn load(list: &Path) -> io::Result<Self> {
    let mut file = File::open(list)?;
    let metadata = file.metadata()?;
    let table = table_path(list, &metadata);
    if let Some(set) = table.as_deref().and_then(Self::open) {
      return Ok(set);
    }
    let mut content = String::new();
    file.read_to_string(&mut content)?;
    let set = Self::from_lines(&content)?;
    drop(content);
    let Some(table) = table else {
      return Ok(set);
    };
    match set.save(&table) {
      Ok(()) => {
        remove_older_tables(list, &table);
        Ok(Self::open(&table).unwrap_or(set))
      }
      Err(e) => {
        // Only the sharing is lost; this worker has its names.
        log::debug!("Domain table not written err=\"{e}\"");
        Ok(set)
      }
    }
  }

  /// One name per line, lowercased and trimmed; blank lines and lines that
  /// start with `#` are skipped.
  pub(crate) fn from_lines(content: &str) -> io::Result<Self> {
    let mut buf: Vec<u8> = Vec::with_capacity(content.len());
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for line in content.lines() {
      if line.starts_with('#') {
        continue;
      }
      let name = line.trim();
      if name.is_empty() {
        continue;
      }
      let start = buf.len();
      if name.is_ascii() {
        buf.extend(name.bytes().map(|b| b.to_ascii_lowercase()));
      } else {
        buf.extend_from_slice(name.to_lowercase().as_bytes());
      }
      spans.push((start, buf.len()));
    }
    let name = |&(start, end): &(usize, usize)| &buf[start..end];
    spans.sort_unstable_by(|a, b| name(a).cmp(name(b)));
    spans.dedup_by(|a, b| name(&*a) == name(&*b));

    let word = |n: usize| {
      u32::try_from(n)
        .map(u32::to_le_bytes)
        .map_err(|_| io::Error::other("the list is larger than 4 GB"))
    };
    let names_len: usize = spans.iter().map(|(start, end)| end - start).sum();
    let mut table = Vec::with_capacity(HEADER + spans.len() * WORD + names_len);
    table.extend_from_slice(MAGIC);
    table.extend_from_slice(&word(spans.len())?);
    table.extend_from_slice(&word(names_len)?);
    let mut at = 0;
    for (start, end) in &spans {
      table.extend_from_slice(&word(at)?);
      at += end - start;
    }
    for span in &spans {
      table.extend_from_slice(name(span));
    }
    Ok(Self {
      count: spans.len(),
      table: table.into(),
    })
  }

  /// `None` when there is no table at `path`, or not a whole one.
  fn open(path: &Path) -> Option<Self> {
    let file = File::open(path).ok()?;
    // SAFETY: a table is written under another name and renamed into place,
    // and nothing changes it afterwards; a list that changed gets a new one.
    let map = unsafe { memmap2::Mmap::map(&file) }.ok()?;
    Self::from_table(Bytes::from_owner(map))
  }

  fn from_table(table: Bytes) -> Option<Self> {
    if !table.starts_with(MAGIC) {
      return None;
    }
    let count = read_word(&table, MAGIC.len())?;
    let names_len = read_word(&table, MAGIC.len() + WORD)?;
    let expected = count
      .checked_mul(WORD)?
      .checked_add(HEADER)?
      .checked_add(names_len)?;
    (table.len() == expected).then_some(Self { table, count })
  }

  fn save(&self, path: &Path) -> io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(&self.table)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
  }

  pub(crate) fn len(&self) -> usize {
    self.count
  }

  pub(crate) fn is_empty(&self) -> bool {
    self.count == 0
  }

  pub(crate) fn name(&self, index: usize) -> &[u8] {
    let names = HEADER + self.count * WORD;
    let start_of = |index: usize| read_word(&self.table, HEADER + index * WORD);
    let start = start_of(index).map(|start| names + start);
    let end = if index + 1 < self.count {
      start_of(index + 1).map(|end| names + end)
    } else {
      Some(self.table.len())
    };
    start
      .zip(end)
      .and_then(|(start, end)| self.table.get(start..end))
      .unwrap_or_default()
  }

  pub(crate) fn contains(&self, name: &str) -> bool {
    let needle = name.as_bytes();
    let (mut low, mut high) = (0, self.count);
    while low < high {
      let mid = low + (high - low) / 2;
      match self.name(mid).cmp(needle) {
        std::cmp::Ordering::Less => low = mid + 1,
        std::cmp::Ordering::Greater => high = mid,
        std::cmp::Ordering::Equal => return true,
      }
    }
    false
  }
}

fn read_word(table: &[u8], at: usize) -> Option<usize> {
  let bytes = table.get(at..at + WORD)?;
  Some(u32::from_le_bytes(bytes.try_into().ok()?) as usize)
}

/// Where a list's table is kept. Only the app's own lists get one: a list
/// from anywhere else is read as it is and nothing is written beside it.
fn table_path(list: &Path, metadata: &Metadata) -> Option<PathBuf> {
  if list.parent()? != crate::app_dirs::dns_blocklist_dir() {
    return None;
  }
  let changed = metadata
    .modified()
    .ok()?
    .duration_since(std::time::UNIX_EPOCH)
    .ok()?
    .as_nanos();
  let name = list.file_name()?.to_str()?;
  Some(list.with_file_name(format!("{name}.{}-{changed}.{EXTENSION}", metadata.len())))
}

/// A worker that still has an older table mapped keeps it until it exits.
fn remove_older_tables(list: &Path, current: &Path) {
  let Some((folder, name)) = list
    .parent()
    .zip(list.file_name().and_then(|name| name.to_str()))
  else {
    return;
  };
  let Ok(entries) = std::fs::read_dir(folder) else {
    return;
  };
  let prefix = format!("{name}.");
  for path in entries.flatten().map(|entry| entry.path()) {
    let is_table = path.extension().is_some_and(|ext| ext == EXTENSION)
      && path
        .file_name()
        .and_then(|file| file.to_str())
        .is_some_and(|file| file.starts_with(&prefix));
    if is_table && path != current {
      // Windows refuses while a worker has it open; the next update tries
      // again.
      let _ = std::fs::remove_file(&path);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  struct Lists {
    dir: tempfile::TempDir,
    _guard: crate::app_dirs::TestDirGuard,
  }

  impl Lists {
    fn new() -> Self {
      let dir = tempfile::tempdir().unwrap();
      let guard = crate::app_dirs::set_test_cache_dir(dir.path().to_path_buf());
      std::fs::create_dir_all(crate::app_dirs::dns_blocklist_dir()).unwrap();
      Self { dir, _guard: guard }
    }

    fn write(&self, content: &str) -> PathBuf {
      let list = crate::app_dirs::dns_blocklist_dir().join("light.txt");
      std::fs::write(&list, content).unwrap();
      list
    }
  }

  fn tables() -> Vec<PathBuf> {
    std::fs::read_dir(crate::app_dirs::dns_blocklist_dir())
      .unwrap()
      .flatten()
      .map(|entry| entry.path())
      .filter(|path| path.extension().is_some_and(|ext| ext == EXTENSION))
      .collect()
  }

  fn names(set: &DomainSet) -> Vec<String> {
    (0..set.len())
      .map(|i| String::from_utf8(set.name(i).to_vec()).unwrap())
      .collect()
  }

  #[test]
  fn the_set_is_sorted_deduplicated_and_lowercase() {
    let set = DomainSet::from_lines(
      "b.example\n# comment\n  A.Example  \nb.example\n\n \n # kept as a name\nÉCOLE.fr\n",
    )
    .unwrap();
    assert_eq!(
      names(&set),
      ["# kept as a name", "a.example", "b.example", "école.fr"]
    );
    assert!(set.contains("a.example"));
    assert!(set.contains("école.fr"));
    assert!(!set.contains("A.Example"), "lookups take lowercase names");
    assert!(!set.contains("example"));
    assert!(!set.contains(""));
    assert!(!DomainSet::default().contains("a.example"));
  }

  #[test]
  fn the_set_finds_every_name_and_nothing_between_them() {
    let all: Vec<String> = (0..2000).map(|i| format!("host{i:05}.example")).collect();
    let set = DomainSet::from_lines(&all.join("\n")).unwrap();
    assert_eq!(set.len(), all.len());
    for name in &all {
      assert!(set.contains(name), "{name}");
      assert!(!set.contains(&format!("{name}x")));
      assert!(!set.contains(&name[1..]));
    }
  }

  #[test]
  fn the_second_worker_reads_the_table_the_first_one_wrote() {
    let lists = Lists::new();
    let list = lists.write("tracker.net\nads.example\n");

    let first = DomainSet::load(&list).unwrap();
    let written = tables();
    assert_eq!(written.len(), 1);
    let shared = DomainSet::open(&written[0]).expect("a whole table");
    let second = DomainSet::load(&list).unwrap();

    assert_eq!(names(&first), ["ads.example", "tracker.net"]);
    assert_eq!(names(&shared), names(&first));
    assert_eq!(names(&second), names(&first));
  }

  #[test]
  fn an_updated_list_is_read_again() {
    let lists = Lists::new();
    let list = lists.write("old.example\n");
    assert!(DomainSet::load(&list).unwrap().contains("old.example"));

    let list = lists.write("new-name.example\n");
    let set = DomainSet::load(&list).unwrap();

    assert_eq!(names(&set), ["new-name.example"]);
    assert_eq!(tables().len(), 1, "the older table is removed");
  }

  #[test]
  fn a_damaged_table_is_built_again() {
    let lists = Lists::new();
    let list = lists.write("tracker.net\nads.example\n");
    DomainSet::load(&list).unwrap();
    let table = tables().remove(0);
    let whole = std::fs::read(&table).unwrap();
    for damaged in [&[][..], b"something else", &whole[..whole.len() - 1]] {
      std::fs::write(&table, damaged).unwrap();
      let set = DomainSet::load(&list).unwrap();
      assert_eq!(names(&set), ["ads.example", "tracker.net"]);
    }
    assert_eq!(std::fs::read(&table).unwrap(), whole);
  }

  #[test]
  fn a_list_from_elsewhere_gets_nothing_written_beside_it() {
    let lists = Lists::new();
    let folder = lists.dir.path().join("elsewhere");
    std::fs::create_dir_all(&folder).unwrap();
    let list = folder.join("mine.txt");
    std::fs::write(&list, "a.example\n").unwrap();

    assert!(DomainSet::load(&list).unwrap().contains("a.example"));
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
  }

  #[test]
  fn an_empty_list_is_an_empty_set() {
    let lists = Lists::new();
    let list = lists.write("# nothing yet\n");
    assert!(DomainSet::load(&list).unwrap().is_empty());
    assert!(DomainSet::load(&list).unwrap().is_empty());
  }

  #[test]
  fn a_missing_list_is_an_error() {
    let lists = Lists::new();
    assert!(DomainSet::load(&lists.dir.path().join("none.txt")).is_err());
  }
}
