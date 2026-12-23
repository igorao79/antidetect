//! The bundled fonts of the Camoufox build: without those this Mac has itself,
//! and the largest family compressed.
//!
//! Camoufox carries the fonts of every OS it can pose as (`Resources/fonts`,
//! activated by `gfx.bundled-fonts.activate` in camoufox.cfg), among them its
//! own copies of macOS fonts (SF, Helvetica, Lucida Grande) and of Windows
//! fonts macOS also has (Arial, Georgia, Tahoma), from other versions than the
//! installed ones. A profile posing as another OS shapes text with the bundled
//! file while WebRender draws the glyphs of the installed font of the same name,
//! so the browser's tabs and address bar, and text that falls back to such a
//! font (Cyrillic in Arial), came out as other characters. Those bundled files
//! are deleted (some 850 MB); the installed font serves both. Fonts this Mac
//! does not have stay bundled.
//!
//! What was deleted is written down first, with its digest and the archive the
//! build came from. The check runs once per build, macOS version and version of
//! the check, and when a macOS update took an installed font away,
//! `restore_missing` brings the bundled one back from that archive. In a build
//! whose archive Owl does not know, those fonts are only moved aside.
//!
//! Iosevka (54 files, 513 MB) is stored with the file system's own compression,
//! as macOS keeps its own programs: 330 MB less on the disk, and whoever opens a
//! file reads the same bytes. No fingerprint names it, but it may not go: without
//! it symbols that fall back to another font took over ten times as long, and
//! some came out different. The other fonts stay as they are: with all of them
//! compressed every start took a second or two more of the processor.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Where the check keeps its files and the fonts it cannot delete. Earlier
/// Owls moved all of them here.
const SHADOWED: &str = "fonts-shadowed";
const MARKER: &str = ".owl-checked";
const REMOVED: &str = ".owl-removed.json";
/// Raised when the check finds or does more than before, so builds checked by
/// an earlier one are checked again.
const CHECK_VERSION: u32 = 3;
/// How the file names of the fonts begin that are worth compressing.
const RARE: &str = "iosevka";
/// Where the fonts are compressed.
const PACKED: &str = ".owl-packed";
const DITTO: &str = "/usr/bin/ditto";
/// System fonts outside the folders `fontdb` reads: macOS 26 keeps PingFang,
/// the Chinese and Japanese fallback, here, and the bundled copy of it drew
/// those scripts as other characters.
const RESERVED_SYSTEM_FONTS: &str =
  "/System/Library/PrivateFrameworks/FontServices.framework/Resources/Reserved";

fn macos_build() -> String {
  std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist")
    .ok()
    .and_then(|plist| {
      let after = plist.split("<key>ProductBuildVersion</key>").nth(1)?;
      let value = after.split("<string>").nth(1)?.split("</string>").next()?;
      Some(value.trim().to_string())
    })
    .unwrap_or_default()
}

/// The fonts of this Mac: their PostScript names and lowercased file names.
/// Hidden system fonts (`.SFNS-Regular`) are only found by their files.
#[derive(Debug, Default)]
struct Installed {
  names: HashSet<String>,
  files: HashSet<String>,
}

impl Installed {
  fn read() -> Self {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    db.load_fonts_dir(RESERVED_SYSTEM_FONTS);
    let mut installed = Self::default();
    for face in db.faces() {
      installed.names.insert(face.post_script_name.clone());
      if let fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) = &face.source {
        if let Some(name) = path.file_name() {
          installed
            .files
            .insert(name.to_string_lossy().to_lowercase());
        }
      }
    }
    installed
  }

  /// Whether this Mac has the font of a bundled file.
  fn has(&self, bundled: &str, names: &[String]) -> bool {
    self
      .files
      .contains(&original_file_name(bundled).to_lowercase())
      || names.iter().any(|name| self.names.contains(name))
  }
}

/// A bundled font that was deleted because this Mac has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Removed {
  file: String,
  sha256: String,
  names: Vec<String>,
  /// This Mac no longer has the font, so the bundled one has to come back.
  #[serde(default)]
  missing: bool,
}

