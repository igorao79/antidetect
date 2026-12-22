//! Plain `http://` requests through the local proxy worker. The worker must hand
//! a redirect back to the browser: following it here would open the next
//! connection itself, past the profile's proxy, from this computer's address.
//! It must also hand bodies on as they come, whatever kind of proxy is behind.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const COOKIES: [&str; 3] = ["sid=1", "csrf=2", "lang=3"];

/// A listener nobody but a leaking worker would reach.
async fn start_target() -> (u16, Arc<AtomicUsize>) {
  let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let port = listener.local_addr().unwrap().port();
  let hits = Arc::new(AtomicUsize::new(0));
  let counter = hits.clone();
  tokio::spawn(async move {
    while listener.accept().await.is_ok() {
      counter.fetch_add(1, Ordering::SeqCst);
    }
  });
  (port, hits)
}

async fn read_request_head(stream: &mut TcpStream) -> String {
  let mut head = Vec::new();
  let mut byte = [0u8; 1];
  while !head.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).await.is_ok() {
    head.push(byte[0]);
  }
  String::from_utf8_lossy(&head).into_owned()
}

/// Accepts the SOCKS5 greeting and one CONNECT without dialling anywhere: the
/// caller answers as the site.
async fn accept_socks5(stream: &mut TcpStream) {
  let mut greeting = [0u8; 2];
  stream.read_exact(&mut greeting).await.unwrap();
  let mut methods = vec![0u8; greeting[1] as usize];
  stream.read_exact(&mut methods).await.unwrap();
  stream.write_all(&[5, 0]).await.unwrap();
  let mut request = [0u8; 4];
  stream.read_exact(&mut request).await.unwrap();
  let address_length = match request[3] {
    1 => 4,
    3 => stream.read_u8().await.unwrap() as usize,
    _ => 16,
  };
  let mut address_and_port = vec![0u8; address_length + 2];
  stream.read_exact(&mut address_and_port).await.unwrap();
  stream
    .write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
    .await
    .unwrap();
}

/// Plays both the upstream proxy and the site behind it, and records the
/// request lines it was asked for.
async fn start_upstream(socks: bool, answer: Vec<u8>) -> (u16, Arc<Mutex<Vec<String>>>) {
  let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let port = listener.local_addr().unwrap().port();
  let seen = Arc::new(Mutex::new(Vec::new()));
  let log = seen.clone();
  tokio::spawn(async move {
    while let Ok((mut stream, _)) = listener.accept().await {
      let (log, answer) = (log.clone(), answer.clone());
      tokio::spawn(async move {
        if socks {
          accept_socks5(&mut stream).await;
        }
        let head = read_request_head(&mut stream).await;
        log
          .lock()
          .unwrap()
          .push(head.lines().next().unwrap_or_default().to_string());
        let _ = stream.write_all(&answer).await;
        let _ = stream.shutdown().await;
      });
    }
  });
  (port, seen)
}

/// A browser's connection to a worker in front of `upstream`.
async fn connect_browser(upstream: Option<String>) -> (TcpStream, tokio::task::JoinHandle<()>) {
  let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let port = listener.local_addr().unwrap().port();
  let worker = tokio::spawn(async move {
    let (stream, _) = listener.accept().await.unwrap();
    handle_proxy_connection(
      stream,
      upstream,
      BypassMatcher::new(&[]),
      BlocklistMatcher::new(),
      None,
    )
    .await;
  });
  let browser = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
  (browser, worker)
}

/// What the browser gets for `http://a.example/` through the worker.
async fn browse(upstream: Option<String>, url: &str) -> Vec<u8> {
  let (mut browser, worker) = connect_browser(upstream).await;
  let host = Url::parse(url).unwrap();
  let request = format!(
    "GET {url} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
    host.host_str().unwrap()
  );
  browser.write_all(request.as_bytes()).await.unwrap();
  let mut response = Vec::new();
  tokio::time::timeout(
    std::time::Duration::from_secs(20),
    browser.read_to_end(&mut response),
  )
  .await
  .expect("the worker must answer")
  .unwrap();
  worker.abort();
  response
}

fn redirect_to(location: &str) -> Vec<u8> {
  let cookies: String = COOKIES
    .iter()
    .map(|cookie| format!("Set-Cookie: {cookie}\r\n"))
    .collect();
  format!(
    "HTTP/1.1 302 Found\r\nLocation: {location}\r\n{cookies}Content-Length: 0\r\nConnection: close\r\n\r\n"
  )
  .into_bytes()
}

