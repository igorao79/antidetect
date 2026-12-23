//! A news site and the counting proxy in front of it, for measuring what a
//! real browser downloads (fork, tests only). `fury::live_test` and
//! `camoufox::live_test` launch the browsers.
//!
//! `OWL_TRAFFIC_MEDIA` is a folder with what the site plays:
//! `ffmpeg -f lavfi -i testsrc2=s=1280x720 -f lavfi -i sine -t 90 -c:v libvpx
//! -b:v 2M -c:a libopus clip.webm` and `ffmpeg -f lavfi -i anoisesrc=a=0.2
//! -t 900 -c:a libopus -b:a 128k audio.webm`. `OWL_IDLE_SECS` (60) is how
//! long a browser is left alone before the page, `OWL_RUNS` (3) how often each
//! setting is measured, `OWL_TRAFFIC_CASE` picks one setting.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub const HOME: &str = "http://news.test/";
/// What is measured: the name, "Save traffic", "Do not load pictures".
const CASES: [(&str, bool, bool); 3] = [
  ("off", false, false),
  ("save traffic", true, false),
  ("no pictures", false, true),
];
/// The page's players: which play, how far they got and how much they hold.
pub const PLAYERS: &str = "[...document.querySelectorAll('video,audio')].map(v => \
  `${v.id}:${v.paused ? 'paused' : 'playing'} at=${v.currentTime.toFixed(1)} \
  held=${v.buffered.length ? v.buffered.end(v.buffered.length - 1).toFixed(0) : 0}s`).join(', ')";
/// The pictures the page shows.
pub const PICTURES_SHOWN: &str = "[...document.images].filter(i => i.naturalWidth > 0).length";
/// Whether pressing play on the video without attributes plays it. The sound
/// device of a busy machine takes seconds to start, and the clock with it.
pub const PRESS_PLAY: &str = "(async v => { await v.play(); \
  for (let i = 0; i < 60 && !v.currentTime; i++) await new Promise(r => setTimeout(r, 250)); \
  return v.currentTime > 0; })(document.querySelector('#plain')).catch(String)";

pub const PICTURES: usize = 12;
const PAGE_TIME: Duration = Duration::from_secs(20);
/// What a decent residential proxy gives, shared by all the site sends.
const BYTES_PER_SECOND: f64 = 2_500_000.0;
const CHUNK: usize = 16 * 1024;

fn number(name: &str, default: u64) -> u64 {
  std::env::var(name)
    .ok()
    .and_then(|value| value.parse().ok())
    .unwrap_or(default)
}

pub fn runs() -> u64 {
  number("OWL_RUNS", 3)
}

/// The settings to measure: `OWL_TRAFFIC_CASE`, or all of them.
pub fn cases() -> impl Iterator<Item = (&'static str, bool, bool)> {
  let only = std::env::var("OWL_TRAFFIC_CASE").ok();
  CASES
    .into_iter()
    .filter(move |(name, ..)| only.as_deref().is_none_or(|only| only == *name))
}

/// Bytes both ways, by path of the site and by host of everything else.
type Counted = BTreeMap<String, u64>;

struct Site {
  counted: Mutex<Counted>,
  /// Held while a chunk is on its way, so that the site has one line.
  line: tokio::sync::Mutex<()>,
  clip: Vec<u8>,
  audio: Vec<u8>,
  pictures: Vec<Vec<u8>>,
}

pub struct Bench {
  pub port: u16,
  site: Arc<Site>,
}

/// A photograph's worth of detail, so that JPEG cannot make it small.
fn picture(seed: u32) -> Vec<u8> {
  let mut state = seed.wrapping_mul(0x9E37_79B9) | 1;
  let image = image::RgbImage::from_fn(600, 400, |x, y| {
    state ^= state << 13;
    state ^= state >> 17;
    state ^= state << 5;
    let grain = (state % 48) as u8;
    image::Rgb([
      (x / 4) as u8 + grain,
      (y / 3) as u8 + grain,
      (seed * 16) as u8 + grain,
    ])
  });
  let mut jpeg = Vec::new();
  image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80)
    .encode_image(&image)
    .unwrap();
  jpeg
}

