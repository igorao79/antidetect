//! Plain `http://` requests through the local proxy worker (fork). HTTPS never
//! comes here: it arrives as CONNECT or SOCKS5 and is tunnelled.
//!
//! Bodies are handed on as they arrive, in both directions, so a download of
//! any size needs no memory here, an event stream reaches the page while it
//! runs, and an upload starts at once. An upstream that fails before its
//! answer has begun is a 502; one that breaks in the middle of a body breaks
//! the browser's connection too, so a cut file never looks like a whole one.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Bytes, Frame, Incoming, SizeHint};
use hyper::header::{HeaderMap, HeaderValue, HOST};
use hyper::{Request, Response, StatusCode, Version};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::{Instant, Sleep};

use crate::traffic_stats::LiveTrafficTracker;

/// How long an exchange may go without a byte moving in either direction: what
/// a browser itself waits for an answer. Not a limit on the exchange as a
/// whole: a slow download or an event stream may run for hours.
const IDLE_LIMIT: Duration = Duration::from_secs(300);

/// Headers that belong to one connection and not to the message.
const CONNECTION_HEADERS: [&str; 6] = [
  "connection",
  "keep-alive",
  "proxy-connection",
  "te",
  "trailer",
  "transfer-encoding",
];

type BodyError = Box<dyn std::error::Error + Send + Sync>;
/// What the worker answers the browser with.
pub(crate) type RelayBody = UnsyncBoxBody<Bytes, BodyError>;

/// An answer of the worker's own.
pub(crate) fn answer(status: StatusCode, text: impl Into<String>) -> Response<RelayBody> {
  let body = Full::new(Bytes::from(text.into()))
    .map_err(|never| match never {})
    .boxed_unsync();
  let mut response = Response::new(body);
  *response.status_mut() = status;
  response
}

/// When a byte of this exchange last moved.
struct LastMoved(Mutex<Instant>);

impl LastMoved {
  fn new() -> Self {
    Self(Mutex::new(Instant::now()))
  }

  fn touch(&self) {
    *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
  }

  fn at(&self) -> Instant {
    *self.0.lock().unwrap_or_else(|e| e.into_inner())
  }
}

/// The browser's request body on its way out.
struct Upload {
  inner: Incoming,
  sent: Arc<AtomicU64>,
  moved: Arc<LastMoved>,
  tracker: Option<Arc<LiveTrafficTracker>>,
}

impl Body for Upload {
  type Data = Bytes;
  type Error = hyper::Error;

  fn poll_frame(
    mut self: Pin<&mut Self>,
    cx: &mut Context<'_>,
  ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
    let polled = Pin::new(&mut self.inner).poll_frame(cx);
    if let Poll::Ready(Some(Ok(frame))) = &polled {
      self.moved.touch();
      let bytes = frame.data_ref().map_or(0, |data| data.len() as u64);
      self.sent.fetch_add(bytes, Ordering::Relaxed);
      if let Some(tracker) = &self.tracker {
        tracker.add_bytes_sent(bytes);
      }
    }
    polled
  }

  fn is_end_stream(&self) -> bool {
    self.inner.is_end_stream()
  }

  fn size_hint(&self) -> SizeHint {
    self.inner.size_hint()
  }
}

/// The site's response body on its way to the browser. Its traffic is added to
/// the site's when the exchange ends, whole or not.
struct Download<B> {
  inner: B,
  host: String,
  received: u64,
  sent: Arc<AtomicU64>,
  tracker: Option<Arc<LiveTrafficTracker>>,
  idle_limit: Duration,
  idle: Pin<Box<Sleep>>,
}

impl<B> Drop for Download<B> {
  fn drop(&mut self) {
    if let Some(tracker) = &self.tracker {
      let sent = self.sent.load(Ordering::Relaxed);
      tracker.update_domain_bytes(&self.host, sent, self.received);
    }
  }
}

impl<B> Body for Download<B>
where
  B: Body<Data = Bytes> + Unpin,
  B::Error: Into<BodyError>,
{
  type Data = Bytes;
  type Error = BodyError;

  fn poll_frame(
    mut self: Pin<&mut Self>,
    cx: &mut Context<'_>,
  ) -> Poll<Option<Result<Frame<Bytes>, BodyError>>> {
    match Pin::new(&mut self.inner).poll_frame(cx) {
      Poll::Ready(Some(Ok(frame))) => {
        let bytes = frame.data_ref().map_or(0, |data| data.len() as u64);
        self.received += bytes;
        if let Some(tracker) = &self.tracker {
          tracker.add_bytes_received(bytes);
        }
        let next = Instant::now() + self.idle_limit;
        self.idle.as_mut().reset(next);
        Poll::Ready(Some(Ok(frame)))
      }
      Poll::Ready(Some(Err(e))) => {
        let e: BodyError = e.into();
        crate::proxy_server::warn_upstream_failure(
          "Upstream response body cut short",
          &e.to_string(),
          Some(&self.host),
        );
        Poll::Ready(Some(Err(e)))
      }
      Poll::Ready(None) => Poll::Ready(None),
      Poll::Pending => self.idle.as_mut().poll(cx).map(|()| {
        Some(Err(
          "the upstream went silent in the middle of a response".into(),
        ))
      }),
    }
  }

  fn is_end_stream(&self) -> bool {
    self.inner.is_end_stream()
  }

  fn size_hint(&self) -> SizeHint {
    self.inner.size_hint()
  }
}

