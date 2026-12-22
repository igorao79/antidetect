//! Plain `http://` requests through the local proxy worker. The worker must hand
//! a redirect back to the browser: following it here would open the next
//! connection itself, past the profile's proxy, from this computer's address.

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

/// What the browser gets for `http://a.example/` through the worker.
async fn browse(upstream: Option<String>, url: &str) -> Vec<u8> {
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
  let mut browser = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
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