async fn assert_redirect_is_left_to_the_browser(upstream_scheme: &str, target_scheme: &str) {
  let case = format!("{upstream_scheme} proxy, redirect to {target_scheme}");
  let (target_port, target_hits) = start_target().await;
  let location = format!("{target_scheme}://127.0.0.1:{target_port}/next");
  let (upstream_port, seen) =
    start_upstream(upstream_scheme == "socks5", redirect_to(&location)).await;

  let response = browse(
    Some(format!("{upstream_scheme}://127.0.0.1:{upstream_port}")),
    "http://a.example/",
  )
  .await;

  let text = String::from_utf8_lossy(&response).to_lowercase();
  assert!(text.starts_with("http/1.1 302"), "{case}: {text}");
  assert!(text.contains(&format!("location: {location}")), "{case}");
  for cookie in COOKIES {
    assert!(
      text.contains(&format!("set-cookie: {cookie}")),
      "{case}: {cookie} was lost: {text}"
    );
  }
  assert_eq!(
    target_hits.load(Ordering::SeqCst),
    0,
    "{case}: the worker opened the next address itself"
  );
  assert_eq!(seen.lock().unwrap().len(), 1, "{case}: one request only");
}

#[tokio::test]
#[serial_test::serial] // the worker counts every request in one global tracker
async fn a_redirect_through_an_http_proxy_is_left_to_the_browser() {
  assert_redirect_is_left_to_the_browser("http", "https").await;
  assert_redirect_is_left_to_the_browser("http", "http").await;
}

#[tokio::test]
#[serial_test::serial] // the worker counts every request in one global tracker
async fn a_redirect_through_an_https_labelled_proxy_is_left_to_the_browser() {
  assert_redirect_is_left_to_the_browser("https", "https").await;
  assert_redirect_is_left_to_the_browser("https", "http").await;
}

#[tokio::test]
#[serial_test::serial] // the worker counts every request in one global tracker
async fn a_redirect_through_a_socks5_proxy_is_left_to_the_browser() {
  assert_redirect_is_left_to_the_browser("socks5", "https").await;
  assert_redirect_is_left_to_the_browser("socks5", "http").await;
}

#[tokio::test]
#[serial_test::serial] // the worker counts every request in one global tracker
async fn a_redirect_on_a_direct_request_is_left_to_the_browser() {
  let (target_port, target_hits) = start_target().await;
  let location = format!("https://127.0.0.1:{target_port}/next");
  let (site_port, _) = start_upstream(false, redirect_to(&location)).await;

  let response = browse(None, &format!("http://127.0.0.1:{site_port}/")).await;

  let text = String::from_utf8_lossy(&response).to_lowercase();
  assert!(text.starts_with("http/1.1 302"), "{text}");
  assert_eq!(target_hits.load(Ordering::SeqCst), 0);
}

/// Redirects aside, no address the shared client is ever given may skip the
/// proxy because of its scheme.
#[tokio::test]
async fn the_upstream_client_proxies_every_scheme() {
  for upstream_scheme in ["http", "https"] {
    let (target_port, target_hits) = start_target().await;
    let refusal = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n".to_vec();
    let (upstream_port, seen) = start_upstream(false, refusal).await;
    let client =
      build_reqwest_client_with_proxy(&format!("{upstream_scheme}://127.0.0.1:{upstream_port}"))
        .unwrap();

    let result = client
      .get(format!("https://127.0.0.1:{target_port}/"))
      .send()
      .await;

    assert!(result.is_err(), "{upstream_scheme}: the proxy refused it");
    assert_eq!(target_hits.load(Ordering::SeqCst), 0, "{upstream_scheme}");
    assert_eq!(
      seen.lock().unwrap().as_slice(),
      [format!("CONNECT 127.0.0.1:{target_port} HTTP/1.1")],
      "{upstream_scheme}"
    );
  }
}

#[tokio::test]
#[serial_test::serial] // the worker counts every request in one global tracker
async fn a_response_header_that_is_not_ascii_survives() {
  let answer =
    b"HTTP/1.1 200 OK\r\nX-Name: \xd0\xb0\xff\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
      .to_vec();
  let (upstream_port, _) = start_upstream(false, answer).await;

  let response = browse(
    Some(format!("http://127.0.0.1:{upstream_port}")),
    "http://a.example/",
  )
  .await;

  assert!(
    response
      .windows(b"\xd0\xb0\xff".len())
      .any(|window| window == b"\xd0\xb0\xff"),
    "{}",
    String::from_utf8_lossy(&response)
  );
}

/// The kinds of proxy a request goes to in a different way: whole, through a
/// client that speaks SOCKS5, and over a tunnel.
const ROUTES: [&str; 3] = ["http", "socks5", "socks4"];
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(10);