fn home() -> String {
  let pictures: String = (0..PICTURES)
    .map(|n| format!("<p><img src=/pic{n}.jpg width=600 height=400>"))
    .collect();
  format!(
    r#"<!doctype html><title>news</title>
<link rel=prefetch href=/prefetch.js as=script><link rel=preconnect href=http://preconnect.test>
<link rel=dns-prefetch href=http://dns.test>
<script type=speculationrules>{{"prefetch":[{{"source":"list","urls":["/next.html"],"eagerness":"immediate"}}],
"prerender":[{{"source":"list","urls":["/after.html"],"eagerness":"immediate"}}]}}</script>
<h1>news</h1><video id=muted src=/muted.webm autoplay muted loop playsinline width=640 height=360></video>
<video id=loud src=/loud.webm autoplay width=640 height=360></video>
<video id=preloaded src=/preloaded.webm preload=auto controls></video>
<video id=plain src=/plain.webm controls></video>
<audio id=audio src=/audio.webm preload=auto controls></audio>{pictures}"#
  )
}

impl Site {
  fn count(&self, what: &str, bytes: usize) {
    *self
      .counted
      .lock()
      .unwrap()
      .entry(what.to_string())
      .or_default() += bytes as u64;
  }

  fn body(&self, path: &str) -> (&'static str, Vec<u8>) {
    let page = |filler: usize| [b"<!doctype html><p>".to_vec(), vec![b'x'; filler]].concat();
    if path == "/" {
      ("text/html", home().into_bytes())
    } else if path == "/audio.webm" {
      ("audio/webm", self.audio.clone())
    } else if path.ends_with(".webm") {
      ("video/webm", self.clip.clone())
    } else if let Some(n) = path
      .strip_prefix("/pic")
      .and_then(|rest| rest.strip_suffix(".jpg"))
      .and_then(|n| n.parse::<usize>().ok())
    {
      ("image/jpeg", self.pictures[n].clone())
    } else if path == "/prefetch.js" {
      ("text/javascript", vec![b'/'; 400_000])
    } else if path == "/next.html" || path == "/after.html" {
      ("text/html", page(300_000))
    } else {
      ("text/html", page(0))
    }
  }

  async fn send(&self, socket: &mut TcpStream, what: &str, bytes: &[u8]) -> std::io::Result<()> {
    for chunk in bytes.chunks(CHUNK) {
      {
        let _line = self.line.lock().await;
        tokio::time::sleep(Duration::from_secs_f64(
          chunk.len() as f64 / BYTES_PER_SECOND,
        ))
        .await;
      }
      socket.write_all(chunk).await?;
      self.count(what, chunk.len());
    }
    Ok(())
  }

