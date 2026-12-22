//! How much an archive may unpack to (fork).
//!
//! An archive says little about what it holds: a small file can unpack to
//! enough to fill the disk. Every unpacker counts what it writes against a
//! budget and stops there.

use std::io::{self, Read, Write};

const GIB: u64 = 1024 * 1024 * 1024;
/// Browser data and executables compress a few times over; an archive that
/// unpacks to more than this many times its size holds something else.
const MAX_RATIO: u64 = 100;
const MAX_ARCHIVE_FILES: usize = 1_000_000;

pub struct UnpackBudget {
  bytes_left: u64,
  files_left: usize,
}

impl UnpackBudget {
  pub fn new(bytes: u64, files: usize) -> Self {
    Self {
      bytes_left: bytes,
      files_left: files,
    }
  }

  /// For an archive of `archive_bytes`: a small one may still unpack to 1 GiB.
  pub fn for_archive(archive_bytes: u64) -> Self {
    Self::new(
      archive_bytes.saturating_mul(MAX_RATIO).max(GIB),
      MAX_ARCHIVE_FILES,
    )
  }

  /// Counts one more file or folder.
  pub fn entry(&mut self) -> io::Result<()> {
    self.files_left = self
      .files_left
      .checked_sub(1)
      .ok_or_else(|| exceeded("the archive holds too many files"))?;
    Ok(())
  }

  /// Counts `bytes` that are about to be written.
  pub fn spend(&mut self, bytes: u64) -> io::Result<()> {
    self.bytes_left = self
      .bytes_left
      .checked_sub(bytes)
      .ok_or_else(|| exceeded("the archive unpacks to too much data"))?;
    Ok(())
  }

  /// `io::copy` within the budget. What the archive says about an entry's size
  /// is not trusted: the bytes are counted as they come.
  pub fn copy<R: Read, W: Write>(&mut self, from: &mut R, to: &mut W) -> io::Result<u64> {
    let copied = io::copy(&mut from.take(self.bytes_left.saturating_add(1)), to)?;
    self.spend(copied)?;
    Ok(copied)
  }
}

fn exceeded(what: &str) -> io::Error {
  io::Error::other(what.to_string())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn copying_stops_at_the_budget_whatever_the_source_holds() {
    let mut budget = UnpackBudget::new(10, 5);
    let mut out = Vec::new();
    assert_eq!(budget.copy(&mut &b"123456"[..], &mut out).unwrap(), 6);
    assert!(budget.copy(&mut io::repeat(0), &mut out).is_err());
    assert!(out.len() <= 6 + 5, "{} bytes were written", out.len());
  }

  #[test]
  fn an_archive_may_fill_its_budget_exactly() {
    let mut budget = UnpackBudget::new(6, 1);
    budget.entry().unwrap();
    assert_eq!(
      budget.copy(&mut &b"123456"[..], &mut io::sink()).unwrap(),
      6
    );
    assert_eq!(budget.copy(&mut io::empty(), &mut io::sink()).unwrap(), 0);
    assert!(budget.spend(1).is_err());
    assert!(budget.entry().is_err());
  }

  #[test]
  fn the_budget_of_an_archive_follows_its_size() {
    assert_eq!(UnpackBudget::for_archive(1_000).bytes_left, GIB);
    assert_eq!(UnpackBudget::for_archive(GIB).bytes_left, GIB * MAX_RATIO);
    assert_eq!(UnpackBudget::for_archive(u64::MAX).bytes_left, u64::MAX);
  }
}