/// Accepts a SOCKS4a CONNECT without dialling anywhere.
async fn accept_socks4(stream: &mut TcpStream) {
  let mut request = [0u8; 8];
  stream.read_exact(&mut request).await.unwrap();
  while stream.read_u8().await.unwrap() != 0 {}
  if request[4..7] == [0, 0, 0] {
    while stream.read_u8().await.unwrap() != 0 {}
  }
  stream
    .write_all(&[0, 0x5a, 0, 0, 0, 0, 0, 0])
    .await
    .unwrap();
}

/// A proxy with the site behind it, played by the test one step at a time.
struct Site {
  route: &'static str,
  listener: TcpListener,
}

impl Site {
  async fn behind(route: &'static str) -> Self {
    Self {
      route,
      listener: TcpListener::bind("127.0.0.1:0").await.unwrap(),
    }
  }

  fn upstream(&self) -> Option<String> {
    let port = self.listener.local_addr().unwrap().port();
    Some(format!("{}://127.0.0.1:{port}", self.route))
  }

  /// The next connection and the head of the request on it.
  async fn next_request(&self) -> (TcpStream, String) {
    in_time(self.route, async {
      let (mut stream, _) = self.listener.accept().await.unwrap();
      match self.route {
        "socks5" => accept_socks5(&mut stream).await,
        "socks4" => accept_socks4(&mut stream).await,
        _ => {}
      }
      let head = read_request_head(&mut stream).await;
      (stream, head)
    })
    .await
  }
}

async fn in_time<F: std::future::Future>(what: &str, step: F) -> F::Output {
  tokio::time::timeout(PATIENCE, step)
    .await
    .unwrap_or_else(|_| panic!("{what}: nothing came in time"))
}

async fn read_until(stream: &mut TcpStream, end: &[u8]) -> Vec<u8> {
  let mut got = Vec::new();
  let mut byte = [0u8; 1];
  while !got.ends_with(end) && stream.read_exact(&mut byte).await.is_ok() {
    got.push(byte[0]);
  }
  got
}

#[tokio::test]
#[serial_test::serial] // the worker counts every request in one global tracker
async fn a_body_reaches_the_browser_while_the_site_is_still_sending() {
  for route in ROUTES {
    let site = Site::behind(route).await;
    let (mut browser, worker) = connect_browser(site.upstream()).await;
    browser
      .write_all(b"GET http://a.example/events HTTP/1.1\r\nHost: a.example\r\n\r\n")
      .await
      .unwrap();
    let (mut answer, _) = site.next_request().await;
    answer
      .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nfirst\r\n")
      .await
      .unwrap();

    let begun = in_time(route, read_until(&mut browser, b"first")).await;
    assert!(begun.starts_with(b"HTTP/1.1 200"), "{route}");

    answer.write_all(b"6\r\nsecond\r\n0\r\n\r\n").await.unwrap();
    let rest = in_time(route, read_until(&mut browser, b"0\r\n\r\n")).await;
    assert!(
      String::from_utf8_lossy(&rest).contains("second"),
      "{route}: {}",
      String::from_utf8_lossy(&rest)
    );
    worker.abort();
  }
}

#[tokio::test]
#[serial_test::serial] // the worker counts every request in one global tracker
async fn an_upload_reaches_the_site_before_the_browser_has_sent_it_all() {
  for route in ROUTES {
    let site = Site::behind(route).await;
    let (mut browser, worker) = connect_browser(site.upstream()).await;
    browser
      .write_all(
        b"POST http://a.example/up HTTP/1.1\r\nHost: a.example\r\nContent-Length: 11\r\n\r\nfirst",
      )
      .await
      .unwrap();

    let (mut answer, head) = site.next_request().await;
    let begun = in_time(route, read_until(&mut answer, b"first")).await;
    assert_eq!(begun, b"first", "{route}");
    assert!(
      head.to_lowercase().contains("content-length: 11"),
      "{route}: the length the browser gave is kept: {head}"
    );

    browser.write_all(b"second").await.unwrap();
    let rest = in_time(route, read_until(&mut answer, b"second")).await;
    assert_eq!(rest, b"second", "{route}");
    answer
      .write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\n\r\n")
      .await
      .unwrap();
    let reply = in_time(route, read_until(&mut browser, b"\r\n\r\n")).await;
    assert!(reply.starts_with(b"HTTP/1.1 201"), "{route}");
    worker.abort();
  }
}