  /// Answers the requests of one connection, the first of them begun in `read`.
  async fn serve(&self, socket: &mut TcpStream, mut read: Vec<u8>) -> std::io::Result<()> {
    loop {
      let end = loop {
        if let Some(at) = read.windows(4).position(|w| w == b"\r\n\r\n") {
          break at + 4;
        }
        if socket.read_buf(&mut read).await? == 0 {
          return Ok(());
        }
      };
      let head = String::from_utf8_lossy(&read[..end]).into_owned();
      read.drain(..end);
      let target = head.split(' ').nth(1).unwrap_or("/");
      let path = match target.strip_prefix("http://") {
        Some(rest) => rest.find('/').map_or("/", |at| &rest[at..]),
        None => target,
      };
      let (kind, body) = self.body(path);
      let from = head
        .lines()
        .find_map(|line| {
          line
            .to_ascii_lowercase()
            .strip_prefix("range: bytes=")?
            .split('-')
            .next()?
            .parse::<usize>()
            .ok()
        })
        .filter(|from| *from < body.len());
      let status = match from {
        Some(from) => format!(
          "206 Partial Content\r\nContent-Range: bytes {from}-{}/{}",
          body.len() - 1,
          body.len()
        ),
        None => "200 OK".to_string(),
      };
      let body = &body[from.unwrap_or(0)..];
      let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nAccept-Ranges: bytes\r\nCache-Control: max-age=600\r\nContent-Length: {}\r\n\r\n",
        body.len()
      );
      self.send(socket, path, head.as_bytes()).await?;
      self.send(socket, path, body).await?;
    }
  }

  async fn pump(
    &self,
    host: &str,
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
  ) -> std::io::Result<()> {
    let mut chunk = vec![0u8; CHUNK];
    loop {
      let read = from.read(&mut chunk).await?;
      if read == 0 {
        return to.shutdown().await;
      }
      self.count(host, read);
      to.write_all(&chunk[..read]).await?;
    }
  }

  /// What the browser asks of its maker's hosts really goes there.
  async fn tunnel(&self, mut socket: TcpStream, host: &str, port: u16) -> std::io::Result<()> {
    let mut far = TcpStream::connect((host, port)).await?;
    let (near_read, near_write) = socket.split();
    let (far_read, far_write) = far.split();
    tokio::try_join!(
      self.pump(host, near_read, far_write),
      self.pump(host, far_read, near_write)
    )?;
    Ok(())
  }

  /// A SOCKS5 client, as Fury is one of the worker.
  async fn socks(&self, mut socket: TcpStream) -> std::io::Result<()> {
    let methods = socket.read_u8().await?;
    socket.read_exact(&mut vec![0u8; methods as usize]).await?;
    socket.write_all(&[5, 0]).await?;
    let mut request = [0u8; 4];
    socket.read_exact(&mut request).await?;
    let host = if request[3] == 3 {
      let mut name = vec![0u8; socket.read_u8().await? as usize];
      socket.read_exact(&mut name).await?;
      String::from_utf8_lossy(&name).into_owned()
    } else {
      let mut address = [0u8; 4];
      socket.read_exact(&mut address).await?;
      std::net::Ipv4Addr::from(address).to_string()
    };
    let port = socket.read_u16().await?;
    socket.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    if host.ends_with(".test") {
      return self.serve(&mut socket, Vec::new()).await;
    }
    self.tunnel(socket, &host, port).await
  }

  /// A client of an HTTP proxy, as Camoufox is one of the worker.
  async fn http(&self, mut socket: TcpStream, first: u8) -> std::io::Result<()> {
    let mut read = vec![first];
    while !read.contains(&b'\n') {
      if socket.read_buf(&mut read).await? == 0 {
        return Ok(());
      }
    }
    let line = String::from_utf8_lossy(&read).into_owned();
    let Some(target) = line.strip_prefix("CONNECT ") else {
      return self.serve(&mut socket, read).await;
    };
    while !read.ends_with(b"\r\n\r\n") {
      if socket.read_buf(&mut read).await? == 0 {
        return Ok(());
      }
    }
    let target = target.split(' ').next().unwrap_or_default();
    let (host, port) = target.rsplit_once(':').unwrap_or((target, "443"));
    if host.ends_with(".test") {
      return socket
        .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
        .await;
    }
    socket.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await?;
    self.tunnel(socket, host, port.parse().unwrap_or(443)).await
  }
}

impl Bench {
  pub async fn start() -> Self {
    let media = std::env::var_os("OWL_TRAFFIC_MEDIA").expect("OWL_TRAFFIC_MEDIA");
    let file = |name: &str| std::fs::read(Path::new(&media).join(name)).unwrap();
    let site = Arc::new(Site {
      counted: Mutex::default(),
      line: tokio::sync::Mutex::default(),
      clip: file("clip.webm"),
      audio: file("audio.webm"),
      pictures: (0..PICTURES as u32).map(picture).collect(),
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let serving = site.clone();
    tokio::spawn(async move {
      while let Ok((mut socket, _)) = listener.accept().await {
        let site = serving.clone();
        // A browser drops connections as it likes; that is no failure here.
        tokio::spawn(async move {
          let _ = match socket.read_u8().await {
            Ok(5) => site.socks(socket).await,
            Ok(first) => site.http(socket, first).await,
            Err(_) => Ok(()),
          };
        });
      }
    });
    Self { port, site }
  }

  fn take(&self) -> Counted {
    std::mem::take(&mut *self.site.counted.lock().unwrap())
  }

  /// Leaves the browser alone for `OWL_IDLE_SECS` and returns what it fetched.
  pub async fn idle(&self) -> Counted {
    tokio::time::sleep(Duration::from_secs(number("OWL_IDLE_SECS", 60))).await;
    self.take()
  }

  /// Gives an opened page its time and returns what came down for it.
  pub async fn page(&self) -> Counted {
    tokio::time::sleep(PAGE_TIME).await;
    self.take()
  }
}

/// `1234 kB (/muted.webm 1200, /pic0.jpg 34)`, the largest first.
pub fn shown(counted: &Counted) -> String {
  let mut parts: Vec<(&String, u64)> = counted.iter().map(|(k, v)| (k, v / 1000)).collect();
  parts.sort_by_key(|(_, kb)| std::cmp::Reverse(*kb));
  let list: Vec<String> = parts
    .iter()
    .filter(|(_, kb)| *kb > 0)
    .map(|(what, kb)| format!("{what} {kb}"))
    .collect();
  format!(
    "{} kB ({})",
    counted.values().sum::<u64>() / 1000,
    list.join(", ")
  )
}
