//! Single fonts out of a Camoufox archive on the web (fork).
//!
//! A macOS update can take a font away that Owl deleted from the build because
//! this Mac had it (`bundled_fonts.rs`). The archive is a zip of some 700 MB, and
//! a zip can be read in pieces: its list of files, then the fonts themselves.
//! Each font is checked against the digest it had in the installed build.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;

/// How much of the archive one request asks for.
const PIECE: u64 = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(60);

/// A file on the web, read through range requests. Only for a thread that may
/// block.
struct RemoteFile {
  client: reqwest::Client,
  runtime: tokio::runtime::Handle,
  url: String,
  length: u64,
  position: u64,
  /// The piece read last, and where it starts.
  piece: (u64, Vec<u8>),
}

impl RemoteFile {
  fn open(
    client: reqwest::Client,
    runtime: tokio::runtime::Handle,
    url: &str,
  ) -> std::io::Result<Self> {
    let mut file = Self {
      client,
      runtime,
      url: url.to_string(),
      length: 1,
      position: 0,
      piece: (0, Vec::new()),
    };
    file.length = file.request(0, 1)?.0;
    Ok(file)
  }

  /// The length of the whole file and the bytes from `start` on, `count` of
  /// them at most.
  fn request(&self, start: u64, count: u64) -> std::io::Result<(u64, Vec<u8>)> {
    let range = format!("bytes={start}-{}", start + count - 1);
    self.runtime.block_on(async {
      let response = self
        .client
        .get(&self.url)
        .header(reqwest::header::RANGE, range)
        .send()
        .await
        .map_err(std::io::Error::other)?;
      if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        return Err(std::io::Error::other(format!(
          "no part of the archive, status={}",
          response.status().as_u16()
        )));
      }
      let length = response
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix(&format!("bytes {start}-")))
        .and_then(|value| value.rsplit('/').next()?.parse().ok())
        .ok_or_else(|| std::io::Error::other("another part of the archive than asked for"))?;
      let bytes = response.bytes().await.map_err(std::io::Error::other)?;
      if bytes.is_empty() || bytes.len() as u64 > count {
        return Err(std::io::Error::other(
          "a part of the archive of another size",
        ));
      }
      Ok((length, bytes.to_vec()))
    })
  }
}

impl Read for RemoteFile {
  fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
    if self.position >= self.length || buffer.is_empty() {
      return Ok(0);
    }
    let (start, held) = (self.piece.0, self.piece.1.len() as u64);
    if self.position < start || self.position >= start + held {
      let count = PIECE.min(self.length - self.position);
      self.piece = (self.position, self.request(self.position, count)?.1);
    }
    let available = &self.piece.1[(self.position - self.piece.0) as usize..];
    let read = available.len().min(buffer.len());
    buffer[..read].copy_from_slice(&available[..read]);
    self.position += read as u64;
    Ok(read)
  }
}

impl Seek for RemoteFile {
  fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
    let target = match to {
      SeekFrom::Start(position) => Some(position),
      SeekFrom::End(offset) => self.length.checked_add_signed(offset),
      SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
    };
    self.position = target.ok_or(std::io::ErrorKind::InvalidInput)?;
    Ok(self.position)
  }
}

/// Writes the `wanted` fonts (file name and SHA-256) of the archive at `url`
/// into `into` and names those that arrived whole. An error when none did.
pub async fn fetch(
  url: &str,
  wanted: Vec<(String, String)>,
  into: &Path,
) -> Result<Vec<String>, String> {
  let client = reqwest::Client::builder()
    .connect_timeout(TIMEOUT)
    .timeout(TIMEOUT)
    .build()
    .map_err(|e| e.to_string())?;
  let runtime = tokio::runtime::Handle::current();
  let (url, into) = (url.to_string(), into.to_path_buf());
  tokio::task::spawn_blocking(move || {
    let file = RemoteFile::open(client, runtime, &url).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut fetched = Vec::new();
    let mut last_error = String::new();
    for (name, sha256) in wanted {
      match take(&mut archive, &name, &sha256, &into) {
        Ok(()) => fetched.push(name),
        Err(e) => last_error = format!("{name}: {e}"),
      }
    }
    if fetched.is_empty() {
      return Err(last_error);
    }
    if !last_error.is_empty() {
      log::warn!("Camoufox font not restored err=\"{last_error}\"");
    }
    Ok(fetched)
  })
  .await
  .map_err(|e| e.to_string())?
}