#[tokio::test]
#[serial_test::serial] // the worker counts every request in one global tracker
async fn a_large_file_arrives_whole() {
  const LENGTH: usize = 6 * 1024 * 1024;
  let file: Vec<u8> = (0..LENGTH).map(|n| (n % 251) as u8).collect();
  for route in ROUTES {
    let site = Site::behind(route).await;
    let (mut browser, worker) = connect_browser(site.upstream()).await;
    browser
      .write_all(
        b"GET http://a.example/file HTTP/1.1\r\nHost: a.example\r\nConnection: close\r\n\r\n",
      )
      .await
      .unwrap();
    let (mut answer, _) = site.next_request().await;
    let sent = file.clone();
    tokio::spawn(async move {
      let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {LENGTH}\r\n\r\n");
      let _ = answer.write_all(head.as_bytes()).await;
      let _ = answer.write_all(&sent).await;
    });

    let head = in_time(route, read_until(&mut browser, b"\r\n\r\n")).await;
    assert!(
      String::from_utf8_lossy(&head)
        .to_lowercase()
        .contains(&format!("content-length: {LENGTH}")),
      "{route}"
    );
    let mut got = Vec::with_capacity(LENGTH);
    in_time(route, browser.read_to_end(&mut got)).await.unwrap();
    assert!(got == file, "{route}: {} of {LENGTH} bytes", got.len());
    worker.abort();
  }
}

#[tokio::test]
#[serial_test::serial] // the worker counts every request in one global tracker
async fn an_upstream_that_fails_before_its_answer_is_a_502() {
  for route in ROUTES {
    let site = Site::behind(route).await;
    let (mut browser, worker) = connect_browser(site.upstream()).await;
    browser
      .write_all(
        b"POST http://a.example/ HTTP/1.1\r\nHost: a.example\r\nContent-Length: 2\r\n\r\nok",
      )
      .await
      .unwrap();
    drop(site.next_request().await);

    let reply = in_time(route, read_until(&mut browser, b"\r\n\r\n")).await;
    assert!(
      reply.starts_with(b"HTTP/1.1 502"),
      "{route}: {}",
      String::from_utf8_lossy(&reply)
    );
    worker.abort();
  }
}

#[tokio::test]
#[serial_test::serial] // the worker counts every request in one global tracker
async fn a_body_cut_on_the_way_never_looks_whole() {
  for route in ROUTES {
    for (framing, part) in [
      ("Content-Length: 100", &b"half"[..]),
      ("Transfer-Encoding: chunked", &b"4\r\nhalf\r\n"[..]),
    ] {
      let case = format!("{route}, {framing}");
      let site = Site::behind(route).await;
      let (mut browser, worker) = connect_browser(site.upstream()).await;
      browser
        .write_all(b"GET http://a.example/file HTTP/1.1\r\nHost: a.example\r\n\r\n")
        .await
        .unwrap();
      let (mut answer, _) = site.next_request().await;
      answer
        .write_all(format!("HTTP/1.1 200 OK\r\n{framing}\r\n\r\n").as_bytes())
        .await
        .unwrap();
      answer.write_all(part).await.unwrap();
      in_time(&case, read_until(&mut browser, b"half")).await;
      drop(answer);

      // The connection ends without the length or the last chunk it promised,
      // which every browser reports as a failed download.
      let mut rest = Vec::new();
      let _ = in_time(&case, browser.read_to_end(&mut rest)).await;
      assert!(
        !rest.windows(5).any(|bytes| bytes == b"0\r\n\r\n"),
        "{case}: {}",
        String::from_utf8_lossy(&rest)
      );
      worker.abort();
    }
  }
}

#[tokio::test]
#[serial_test::serial] // the worker counts every request in one global tracker
async fn a_head_request_keeps_the_length_and_the_connection() {
  for route in ROUTES {
    let site = Site::behind(route).await;
    let (mut browser, worker) = connect_browser(site.upstream()).await;
    browser
      .write_all(b"HEAD http://a.example/file HTTP/1.1\r\nHost: a.example\r\n\r\n")
      .await
      .unwrap();
    let (mut answer, _) = site.next_request().await;
    answer
      .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1234\r\nConnection: close\r\n\r\n")
      .await
      .unwrap();
    drop(answer);
    let head = in_time(route, read_until(&mut browser, b"\r\n\r\n")).await;
    let head = String::from_utf8_lossy(&head).to_lowercase();
    assert!(head.contains("content-length: 1234"), "{route}: {head}");

    // The browser goes on using the connection it has.
    browser
      .write_all(b"GET http://a.example/next HTTP/1.1\r\nHost: a.example\r\n\r\n")
      .await
      .unwrap();
    let (mut answer, head) = site.next_request().await;
    assert!(head.contains("/next"), "{route}: {head}");
    answer
      .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nnext")
      .await
      .unwrap();
    let reply = in_time(route, read_until(&mut browser, b"next")).await;
    assert!(reply.starts_with(b"HTTP/1.1 200"), "{route}");
    worker.abort();
  }
}