/// The bundled fonts that are gone from a build.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Record {
  /// The zip the build was installed from.
  archive: String,
  fonts: Vec<Removed>,
}

/// The file name Camoufox stored a font under, without its `<n>__` prefix.
fn original_file_name(bundled: &str) -> &str {
  match bundled.split_once("__") {
    Some((index, name)) if index.chars().all(|c| c.is_ascii_digit()) => name,
    _ => bundled,
  }
}

fn postscript_names(font: &Path) -> Vec<String> {
  let mut db = fontdb::Database::new();
  if db.load_font_file(font).is_err() {
    return Vec::new();
  }
  db.faces()
    .map(|face| face.post_script_name.clone())
    .collect()
}

/// The fonts in a folder, with their names. Owl's own files start with a dot.
fn font_files(dir: &Path) -> std::io::Result<Vec<(String, PathBuf)>> {
  let mut fonts = Vec::new();
  for entry in std::fs::read_dir(dir)? {
    let path = entry?.path();
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string()) else {
      continue;
    };
    if path.is_file() && !name.starts_with('.') {
      fonts.push((name, path));
    }
  }
  Ok(fonts)
}

/// An error for one that cannot be read: without it nobody knows what the build
/// lacks, so nothing may write another over it.
fn read_record(resources: &Path) -> std::io::Result<Record> {
  match std::fs::read(resources.join(SHADOWED).join(REMOVED)) {
    Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Record::default()),
    Err(e) => Err(e),
  }
}

fn write_record(resources: &Path, record: &Record) -> std::io::Result<()> {
  let path = resources.join(SHADOWED).join(REMOVED);
  super::write_atomically(&path, serde_json::to_vec(record)?)?;
  // On the disk before the fonts it lists go.
  std::fs::File::open(path)?.sync_all()
}

/// What a check did to a build.
#[derive(Debug, Default, PartialEq, Eq)]
struct Trimmed {
  deleted: usize,
  /// Not deleted, because there is no archive to bring them back from.
  aside: usize,
  /// Deleted earlier, and this Mac lacks them now.
  missing: usize,
}

/// Take the bundled fonts `installed` has out of a build. `archive` is where the
/// build came from, when that is known.
fn trim(
  resources: &Path,
  installed: &Installed,
  archive: Option<&str>,
) -> std::io::Result<Trimmed> {
  let fonts = resources.join("fonts");
  let shadowed = resources.join(SHADOWED);
  std::fs::create_dir_all(&shadowed)?;
  // Moved aside earlier, maybe under another macOS version.
  for (name, path) in font_files(&shadowed)? {
    std::fs::rename(path, fonts.join(name))?;
  }

  let earlier = read_record(resources)?;
  let archive = archive.unwrap_or(&earlier.archive).to_string();
  let mut removed: Vec<Removed> = earlier
    .fonts
    .into_iter()
    .filter(|font| !fonts.join(&font.file).exists())
    .map(|font| Removed {
      missing: !installed.has(&font.file, &font.names),
      ..font
    })
    .collect();
  let mut trimmed = Trimmed {
    missing: removed.iter().filter(|font| font.missing).count(),
    ..Default::default()
  };
  let mut doomed = Vec::new();
  for (name, path) in font_files(&fonts)? {
    let names = postscript_names(&path);
    if !installed.has(&name, &names) {
      continue;
    }
    if archive.is_empty() {
      std::fs::rename(&path, shadowed.join(&name))?;
      trimmed.aside += 1;
      continue;
    }
    let sha256 = crate::checksum::sha256_file(&path).map_err(std::io::Error::other)?;
    removed.push(Removed {
      file: name,
      sha256,
      names,
      missing: false,
    });
    doomed.push(path);
  }
  // Written down before the first one goes, so none is ever lost unrecorded.
  let record = Record {
    archive,
    fonts: removed,
  };
  write_record(resources, &record)?;
  for path in &doomed {
    std::fs::remove_file(path)?;
  }
  trimmed.deleted = doomed.len();
  Ok(trimmed)
}