fn take(
  archive: &mut zip::ZipArchive<RemoteFile>,
  name: &str,
  sha256: &str,
  into: &Path,
) -> Result<(), String> {
  let suffix = format!("fonts/{name}");
  let entry = archive
    .file_names()
    .filter_map(Result::ok)
    .find(|entry| {
      entry
        .strip_suffix(&suffix)
        .is_some_and(|before| before.is_empty() || before.ends_with('/'))
    })
    .map(|entry| entry.into_owned())
    .ok_or("not in the archive")?;
  let mut font = archive.by_name(&entry).map_err(|e| e.to_string())?;
  let path = into.join(name);
  let mut written = std::fs::File::create(&path).map_err(|e| e.to_string())?;
  std::io::copy(&mut font, &mut written).map_err(|e| e.to_string())?;
  drop(written);
  let digest = crate::checksum::sha256_file(&path).map_err(|e| e.to_string())?;
  if digest != sha256 {
    return Err("not the font this build had".to_string());
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::io::Write;
  use wiremock::matchers::method;
  use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

  /// Serves the parts of a file a request names, as GitHub does.
  struct Parts(Vec<u8>);

  impl Respond for Parts {
    fn respond(&self, request: &Request) -> ResponseTemplate {
      let range = request
        .headers
        .get("range")
        .and_then(|value| value.to_str().ok()?.strip_prefix("bytes=")?.split_once('-'))
        .and_then(|(from, to)| Some((from.parse().ok()?, to.parse().ok()?)));
      let Some((from, to)): Option<(usize, usize)> = range else {
        return ResponseTemplate::new(200).set_body_bytes(self.0.clone());
      };
      let to = to.min(self.0.len() - 1);
      ResponseTemplate::new(206)
        .insert_header(
          "content-range",
          format!("bytes {from}-{to}/{}", self.0.len()),
        )
        .set_body_bytes(&self.0[from..=to])
    }
  }

  /// Bytes that do not compress, so an archive of them has many pieces.
  fn noise(seed: u64, length: usize) -> Vec<u8> {
    let mut state = seed;
    std::iter::repeat_with(|| {
      state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
      (state >> 56) as u8
    })
    .take(length)
    .collect()
  }

  fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in files {
      writer
        .start_file(*name, zip::write::SimpleFileOptions::default())
        .unwrap();
      writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
  }

  fn sha256(bytes: &[u8]) -> String {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("f");
    std::fs::write(&path, bytes).unwrap();
    crate::checksum::sha256_file(&path).unwrap()
  }

  #[tokio::test(flavor = "multi_thread")]
  async fn one_font_comes_without_the_rest_of_the_archive() {
    let (big, font) = (noise(1, 9 << 20), noise(2, 3 << 20));
    let server = MockServer::start().await;
    Mock::given(method("GET"))
      .respond_with(Parts(archive(&[
        ("Camoufox.app/Contents/MacOS/XUL", &big),
        ("Camoufox.app/Contents/Resources/fonts/42__SFNS.ttf", &font),
        (
          "Camoufox.app/Contents/Resources/fonts/2__SFNS.ttf",
          b"another",
        ),
      ])))
      .mount(&server)
      .await;
    let into = tempfile::tempdir().unwrap();

    let wanted = vec![("42__SFNS.ttf".to_string(), sha256(&font))];
    let fetched = fetch(&server.uri(), wanted, into.path()).await.unwrap();

    assert_eq!(fetched, ["42__SFNS.ttf"]);
    assert_eq!(
      std::fs::read(into.path().join("42__SFNS.ttf")).unwrap(),
      font
    );
    let served: usize = server
      .received_requests()
      .await
      .unwrap()
      .iter()
      .filter_map(|r| {
        let (from, to) = r
          .headers
          .get("range")?
          .to_str()
          .ok()?
          .strip_prefix("bytes=")?
          .split_once('-')?;
        Some(to.parse::<usize>().ok()? - from.parse::<usize>().ok()? + 1)
      })
      .sum();
    assert!(served < 6 << 20, "served {served}");
  }

  #[tokio::test(flavor = "multi_thread")]
  async fn a_font_that_is_not_the_one_deleted_is_refused() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
      .respond_with(Parts(archive(&[("fonts/1__A.ttf", b"other bytes")])))
      .mount(&server)
      .await;
    let into = tempfile::tempdir().unwrap();
    let wanted = vec![("1__A.ttf".to_string(), sha256(b"the bytes"))];
    assert!(fetch(&server.uri(), wanted, into.path()).await.is_err());
  }

  #[tokio::test(flavor = "multi_thread")]
  async fn a_server_that_only_sends_whole_files_is_an_error() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
      .respond_with(ResponseTemplate::new(200).set_body_bytes(b"everything"))
      .mount(&server)
      .await;
    let into = tempfile::tempdir().unwrap();
    let wanted = vec![("1__A.ttf".to_string(), String::new())];
    assert!(fetch(&server.uri(), wanted, into.path()).await.is_err());
  }
}
