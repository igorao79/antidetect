//! What both local APIs need to face other programs of this computer (fork):
//! they answer scripts and not web sites, close a request that is never
//! finished, and hold a bounded number of connections.

use axum::body::{Body, HttpBody};
use axum::extract::Request;
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::IntoResponse;
use axum::serve::Listener;
use axum::Router;
use futures_util::StreamExt;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{watch, Semaphore};

/// How long a connection may wait for the rest of a request, or for the next
/// one. A launch that takes minutes is not cut: its request has arrived.
const UNFINISHED_AFTER: Duration = Duration::from_secs(30);
/// Connections one API holds at a time; the next ones wait for a free place.
const MAX_CONNECTIONS: usize = 256;

fn sec_fetch_site(headers: &HeaderMap) -> Option<&[u8]> {
  headers.get("sec-fetch-site").map(|site| site.as_bytes())
}

/// A web page's request says where it comes from; a script's does not. Node's
/// fetch sends `sec-fetch-mode` alone, so only the site counts.
fn sent_by_a_page(headers: &HeaderMap) -> bool {
  headers.contains_key(header::ORIGIN)
    || sec_fetch_site(headers).is_some_and(|site| site != b"none")
}

fn is_this_computer(host: Option<url::Host<&str>>) -> bool {
  match host {
    Some(url::Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
    Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
    Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
    None => false,
  }
}

/// Whether the request comes from a site rather than from a page this computer
/// serves, a browser extension or an app window, which may hold the API key.
fn sent_by_a_site(headers: &HeaderMap) -> bool {
  let Some(origin) = headers.get(header::ORIGIN) else {
    return sec_fetch_site(headers) == Some(b"cross-site");
  };
  match origin.to_str().ok().and_then(|o| url::Url::parse(o).ok()) {
    Some(origin) if matches!(origin.scheme(), "http" | "https") => !is_this_computer(origin.host()),
    Some(_) => false,
    // `null`: a sandboxed frame or a file, which can be anyone's.
    None => true,
  }
}

/// An API without a key: no page may call it, whatever it asks.
pub fn scripts_only(app: Router) -> Router {
  app.layer(middleware::from_fn(
    |request: Request, next: Next| async move {
      if sent_by_a_page(request.headers()) {
        let body = axum::Json(serde_json::json!({ "error": "web pages cannot use this API" }));
        return (StatusCode::FORBIDDEN, body).into_response();
      }
      next.run(request).await
    },
  ))
}

/// An API with a key: a site is refused before anything else is looked at.
pub fn no_sites(app: Router) -> Router {
  app.layer(middleware::from_fn(
    |request: Request, next: Next| async move {
      if sent_by_a_site(request.headers()) {
        return (StatusCode::FORBIDDEN, "web sites cannot use this API").into_response();
      }
      next.run(request).await
    },
  ))
}

/// Serve `app` until the returned future is dropped. The port is free from
/// then on; requests already being answered still get their answer.
pub async fn serve(listener: TcpListener, app: Router) -> std::io::Result<()> {
  serve_with(listener, app, UNFINISHED_AFTER, MAX_CONNECTIONS).await
}

async fn serve_with(
  mut listener: TcpListener,
  app: Router,
  unfinished_after: Duration,
  max_connections: usize,
) -> std::io::Result<()> {
  let app = app.layer(middleware::from_fn(move |request: Request, next: Next| {
    next.run(with_body_deadline(request, unfinished_after))
  }));
  let places = Arc::new(Semaphore::new(max_connections));
  let (_serving, stopped) = watch::channel(());
  loop {
    let place = places
      .clone()
      .acquire_owned()
      .await
      .map_err(std::io::Error::other)?;
    let (stream, _) = Listener::accept(&mut listener).await;
    let service = TowerToHyperService::new(app.clone());
    let mut stopped = stopped.clone();
    tokio::spawn(async move {
      let _place = place;
      let connection = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(unfinished_after)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades();
      let mut connection = std::pin::pin!(connection);
      tokio::select! {
        _ = connection.as_mut() => return,
        _ = stopped.changed() => connection.as_mut().graceful_shutdown(),
      }
      let _ = connection.await;
    });
  }
}

/// The request with a body that fails once its sender goes quiet for `limit`.
fn with_body_deadline(request: Request, limit: Duration) -> Request {
  if request.body().is_end_stream() {
    return request;
  }
  request.map(|body| {
    Body::from_stream(futures_util::stream::unfold(
      Some(body.into_data_stream()),
      move |stream| async move {
        let mut stream = stream?;
        match tokio::time::timeout(limit, stream.next()).await {
          Ok(Some(Ok(chunk))) => Some((Ok(chunk), Some(stream))),
          Ok(Some(Err(e))) => Some((Err(e), None)),
          Ok(None) => None,
          Err(_) => Some((Err(axum::Error::new("the request was not finished")), None)),
        }
      },
    ))
  })
}

/// Apps on macOS start with room for 256 open files, which the browsers'
/// sockets, both APIs and sync share. 10240 is the most macOS grants.
pub fn raise_open_file_limit() {
  #[cfg(unix)]
  {
    const WANTED: libc::rlim_t = 10_240;
    let mut limit = libc::rlimit {
      rlim_cur: 0,
      rlim_max: 0,
    };
    // SAFETY: both calls only read or fill the struct passed to them.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
      return;
    }
    let wanted = WANTED.min(limit.rlim_max);
    if limit.rlim_cur >= wanted {
      return;
    }
    let raised = libc::rlimit {
      rlim_cur: wanted,
      ..limit
    };
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raised) } == 0 {
      log::info!("Open file limit raised from={} to={wanted}", limit.rlim_cur);
    } else {
      log::warn!(
        "Open file limit not raised limit={} err=\"{}\"",
        limit.rlim_cur,
        std::io::Error::last_os_error()
      );
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use axum::routing::{get, post};
  use std::net::SocketAddr;
  use tokio::io::{AsyncReadExt, AsyncWriteExt};
  use tokio::net::TcpStream;

  const SHORT: Duration = Duration::from_millis(300);
  const LONG: Duration = Duration::from_secs(20);

  fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
    pairs
      .iter()
      .map(|(name, value)| {
        (
          header::HeaderName::from_static(name),
          value.parse().unwrap(),
        )
      })
      .collect()
  }

  fn app() -> Router {
    Router::new()
      .route("/", get(|| async { "hello" }))
      .route("/echo", post(|body: String| async move { body }))
      .route(
        "/slow",
        get(|| async {
          tokio::time::sleep(SHORT * 3).await;
          "done"
        }),
      )
  }

  async fn started(
    app: Router,
    unfinished_after: Duration,
    max_connections: usize,
  ) -> (SocketAddr, tokio::task::JoinHandle<std::io::Result<()>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(serve_with(listener, app, unfinished_after, max_connections));
    (address, server)
  }

  async fn sent(address: SocketAddr, text: &str) -> TcpStream {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(text.as_bytes()).await.unwrap();
    stream
  }

  /// Everything the server sends until it closes the connection.
  async fn until_closed(mut stream: TcpStream) -> String {
    let mut answer = Vec::new();
    tokio::time::timeout(LONG, stream.read_to_end(&mut answer))
      .await
      .expect("the server closes the connection")
      .unwrap();
    String::from_utf8_lossy(&answer).into_owned()
  }

  #[test]
  fn an_api_without_a_key_answers_scripts_and_no_page() {
    for page in [
      ("origin", "https://example.com"),
      ("origin", "http://localhost:3000"),
      ("origin", "null"),
      ("sec-fetch-site", "cross-site"),
      ("sec-fetch-site", "same-origin"),
    ] {
      assert!(sent_by_a_page(&headers(&[page])), "{page:?}");
    }
    assert!(!sent_by_a_page(&headers(&[])));
    assert!(!sent_by_a_page(&headers(&[("sec-fetch-mode", "cors")])));
    assert!(!sent_by_a_page(&headers(&[("sec-fetch-site", "none")])));
  }

  #[test]
  fn an_api_with_a_key_answers_local_pages_and_extensions_but_no_site() {
    for site in [
      ("origin", "https://example.com"),
      ("origin", "http://127.0.0.1.example.com"),
      ("origin", "http://localhost.example.com:3000"),
      ("origin", "http://192.168.1.4"),
      ("origin", "null"),
      ("sec-fetch-site", "cross-site"),
    ] {
      assert!(sent_by_a_site(&headers(&[site])), "{site:?}");
    }
    for own in [
      ("origin", "http://localhost:3000"),
      ("origin", "http://127.0.0.1:8080"),
      ("origin", "http://[::1]:8080"),
      ("origin", "http://tauri.localhost"),
      ("origin", "tauri://localhost"),
      ("origin", "chrome-extension://abcdefghijklmnop"),
      ("sec-fetch-mode", "cors"),
      ("sec-fetch-site", "none"),
    ] {
      assert!(!sent_by_a_site(&headers(&[own])), "{own:?}");
    }
    assert!(!sent_by_a_site(&headers(&[])));
  }

  #[tokio::test]
  async fn a_page_gets_a_refusal_and_a_script_its_answer() {
    let (address, server) = started(scripts_only(app()), LONG, 8).await;
    let url = format!("http://{address}/");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let script = client.get(&url).send().await.unwrap();
    assert_eq!(script.text().await.unwrap(), "hello");
    let page = client
      .get(&url)
      .header("origin", "https://example.com")
      .send()
      .await
      .unwrap();
    assert_eq!(page.status(), 403);
    server.abort();
  }

  #[tokio::test]
  async fn a_request_that_is_never_finished_is_closed() {
    let (address, server) = started(app(), SHORT, 8).await;
    let nothing = sent(address, "").await;
    let half_a_head = sent(address, "GET / HTTP/1.1\r\nHost: x\r\n").await;
    let half_a_body = sent(
      address,
      "POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 10\r\n\r\nhal",
    )
    .await;
    assert_eq!(until_closed(nothing).await, "");
    let _ = until_closed(half_a_head).await;
    assert!(until_closed(half_a_body).await.starts_with("HTTP/1.1 400"));
    server.abort();
  }

  #[tokio::test]
  async fn a_slow_answer_and_a_whole_body_get_through() {
    let (address, server) = started(app(), SHORT, 8).await;
    let slow = sent(
      address,
      "GET /slow HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(until_closed(slow).await.ends_with("done"));
    let mut body = sent(
      address,
      "POST /echo HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: 6\r\n\r\none",
    )
    .await;
    tokio::time::sleep(SHORT / 3).await;
    body.write_all(b"two").await.unwrap();
    assert!(until_closed(body).await.ends_with("onetwo"));
    server.abort();
  }

  #[tokio::test]
  async fn a_connection_over_the_limit_waits_for_a_free_place() {
    let (address, server) = started(app(), LONG, 1).await;
    let holds_the_place = sent(address, "").await;
    let request = "GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n";
    let mut waits = sent(address, request).await;
    let mut first = [0u8; 1];
    assert!(tokio::time::timeout(SHORT, waits.read_exact(&mut first))
      .await
      .is_err());
    drop(holds_the_place);
    assert!(until_closed(waits).await.ends_with("hello"));
    server.abort();
  }

  #[tokio::test]
  async fn stopping_frees_the_port_and_lets_a_running_request_finish() {
    let (address, server) = started(app(), LONG, 8).await;
    let idle = sent(address, "GET / HTTP/1.1\r\nHost: x\r\n\r\n").await;
    let running = sent(address, "GET /slow HTTP/1.1\r\nHost: x\r\n\r\n").await;
    tokio::time::sleep(SHORT).await;
    server.abort();
    let _ = server.await;
    let again = TcpListener::bind(address).await;
    assert!(again.is_ok(), "{again:?}");
    assert!(until_closed(running).await.ends_with("done"));
    assert!(until_closed(idle).await.ends_with("hello"));
  }

  #[cfg(unix)]
  #[test]
  fn the_open_file_limit_never_goes_down() {
    let current = || {
      let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
      };
      assert_eq!(
        unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) },
        0
      );
      limit
    };
    let before = current();
    raise_open_file_limit();
    let after = current();
    assert!(after.rlim_cur >= before.rlim_cur);
    assert!(after.rlim_cur >= before.rlim_max.min(10_240));
  }
}