/// Store the fonts hardly any page draws with compressed, one after the other: a
/// browser that has a font open keeps the file it opened.
fn compress(resources: &Path) -> std::io::Result<()> {
  // One name, so that what an interrupted run left behind goes with the next.
  let staged = resources.join(SHADOWED).join(PACKED);
  if staged.exists() {
    std::fs::remove_dir_all(&staged)?;
  }
  let packed = pack_into(&staged, &resources.join("fonts"));
  let cleared = std::fs::remove_dir_all(&staged);
  packed.and(cleared)
}

fn pack_into(staged: &Path, fonts: &Path) -> std::io::Result<()> {
  std::fs::create_dir_all(staged)?;
  for (name, font) in font_files(fonts)? {
    if !original_file_name(&name).to_lowercase().starts_with(RARE) {
      continue;
    }
    let packed = staged.join(name);
    let output = Command::new(DITTO)
      .args(["--noclone", "--hfsCompression"])
      .args([&font, &packed])
      .stdin(Stdio::null())
      .output()?;
    if !output.status.success() {
      let said = String::from_utf8_lossy(&output.stderr);
      return Err(std::io::Error::other(said.trim().to_string()));
    }
    if packed.metadata()?.len() != font.metadata()?.len() {
      return Err(std::io::Error::other("a compressed font is not whole"));
    }
    std::fs::rename(packed, font)?;
  }
  Ok(())
}

/// The archive of the build at `executable`, from the folder it is installed
/// in (`camoufox/<version>/Camoufox.app`).
fn archive_of(executable: &Path) -> Option<String> {
  let bundle = executable
    .ancestors()
    .find(|dir| dir.extension().is_some_and(|extension| extension == "app"))?;
  let version = bundle.parent()?.file_name()?.to_str()?;
  let archive = crate::api_client::ApiClient::camoufox_archive(version)?;
  Some(archive.url)
}

fn font_resources(executable: &Path) -> Option<PathBuf> {
  super::resources_dir(executable).filter(|resources| resources.join("fonts").is_dir())
}

/// Take the bundled fonts this Mac does without out of the build at
/// `executable` and compress the rare ones. Blocking: it reads every bundled and
/// installed font the first time a build runs on a macOS version.
pub fn slim(executable: &Path) {
  let Some(resources) = font_resources(executable) else {
    return;
  };
  let marker = resources.join(SHADOWED).join(MARKER);
  let build = format!("{} check {CHECK_VERSION}", macos_build());
  if std::fs::read_to_string(&marker).is_ok_and(|done| done.lines().next() == Some(&build)) {
    return;
  }
  let started = std::time::Instant::now();
  let archive = archive_of(executable);
  match trim(&resources, &Installed::read(), archive.as_deref()).and_then(|trimmed| {
    // The fonts work as they are, too.
    if let Err(e) = compress(&resources) {
      log::warn!("Camoufox fonts not compressed err=\"{e}\"");
    }
    std::fs::write(&marker, &build)?;
    Ok(trimmed)
  }) {
    Ok(trimmed) => log::info!(
      "Camoufox spare fonts deleted count={} moved_aside={} to_restore={} elapsed_ms={}",
      trimmed.deleted,
      trimmed.aside,
      trimmed.missing,
      started.elapsed().as_millis()
    ),
    Err(e) => log::warn!("Camoufox spare fonts not deleted err=\"{e}\""),
  }
}

/// Put `fetched` fonts from `from` back into the build and drop them from the
/// record. The marker changes with them, so the per-profile apps are made anew.
fn put_back(resources: &Path, from: &Path, fetched: &[String]) -> std::io::Result<()> {
  for name in fetched {
    std::fs::rename(from.join(name), resources.join("fonts").join(name))?;
  }
  let mut record = read_record(resources)?;
  record.fonts.retain(|font| !fetched.contains(&font.file));
  write_record(resources, &record)?;
  let marker = resources.join(SHADOWED).join(MARKER);
  let checked = std::fs::read_to_string(&marker)?;
  let build = checked.lines().next().unwrap_or_default();
  std::fs::write(&marker, format!("{build}\nrestored {}", fetched.join(", ")))
}