/// One request and its answer: what they have in common while they run.
struct Exchange {
  host: String,
  sent: Arc<AtomicU64>,
  moved: Arc<LastMoved>,
  tracker: Option<Arc<LiveTrafficTracker>>,
  idle_limit: Duration,
}

impl Exchange {
  fn new(host: &str) -> Self {
    Self {
      host: host.to_string(),
      sent: Arc::new(AtomicU64::new(0)),
      moved: Arc::new(LastMoved::new()),
      tracker: crate::traffic_stats::get_traffic_tracker(),
      idle_limit: IDLE_LIMIT,
    }
  }

  fn upload(&self, body: Incoming) -> Upload {
    Upload {
      inner: body,
      sent: self.sent.clone(),
      moved: self.moved.clone(),
      tracker: self.tracker.clone(),
    }
  }

  /// Wait for the head of the answer, as long as the request still moves.
  /// `None` when nothing moved for the idle limit.
  async fn head<F: Future>(&self, head: F) -> Option<F::Output> {
    tokio::pin!(head);
    loop {
      let deadline = self.moved.at() + self.idle_limit;
      tokio::select! {
        biased;
        head = &mut head => return Some(head),
        () = tokio::time::sleep_until(deadline) => {
          if self.moved.at() + self.idle_limit <= Instant::now() {
            return None;
          }
        }
      }
    }
  }

  fn answer_with<B>(self, status: StatusCode, headers: HeaderMap, body: B) -> Response<RelayBody>
  where
    B: Body<Data = Bytes> + Send + Unpin + 'static,
    B::Error: Into<BodyError>,
  {
    if let Some(tracker) = &self.tracker {
      tracker.record_request(&self.host, 0, 0);
    }
    let body = Download {
      inner: body,
      host: self.host,
      received: 0,
      sent: self.sent,
      tracker: self.tracker,
      idle_limit: self.idle_limit,
      idle: Box::pin(tokio::time::sleep(self.idle_limit)),
    };
    let mut response = Response::new(body.boxed_unsync());
    *response.status_mut() = status;
    *response.headers_mut() = without_connection_headers(headers);
    response
  }
}

fn without_connection_headers(mut headers: HeaderMap) -> HeaderMap {
  for name in CONNECTION_HEADERS {
    while headers.remove(name).is_some() {}
  }
  headers
}

/// The headers of the browser's request that are meant for the site.
fn headers_for_the_site(headers: &HeaderMap) -> HeaderMap {
  let mut kept = headers.clone();
  for name in [
    "proxy-authorization",
    "proxy-connection",
    "proxy-authenticate",
  ] {
    while kept.remove(name).is_some() {}
  }
  kept
}

fn failed(what: &str, reason: &str, host: &str) -> Response<RelayBody> {
  crate::proxy_server::warn_upstream_failure(what, reason, Some(host));
  answer(StatusCode::BAD_GATEWAY, format!("Request failed: {reason}"))
}

const NO_ANSWER: &str = "the upstream did not answer in time";

/// Send the request with a client that knows the route: direct, or a proxy
/// that takes whole `http://` requests.
pub(crate) async fn forward_with_client(
  client: &reqwest::Client,
  req: Request<Incoming>,
  host: &str,
) -> Response<RelayBody> {
  let exchange = Exchange::new(host);
  let (parts, body) = req.into_parts();
  let mut request = client
    .request(parts.method, parts.uri.to_string())
    .headers(headers_for_the_site(&parts.headers));
  if !body.is_end_stream() {
    request = request.body(reqwest::Body::wrap(exchange.upload(body)));
  }
  let what = "Upstream HTTP request failed";
  match exchange.head(request.send()).await {
    Some(Ok(response)) => {
      let (parts, body) = hyper::Response::<reqwest::Body>::from(response).into_parts();
      exchange.answer_with(parts.status, parts.headers, body)
    }
    Some(Err(e)) => failed(what, &reason_of(&e.without_url()), host),
    None => failed(what, NO_ANSWER, host),
  }
}