/// Bring back the bundled fonts a macOS update took the installed ones of,
/// from the build's archive. Nothing to do on almost every start.
pub async fn restore_missing(executable: &Path) -> Result<usize, String> {
  let Some(resources) = font_resources(executable) else {
    return Ok(0);
  };
  let record = read_record(&resources).map_err(|e| e.to_string())?;
  let wanted: Vec<(String, String)> = record
    .fonts
    .into_iter()
    .filter(|font| font.missing)
    .map(|font| (font.file, font.sha256))
    .collect();
  if wanted.is_empty() {
    return Ok(0);
  }
  // Beside the fonts, so putting one back is a rename.
  let staged = resources.join(SHADOWED).join(".owl-restoring");
  let result = async {
    std::fs::create_dir_all(&staged).map_err(|e| e.to_string())?;
    let fetched = super::font_archive::fetch(&record.archive, wanted, &staged).await?;
    let count = fetched.len();
    let (resources, from) = (resources.clone(), staged.clone());
    tokio::task::spawn_blocking(move || {
      super::profile_app::with_build_lock(|| put_back(&resources, &from, &fetched))
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    Ok(count)
  }
  .await;
  if let Err(e) = std::fs::remove_dir_all(&staged) {
    log::debug!("Font restore folder not removed err=\"{e}\"");
  }
  result
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reads_the_name_camoufox_stored_a_font_under() {
    assert_eq!(original_file_name("42__SFNS.ttf"), "SFNS.ttf");
    assert_eq!(
      original_file_name("944__Arial Narrow Italic.ttf"),
      "Arial Narrow Italic.ttf"
    );
    assert_eq!(original_file_name("PingFang.ttc"), "PingFang.ttc");
    assert_eq!(
      original_file_name("openadd-C059-Italic.t1"),
      "openadd-C059-Italic.t1"
    );
  }

  fn installed(files: &[&str]) -> Installed {
    Installed {
      files: files.iter().map(|f| f.to_string()).collect(),
      ..Default::default()
    }
  }

  const ARCHIVE: Option<&str> = Some("https://example.test/build.zip");

  fn deleted(count: usize) -> Trimmed {
    Trimmed {
      deleted: count,
      ..Default::default()
    }
  }

  fn build_with(fonts: &[(&str, &[u8])]) -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let resources = root.path().to_path_buf();
    std::fs::create_dir_all(resources.join("fonts")).unwrap();
    for (name, bytes) in fonts {
      std::fs::write(resources.join("fonts").join(name), bytes).unwrap();
    }
    (root, resources)
  }

  fn fonts_in(resources: &Path) -> Vec<String> {
    let mut names: Vec<String> = font_files(&resources.join("fonts"))
      .unwrap()
      .into_iter()
      .map(|(name, _)| name)
      .collect();
    names.sort();
    names
  }

  #[test]
  fn deletes_the_fonts_this_mac_has_and_writes_them_down() {
    let (_root, resources) = build_with(&[
      ("42__SFNS.ttf", b"interface"),
      ("110__calibriz.ttf", b"calibri"),
    ]);

    assert_eq!(
      trim(&resources, &installed(&["sfns.ttf"]), ARCHIVE).unwrap(),
      deleted(1)
    );

    assert_eq!(fonts_in(&resources), ["110__calibriz.ttf"]);
    let removed = read_record(&resources).unwrap().fonts;
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].file, "42__SFNS.ttf");
    assert!(!removed[0].missing);
    assert_eq!(removed[0].sha256.len(), 64);
  }

  #[test]
  fn a_font_the_next_macos_lacks_is_marked_to_come_back() {
    let (_root, resources) = build_with(&[("42__SFNS.ttf", b"a"), ("43__Arial.ttf", b"b")]);
    trim(&resources, &installed(&["sfns.ttf", "arial.ttf"]), ARCHIVE).unwrap();

    assert_eq!(
      trim(&resources, &installed(&["arial.ttf"]), ARCHIVE).unwrap(),
      Trimmed {
        missing: 1,
        ..Default::default()
      }
    );
    let missing: Vec<String> = read_record(&resources)
      .unwrap()
      .fonts
      .into_iter()
      .filter(|font| font.missing)
      .map(|font| font.file)
      .collect();
    assert_eq!(missing, ["42__SFNS.ttf"]);

    // And no longer once macOS has it again.
    assert_eq!(
      trim(&resources, &installed(&["sfns.ttf", "arial.ttf"]), ARCHIVE).unwrap(),
      deleted(0)
    );
  }

  #[test]
  fn a_restored_font_leaves_the_record_and_changes_the_marker() {
    let (_root, resources) = build_with(&[("42__SFNS.ttf", b"a"), ("43__Arial.ttf", b"b")]);
    trim(&resources, &installed(&["sfns.ttf", "arial.ttf"]), ARCHIVE).unwrap();
    let marker = resources.join(SHADOWED).join(MARKER);
    std::fs::write(&marker, "26C1 check 3").unwrap();
    let staged = tempfile::tempdir_in(&resources).unwrap();
    std::fs::write(staged.path().join("42__SFNS.ttf"), b"a").unwrap();

    put_back(&resources, staged.path(), &["42__SFNS.ttf".to_string()]).unwrap();

    assert_eq!(fonts_in(&resources), ["42__SFNS.ttf"]);
    let left: Vec<String> = read_record(&resources)
      .unwrap()
      .fonts
      .into_iter()
      .map(|font| font.file)
      .collect();
    assert_eq!(left, ["43__Arial.ttf"]);
    let marked = std::fs::read_to_string(&marker).unwrap();
    assert_eq!(marked.lines().next(), Some("26C1 check 3"));
    assert_ne!(marked, "26C1 check 3");
  }

  #[test]
  fn a_font_with_no_archive_to_come_back_from_is_only_moved_aside() {
    let (_root, resources) = build_with(&[("42__SFNS.ttf", b"a"), ("43__Arial.ttf", b"b")]);
    let trimmed = trim(&resources, &installed(&["sfns.ttf"]), None).unwrap();
    assert_eq!((trimmed.deleted, trimmed.aside), (0, 1));
    assert_eq!(fonts_in(&resources), ["43__Arial.ttf"]);

    // The next macOS has it no more.
    trim(&resources, &installed(&[]), None).unwrap();
    assert_eq!(fonts_in(&resources), ["42__SFNS.ttf", "43__Arial.ttf"]);
  }

  #[test]
  fn the_archive_is_remembered_when_owl_moves_on_to_another_build() {
    let (_root, resources) = build_with(&[("42__SFNS.ttf", b"a")]);
    trim(&resources, &installed(&["sfns.ttf"]), ARCHIVE).unwrap();
    trim(&resources, &installed(&[]), None).unwrap();
    let record = read_record(&resources).unwrap();
    assert_eq!(Some(record.archive.as_str()), ARCHIVE);
    assert!(record.fonts[0].missing);
  }

  #[test]
  fn an_unreadable_record_is_not_written_over() {
    let (_root, resources) = build_with(&[("42__SFNS.ttf", b"a")]);
    let record = resources.join(SHADOWED).join(REMOVED);
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(&record, "").unwrap();
    assert!(trim(&resources, &installed(&["sfns.ttf"]), ARCHIVE).is_err());
    assert_eq!(fonts_in(&resources), ["42__SFNS.ttf"]);
    assert_eq!(std::fs::read(&record).unwrap(), b"");
  }

  #[test]
  fn compressed_fonts_read_the_same_and_take_less_room() {
    use std::os::unix::fs::MetadataExt;
    let glyphs = b"glyf outline ".repeat(100_000);
    let (_root, resources) = build_with(&[
      ("7__Iosevka-Bold.ttf", &glyphs),
      ("9__segoeui.ttf", &glyphs),
    ]);
    let interrupted = resources.join(SHADOWED).join(PACKED);
    std::fs::create_dir_all(&interrupted).unwrap();
    std::fs::write(interrupted.join("8__old.ttf"), b"x").unwrap();

    compress(&resources).unwrap();

    let room = |name: &str| {
      let font = resources.join("fonts").join(name);
      assert_eq!(std::fs::read(&font).unwrap(), glyphs);
      font.metadata().unwrap().blocks() * 512
    };
    assert!(room("7__Iosevka-Bold.ttf") < glyphs.len() as u64 / 2);
    assert!(room("9__segoeui.ttf") >= glyphs.len() as u64);
    assert_eq!(fonts_in(&resources).len(), 2);
    assert!(!interrupted.exists());
  }

  #[test]
  fn fonts_an_earlier_owl_moved_aside_are_checked_again() {
    let (_root, resources) = build_with(&[]);
    let shadowed = resources.join(SHADOWED);
    std::fs::create_dir_all(&shadowed).unwrap();
    std::fs::write(shadowed.join("42__SFNS.ttf"), b"a").unwrap();
    std::fs::write(shadowed.join("9__Gone.ttf"), b"b").unwrap();
    std::fs::write(shadowed.join(MARKER), "26B1 check 2").unwrap();

    assert_eq!(
      trim(&resources, &installed(&["sfns.ttf"]), ARCHIVE).unwrap(),
      deleted(1)
    );

    assert_eq!(fonts_in(&resources), ["9__Gone.ttf"]);
    assert!(font_files(&shadowed).unwrap().is_empty());
    assert_eq!(read_record(&resources).unwrap().fonts.len(), 1);
  }

  #[test]
  fn a_deletion_that_was_cut_short_is_finished() {
    let (_root, resources) = build_with(&[("42__SFNS.ttf", b"a")]);
    trim(&resources, &installed(&["sfns.ttf"]), ARCHIVE).unwrap();
    std::fs::write(resources.join("fonts/42__SFNS.ttf"), b"a").unwrap();
    assert_eq!(
      trim(&resources, &installed(&["sfns.ttf"]), ARCHIVE).unwrap(),
      deleted(1)
    );
    assert_eq!(read_record(&resources).unwrap().fonts.len(), 1);
  }

  #[test]
  fn finds_this_macs_interface_font() {
    let installed = Installed::read();
    assert!(installed.has("42__SFNS.ttf", &[]));
    if Path::new(RESERVED_SYSTEM_FONTS)
      .join("PingFangUI.ttc")
      .exists()
    {
      assert!(installed.has("PingFangUI.ttc", &[]));
    }
  }

  /// What the check takes out of a real build. Opt-in, and it changes the
  /// build, so give it a copy:
  ///   OWL_TRIM_CAMOUFOX_APP=/copy/of/Camoufox.app cargo test --lib \
  ///     camoufox::bundled_fonts::tests::a_real_build_is_trimmed -- --nocapture
  #[test]
  fn a_real_build_is_trimmed() {
    use std::os::unix::fs::MetadataExt;
    let Some(app) = std::env::var_os("OWL_TRIM_CAMOUFOX_APP") else {
      return;
    };
    let resources = Path::new(&app).join("Contents/Resources");
    let size = |dir: &Path| -> u64 {
      let files = font_files(dir).unwrap_or_default();
      files
        .iter()
        .map(|(_, path)| path.metadata().map_or(0, |m| m.blocks() * 512))
        .sum()
    };
    let megabytes = || (size(&resources.join("fonts")) + size(&resources.join(SHADOWED))) >> 20;
    let before = megabytes();
    let started = std::time::Instant::now();
    slim(&Path::new(&app).join("Contents/MacOS/camoufox"));
    let (after, took) = (megabytes(), started.elapsed());
    let removed = read_record(&resources).unwrap().fonts;
    println!(
      "fonts {before} MB -> {after} MB in {took:?}, recorded {}",
      removed.len()
    );
    assert!(removed.iter().all(|font| !font.missing));
  }
}