/// An error with the errors behind it: a client's own message says only that
/// sending the request failed.
fn reason_of(error: &(dyn std::error::Error + 'static)) -> String {
  std::iter::successors(Some(error), |e| (*e).source())
    .map(ToString::to_string)
    .collect::<Vec<_>>()
    .join(": ")
}

/// The request as the site itself expects it: the path alone, and a `Host`.
fn request_for_the_site<B>(
  parts: hyper::http::request::Parts,
  body: B,
) -> Result<Request<B>, String> {
  let authority = parts.uri.authority().map(|a| a.as_str().to_string());
  let path = parts
    .uri
    .path_and_query()
    .map_or("/", |path_and_query| path_and_query.as_str());
  let mut request = Request::new(body);
  *request.method_mut() = parts.method;
  *request.version_mut() = Version::HTTP_11;
  *request.uri_mut() = path
    .parse()
    .map_err(|e| format!("invalid request path: {e}"))?;
  *request.headers_mut() = headers_for_the_site(&parts.headers);
  if !request.headers().contains_key(HOST) {
    if let Some(host) = authority.and_then(|a| HeaderValue::from_str(&a).ok()) {
      request.headers_mut().insert(HOST, host);
    }
  }
  Ok(request)
}

/// Send the request over a connection to the site that is already open.
pub(crate) async fn forward_over_stream<S>(
  req: Request<Incoming>,
  stream: S,
  host: &str,
) -> Response<RelayBody>
where
  S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
  let what = "HTTP request over the tunnel failed";
  let exchange = Exchange::new(host);
  let (parts, body) = req.into_parts();
  let request = match request_for_the_site(parts, exchange.upload(body)) {
    Ok(request) => request,
    Err(reason) => return failed(what, &reason, host),
  };
  let sending = async {
    let (mut sender, connection) =
      hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    // Ends with the exchange: the browser's own connection decides what is
    // kept open, and the next request dials again.
    tokio::spawn(connection);
    sender.send_request(request).await
  };
  match exchange.head(sending).await {
    Some(Ok(response)) => {
      let (parts, body) = response.into_parts();
      exchange.answer_with(parts.status, parts.headers, body)
    }
    Some(Err(e)) => failed(what, &reason_of(&e), host),
    None => failed(what, NO_ANSWER, host),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use futures_util::StreamExt;
  use http_body_util::StreamBody;

  type Piece = Result<Frame<Bytes>, BodyError>;

  fn exchange(idle_limit: Duration) -> (Exchange, Arc<LiveTrafficTracker>) {
    let tracker = Arc::new(LiveTrafficTracker::new("worker".to_string(), None, true));
    let exchange = Exchange {
      tracker: Some(tracker.clone()),
      idle_limit,
      ..Exchange::new("a.example")
    };
    (exchange, tracker)
  }

  fn piece(text: &'static str) -> Piece {
    Ok(Frame::data(Bytes::from_static(text.as_bytes())))
  }

  #[tokio::test]
  async fn a_site_that_goes_silent_ends_the_exchange() {
    let (exchange, _) = exchange(Duration::from_millis(50));
    assert!(exchange.head(std::future::pending::<()>()).await.is_none());

    let body = futures_util::stream::iter([piece("begun")])
      .chain(futures_util::stream::pending())
      .boxed();
    let mut answer = exchange
      .answer_with(StatusCode::OK, HeaderMap::new(), StreamBody::new(body))
      .into_body();
    assert!(answer.frame().await.unwrap().is_ok());
    assert!(answer.frame().await.unwrap().is_err());
  }

  #[tokio::test]
  async fn a_slow_answer_outlives_the_idle_limit_while_bytes_move() {
    const PAUSE: Duration = Duration::from_millis(80);
    let (exchange, _) = exchange(Duration::from_millis(400));
    let body = futures_util::stream::iter(0..8)
      .then(|_| async {
        tokio::time::sleep(PAUSE).await;
        piece("tick")
      })
      .boxed();
    let answer = exchange
      .answer_with(StatusCode::OK, HeaderMap::new(), StreamBody::new(body))
      .into_body();
    assert_eq!(answer.collect().await.unwrap().to_bytes().len(), 8 * 4);
  }

  #[tokio::test]
  async fn traffic_is_counted_as_it_passes() {
    let (exchange, tracker) = exchange(IDLE_LIMIT);
    let body = futures_util::stream::iter([piece("12345"), piece("678")]).boxed();
    let mut answer = exchange
      .answer_with(StatusCode::OK, HeaderMap::new(), StreamBody::new(body))
      .into_body();
    assert_eq!(tracker.get_snapshot(), (0, 0, 1));
    answer.frame().await.unwrap().unwrap();
    assert_eq!(
      tracker.get_snapshot(),
      (0, 5, 1),
      "before the body has ended"
    );
    answer.frame().await.unwrap().unwrap();
    assert_eq!(tracker.get_snapshot(), (0, 8, 1));
  }
}
