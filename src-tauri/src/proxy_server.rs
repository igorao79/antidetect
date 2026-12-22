use crate::bypass_rules::BypassMatcher;
use crate::domain_index::DomainSet;
use crate::plain_http::{answer, RelayBody};
use crate::proxy_storage::ProxyConfig;
use crate::traffic_stats::{
  get_traffic_tracker, init_traffic_tracker, LiveTrafficTracker, UpstreamOutcome,
};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use std::collections::HashMap;
use std::convert::Infallible;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;

/// Combined read+write trait for tunnel target streams, allowing
/// `handle_connect_from_buffer` to handle plain TCP, SOCKS, and
/// Shadowsocks through the same bidirectional-copy path.
pub(crate) trait AsyncStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncStream for T {}
pub(crate) type BoxedAsyncStream = Box<dyn AsyncStream>;
use url::Url;

#[derive(Clone)]
pub struct BlocklistMatcher {
  domains: Arc<DomainSet>,
  /// When true the `domains` set is an ALLOW list: a host is blocked unless it
  /// (or a parent domain) is present. When false it's a block list (default).
  allowlist_mode: bool,
}

impl Default for BlocklistMatcher {
  fn default() -> Self {
    Self::new()
  }
}

impl BlocklistMatcher {
  pub fn new() -> Self {
    Self {
      domains: Arc::new(DomainSet::default()),
      allowlist_mode: false,
    }
  }

  pub fn domain_count(&self) -> usize {
    self.domains.len()
  }

  pub fn from_file(path: &str) -> Result<Self, Box<dyn std::error::Error>> {
    Self::from_file_with_mode(path, false)
  }

  pub fn from_file_with_mode(
    path: &str,
    allowlist_mode: bool,
  ) -> Result<Self, Box<dyn std::error::Error>> {
    let domains = DomainSet::load(std::path::Path::new(path))?;
    log::debug!(
      "Blocklist loaded domains={} mode={} path=\"{path}\"",
      domains.len(),
      if allowlist_mode { "allow" } else { "block" }
    );
    Ok(Self {
      domains: Arc::new(domains),
      allowlist_mode,
    })
  }

  /// True if `host` (or any parent domain) is in the set.
  fn set_contains(&self, host_lower: &str) -> bool {
    if self.domains.contains(host_lower) {
      return true;
    }
    // Suffix matching: check parent domains
    let mut start = 0;
    while let Some(dot_pos) = host_lower[start..].find('.') {
      start += dot_pos + 1;
      if self.domains.contains(&host_lower[start..]) {
        return true;
      }
    }
    false
  }

  pub fn is_blocked(&self, host: &str) -> bool {
    // Empty set = no filtering in either mode. In allowlist mode an empty list
    // would otherwise block everything and brick the browser, so fail open.
    if self.domains.is_empty() {
      return false;
    }
    // `tracker.com.` is the same name as `tracker.com`; without the trim the
    // fully qualified spelling walked past every list entry.
    let host_lower = host.trim_end_matches('.').to_lowercase();
    let in_set = self.set_contains(&host_lower);
    if self.allowlist_mode {
      // Allow only listed domains; block everything else.
      !in_set
    } else {
      in_set
    }
  }
}

#[derive(Clone, Copy)]
enum TrafficDirection {
  Sent,
  Received,
}

/// Wrapper stream that counts bytes successfully relayed to its destination.
struct CountingStream<S> {
  inner: S,
  bytes_written: Arc<AtomicU64>,
  write_direction: TrafficDirection,
  // Resolved once per stream: the global tracker is fixed after init, so the
  // hot poll paths avoid taking the global RwLock on every packet
  tracker: Option<Arc<LiveTrafficTracker>>,
}

impl<S> CountingStream<S> {
  fn new(inner: S, write_direction: TrafficDirection) -> Self {
    Self {
      inner,
      bytes_written: Arc::new(AtomicU64::new(0)),
      write_direction,
      tracker: get_traffic_tracker(),
    }
  }
}

impl<S: AsyncRead + Unpin> AsyncRead for CountingStream<S> {
  fn poll_read(
    mut self: Pin<&mut Self>,
    cx: &mut Context<'_>,
    buf: &mut ReadBuf<'_>,
  ) -> Poll<io::Result<()>> {
    Pin::new(&mut self.inner).poll_read(cx, buf)
  }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for CountingStream<S> {
  fn poll_write(
    mut self: Pin<&mut Self>,
    cx: &mut Context<'_>,
    buf: &[u8],
  ) -> Poll<io::Result<usize>> {
    let result = Pin::new(&mut self.inner).poll_write(cx, buf);
    if let Poll::Ready(Ok(n)) = &result {
      self.bytes_written.fetch_add(*n as u64, Ordering::Relaxed);
      if let Some(tracker) = &self.tracker {
        match self.write_direction {
          TrafficDirection::Sent => tracker.add_bytes_sent(*n as u64),
          TrafficDirection::Received => tracker.add_bytes_received(*n as u64),
        }
      }
    }
    result
  }

  fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
    Pin::new(&mut self.inner).poll_flush(cx)
  }

  fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
    Pin::new(&mut self.inner).poll_shutdown(cx)
  }
}

// Wrapper to prepend consumed bytes to a stream.
//
// Generic over the inner stream rather than fixed to `TcpStream`: the upstream
// hop is a bare socket for `http`/`https` but a `TlsStream<TcpStream>` for
// `httpstls`, and both need the same coalesced-payload replay.
struct PrependReader<S> {
  prepended: Vec<u8>,
  prepended_pos: usize,
  inner: S,
}

impl<S: AsyncRead + Unpin> AsyncRead for PrependReader<S> {
  fn poll_read(
    mut self: Pin<&mut Self>,
    cx: &mut Context<'_>,
    buf: &mut ReadBuf<'_>,
  ) -> Poll<io::Result<()>> {
    // First, read from prepended bytes if any
    if self.prepended_pos < self.prepended.len() {
      let available = self.prepended.len() - self.prepended_pos;
      let to_copy = available.min(buf.remaining());
      buf.put_slice(&self.prepended[self.prepended_pos..self.prepended_pos + to_copy]);
      self.prepended_pos += to_copy;
      return Poll::Ready(Ok(()));
    }

    // Then read from inner stream
    Pin::new(&mut self.inner).poll_read(cx, buf)
  }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PrependReader<S> {
  fn poll_write(
    mut self: Pin<&mut Self>,
    cx: &mut Context<'_>,
    buf: &[u8],
  ) -> Poll<io::Result<usize>> {
    Pin::new(&mut self.inner).poll_write(cx, buf)
  }

  fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
    Pin::new(&mut self.inner).poll_flush(cx)
  }

  fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
    Pin::new(&mut self.inner).poll_shutdown(cx)
  }
}

async fn handle_request(
  req: Request<hyper::body::Incoming>,
  upstream_url: Option<String>,
  bypass_matcher: BypassMatcher,
  blocklist_matcher: BlocklistMatcher,
  resolver: Option<crate::profile_dns::ProfileResolver>,
) -> Result<Response<RelayBody>, Infallible> {
  // CONNECT cannot be tunneled on the hyper path: hyper owns the connection
  // and would keep parsing the post-200 tunnel bytes (TLS) as HTTP. This is
  // only reachable when a kept-alive connection that started as plain HTTP
  // later sends CONNECT — refuse and close so the browser retries on a fresh
  // connection, which the peek path classifies as CONNECT and tunnels.
  if req.method() == Method::CONNECT {
    let mut response = answer(
      StatusCode::NOT_IMPLEMENTED,
      "CONNECT is not supported on a reused connection",
    );
    response.headers_mut().insert(
      hyper::header::CONNECTION,
      hyper::header::HeaderValue::from_static("close"),
    );
    return Ok(response);
  }

  Ok(
    handle_http(
      req,
      upstream_url,
      bypass_matcher,
      blocklist_matcher,
      resolver,
    )
    .await,
  )
}

/// Extract percent-decoded (username, password) from the upstream URL.
///
/// `url::Url::username()` / `Url::password()` return percent-encoded ASCII
/// strings per the WHATWG spec. `build_proxy_url` on the producer side
/// already percent-encodes the credentials with `urlencoding::encode`, so
/// we must decode here — otherwise the upstream SOCKS5 / HTTP CONNECT
/// receives `%40` instead of `@`, breaking RFC1929 user/password
/// authentication or HTTP Basic-Auth
pub(crate) fn upstream_userpass(upstream: &Url) -> (String, String) {
  let username = urlencoding::decode(upstream.username())
    .map(|cow| cow.into_owned())
    .unwrap_or_default();
  let password = urlencoding::decode(upstream.password().unwrap_or(""))
    .map(|cow| cow.into_owned())
    .unwrap_or_default();
  (username, password)
}

/// The host and port to dial for an upstream proxy URL.
///
/// `Url::port()` is `None` when the URL names its scheme's default port, so
/// `http://host:80` read as "no port" and was dialed on the fallback. The
/// scheme's default comes first; `fallback_port` serves only the schemes
/// with no default (socks, ss, httpstls) when the URL has no port.
pub(crate) fn upstream_endpoint(upstream: &Url, fallback_port: u16) -> (&str, u16) {
  (
    crate::proxy_storage::bare_host(upstream.host_str().unwrap_or("127.0.0.1")),
    upstream.port_or_known_default().unwrap_or(fallback_port),
  )
}

/// Transparent AsyncRead/AsyncWrite wrapper that logs every read/write
/// byte of the SOCKS5 handshake. Used only during the handshake — the
/// inner stream is taken back via `into_inner` once the handshake
/// completes, so the tunnel phase pays no overhead
struct SocksHandshakeLogger<S> {
  inner: S,
  label: String,
}

impl<S> SocksHandshakeLogger<S> {
  fn new(inner: S, label: String) -> Self {
    Self { inner, label }
  }

  fn into_inner(self) -> S {
    self.inner
  }
}

impl<S: AsyncRead + Unpin> AsyncRead for SocksHandshakeLogger<S> {
  fn poll_read(
    mut self: Pin<&mut Self>,
    cx: &mut Context<'_>,
    buf: &mut ReadBuf<'_>,
  ) -> Poll<io::Result<()>> {
    let before = buf.filled().len();
    let result = Pin::new(&mut self.inner).poll_read(cx, buf);
    if let Poll::Ready(Ok(())) = &result {
      let after = buf.filled().len();
      if after > before {
        let bytes = &buf.filled()[before..after];
        log::trace!(
          "[socks-handshake:{}] <- {} byte(s): {:02x?}",
          self.label,
          bytes.len(),
          bytes
        );
      } else {
        log::trace!("[socks-handshake:{}] <- EOF (peer closed)", self.label);
      }
    }
    result
  }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for SocksHandshakeLogger<S> {
  fn poll_write(
    mut self: Pin<&mut Self>,
    cx: &mut Context<'_>,
    buf: &[u8],
  ) -> Poll<io::Result<usize>> {
    let result = Pin::new(&mut self.inner).poll_write(cx, buf);
    if let Poll::Ready(Ok(n)) = &result {
      // Only the first two bytes: an RFC 1929 auth message carries the
      // upstream username and password after them.
      log::trace!(
        "[socks-handshake:{}] -> {} byte(s), head {:02x?}",
        self.label,
        n,
        &buf[..(*n).min(2)]
      );
    }
    result
  }

  fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
    Pin::new(&mut self.inner).poll_flush(cx)
  }

  fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
    Pin::new(&mut self.inner).poll_shutdown(cx)
  }
}

async fn connect_via_socks(
  socks_host: &str,
  socks_port: u16,
  target_host: &str,
  target_port: u16,
  is_socks5: bool,
  auth: Option<(&str, &str)>,
) -> Result<TcpStream, Box<dyn std::error::Error>> {
  let stream = crate::dialer::connect_host(
    "SOCKS upstream",
    socks_host,
    socks_port,
    UPSTREAM_DIAL_TIMEOUT,
  )
  .await?;

  if is_socks5 {
    // SOCKS5 connection using async_socks5
    use async_socks5::{connect, AddrKind, Auth};

    let target = if let Ok(ip) = target_host.parse::<std::net::IpAddr>() {
      AddrKind::Ip(std::net::SocketAddr::new(ip, target_port))
    } else {
      AddrKind::Domain(target_host.to_string(), target_port)
    };

    let auth_info: Option<Auth> = auth.map(|(user, pass)| Auth {
      username: user.to_string(),
      password: pass.to_string(),
    });

    let has_auth = auth_info.is_some();
    log::trace!(
      "[socks-handshake] dialing {}:{} (target={}:{}, has_auth={})",
      socks_host,
      socks_port,
      target_host,
      target_port,
      has_auth
    );

    // Disable Nagle so the kernel doesn't further delay/coalesce the
    // syscalls issued when BufStream flushes
    let _ = stream.set_nodelay(true);

    // BufStream wrapping is required: async_socks5 calls write_u8 for every
    // single-byte SOCKS5 / RFC1929 field, and on a raw TcpStream each call
    // becomes its own TCP segment. Some upstream SOCKS5 implementations
    // treat such a "fragmented auth submission" as a misbehaving client
    // and silently FIN instead of returning an RFC1929 status. BufStream
    // coalesces those small writes into one syscall on flush — this is
    // the usage pattern shown in the async_socks5 README
    let label = format!("{socks_host}:{socks_port}->{target_host}:{target_port}");
    let logged = SocksHandshakeLogger::new(stream, label);
    let mut buffered = tokio::io::BufStream::new(logged);
    let handshake = tokio::time::timeout(
      UPSTREAM_DIAL_TIMEOUT,
      connect(&mut buffered, target, auth_info),
    )
    .await;
    // Unwrap the layered stream: BufStream → SocksHandshakeLogger → TcpStream
    let stream = buffered.into_inner().into_inner();
    match handshake {
      Ok(Ok(_)) => {
        log::trace!("[socks-handshake] handshake completed ok");
        Ok(stream)
      }
      Ok(Err(e)) => {
        log::trace!("[socks-handshake] handshake failed: {:?}", e);
        Err(e.into())
      }
      Err(_) => {
        log::trace!("[socks-handshake] handshake timed out");
        Err("SOCKS5 upstream handshake timed out".into())
      }
    }
  } else {
    let mut stream = stream;
    let mut request = vec![0x04, 0x01]; // SOCKS4, CONNECT
    request.extend_from_slice(&target_port.to_be_bytes());
    match target_host.parse::<std::net::IpAddr>() {
      Ok(std::net::IpAddr::V4(ipv4)) => {
        request.extend_from_slice(&ipv4.octets());
        request.push(0); // empty userid, NULL-terminated
      }
      Ok(std::net::IpAddr::V6(_)) => {
        return Err("SOCKS4 does not support IPv6".into());
      }
      // The browser sends names, not addresses. Resolving one here would leak
      // the destination to this machine's DNS, so it goes as SOCKS4a: the
      // marker address 0.0.0.1, the userid, then the name for the proxy to
      // resolve. A proxy that speaks only plain SOCKS4 refuses it, as it
      // refused every name before.
      Err(_) if !target_host.is_empty() && !target_host.contains('\0') => {
        request.extend_from_slice(&[0, 0, 0, 1]);
        request.push(0); // empty userid, NULL-terminated
        request.extend_from_slice(target_host.as_bytes());
        request.push(0); // NULL-terminated hostname
      }
      Err(_) => return Err("SOCKS4 target host is invalid".into()),
    }

    // A proxy that accepts the connection and never answers would otherwise
    // hold this slot forever.
    let response = tokio::time::timeout(UPSTREAM_DIAL_TIMEOUT, async {
      stream.write_all(&request).await?;
      let mut response = [0u8; 8];
      stream.read_exact(&mut response).await?;
      Ok::<_, std::io::Error>(response)
    })
    .await
    .map_err(|_| "SOCKS4 upstream handshake timed out")??;

    if response[1] != 0x5A {
      return Err("SOCKS4 connection failed".into());
    }

    Ok(stream)
  }
}

/// Dial the Shadowsocks server and open a tunnel to `target` over it. The
/// tunnel header goes out with the first write.
async fn connect_via_shadowsocks(
  ss_host: &str,
  ss_port: u16,
  svr_cfg: &shadowsocks::config::ServerConfig,
  target: shadowsocks::relay::Address,
) -> io::Result<shadowsocks::relay::tcprelay::proxy_stream::ProxyClientStream<TcpStream>> {
  let tcp = crate::dialer::connect_host(
    "Shadowsocks server",
    ss_host,
    ss_port,
    UPSTREAM_DIAL_TIMEOUT,
  )
  .await?;
  let context = shadowsocks::context::Context::new_shared(shadowsocks::config::ServerType::Local);
  Ok(
    shadowsocks::relay::tcprelay::proxy_stream::ProxyClientStream::from_stream(
      context, tcp, svr_cfg, target,
    ),
  )
}

/// Whether plain HTTP to this upstream needs a tunnel to the site: the client
/// that forwards whole requests does not speak these protocols.
fn needs_tunnel_for_http(upstream_url: &str) -> bool {
  Url::parse(upstream_url).is_ok_and(|url| {
    matches!(
      url.scheme(),
      "socks4" | "ss" | "shadowsocks" | crate::ssh_upstream::SCHEME
    )
  })
}

/// Serve one plain `http://` request. Its body and the answer's are passed on
/// as they arrive (see [`crate::plain_http`]).
async fn handle_http(
  req: Request<hyper::body::Incoming>,
  upstream_url: Option<String>,
  bypass_matcher: BypassMatcher,
  blocklist_matcher: BlocklistMatcher,
  resolver: Option<crate::profile_dns::ProfileResolver>,
) -> Response<RelayBody> {
  let Some(domain) = req.uri().host().map(str::to_string) else {
    return answer(StatusCode::BAD_REQUEST, "The request names no host");
  };

  // Block if domain is in the DNS blocklist (before any connection)
  if blocklist_matcher.is_blocked(&domain) {
    log::debug!("Blocklist blocked HTTP request host={domain}");
    return answer(StatusCode::FORBIDDEN, "Blocked by DNS blocklist");
  }
  if crate::local_destinations::refused(&domain, upstream_url.as_deref(), &bypass_matcher) {
    log::debug!("HTTP request to the computer itself refused");
    return answer(StatusCode::FORBIDDEN, crate::local_destinations::REFUSAL);
  }

  log::trace!(
    "Handling HTTP request: {} {} (host: {:?})",
    req.method(),
    req.uri(),
    req.uri().host()
  );

  let should_bypass = bypass_matcher.should_bypass(&domain);
  let upstream = upstream_url
    .as_deref()
    .filter(|url| *url != "DIRECT" && !should_bypass);
  // The forwarding client would hand the name to the proxy, so with a profile
  // DNS server the request goes through a tunnel to the address it resolved.
  let resolver = resolver.as_ref().filter(|_| !should_bypass);
  if resolver.is_some() || upstream.is_some_and(needs_tunnel_for_http) {
    return forward_http_over_tunnel(req, &domain, upstream, &bypass_matcher, resolver).await;
  }

  let client = match upstream {
    None => direct_http_client(),
    Some(upstream) => match proxied_http_client(upstream) {
      Ok(client) => client,
      Err(e) => {
        let e = e.to_string();
        warn_upstream_failure("Upstream HTTP client build failed", &e, None);
        return answer(
          StatusCode::BAD_GATEWAY,
          format!("Proxy configuration error: {e}"),
        );
      }
    },
  };
  crate::plain_http::forward_with_client(&client, req, &domain).await
}

/// Open a tunnel to the site through the route and send the request over it.
async fn forward_http_over_tunnel(
  req: Request<hyper::body::Incoming>,
  domain: &str,
  upstream: Option<&str>,
  bypass_matcher: &BypassMatcher,
  resolver: Option<&crate::profile_dns::ProfileResolver>,
) -> Response<RelayBody> {
  let port = req.uri().port_u16().unwrap_or(80);
  let host = crate::proxy_storage::bare_host(domain);
  // The dial error is not `Send`, so what is needed of it is taken before the
  // next await.
  let dialed = connect_to_target_via_upstream(host, port, upstream, bypass_matcher, resolver)
    .await
    .map_err(|e| {
      (
        crate::local_destinations::is_refusal(e.as_ref()),
        crate::profile_dns::is_missing_name(e.as_ref()),
        e.to_string(),
      )
    });
  let (refused, missing_name, reason) = match dialed {
    Ok(stream) => return crate::plain_http::forward_over_stream(req, stream, domain).await,
    Err(failure) => failure,
  };
  if refused {
    return answer(StatusCode::FORBIDDEN, reason);
  }
  if missing_name {
    log::debug!("HTTP request to a name the profile DNS server does not know");
  } else {
    warn_upstream_failure(
      "HTTP request through the upstream failed",
      &reason,
      Some(domain),
    );
  }
  answer(StatusCode::BAD_GATEWAY, format!("Request failed: {reason}"))
}

/// Shared reqwest client for direct (no-upstream / bypass) plain-HTTP
/// forwarding. reqwest clients hold a connection pool, TLS config and
/// resolver state — building one per request would redo full TCP+TLS setup
/// every time and never reuse upstream connections.
fn direct_http_client() -> reqwest::Client {
  static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
  CLIENT
    .get_or_init(|| {
      forwarding_client_builder()
        .build()
        .expect("a client without a proxy or custom TLS always builds")
    })
    .clone()
}

/// What every client that forwards a browser's plain-HTTP request shares. A
/// redirect is the browser's to follow: followed here, its next address is
/// opened by this process, outside the browser's own rules, and cookies set
/// along the way are lost.
fn forwarding_client_builder() -> reqwest::ClientBuilder {
  reqwest::Client::builder()
    .connect_timeout(UPSTREAM_DIAL_TIMEOUT)
    .redirect(reqwest::redirect::Policy::none())
}

/// Shared per-upstream reqwest clients. A worker serves exactly one upstream,
/// so this normally holds a single entry.
fn proxied_http_client(upstream_url: &str) -> Result<reqwest::Client, Box<dyn std::error::Error>> {
  static CLIENTS: OnceLock<Mutex<HashMap<String, reqwest::Client>>> = OnceLock::new();
  let map = CLIENTS.get_or_init(|| Mutex::new(HashMap::new()));
  let mut guard = map.lock().unwrap();
  if let Some(client) = guard.get(upstream_url) {
    return Ok(client.clone());
  }
  let client = build_reqwest_client_with_proxy(upstream_url)?;
  guard.insert(upstream_url.to_string(), client.clone());
  Ok(client)
}

fn build_reqwest_client_with_proxy(
  upstream_url: &str,
) -> Result<reqwest::Client, Box<dyn std::error::Error>> {
  use reqwest::Proxy;

  // Every branch below uses `Proxy::all`: `Proxy::http` covers `http://`
  // addresses only and sends any other one from this computer's own address.
  let url = Url::parse(upstream_url)?;
  let scheme = url.scheme();

  let proxy = match scheme {
    "http" => Proxy::all(upstream_url)?,
    // `https` is only a provider label for a plaintext hop, as the tunnel path
    // has it, and `httpstls` is TLS to the proxy. reqwest has other words for
    // both, which `reqwest_upstream_url` gives.
    "https" | "httpstls" => Proxy::all(crate::proxy_storage::reqwest_upstream_url(upstream_url))?,
    "socks5" => {
      // Force REMOTE (proxy-side) DNS for plaintext HTTP over a SOCKS5
      // upstream. reqwest maps the bare `socks5` scheme to DnsResolve::Local,
      // which resolves the destination hostname on the HOST (getaddrinfo) BEFORE
      // connecting — leaking the destination domain to the host's DNS resolver
      // and defeating the per-profile proxy. The `socks5h` scheme maps to
      // DnsResolve::Proxy, so the proxy resolves the hostname and nothing leaks.
      // (The CONNECT/HTTPS path already does remote DNS via connect_via_socks's
      // AddrKind::Domain.)
      let remote_dns_url = match upstream_url.strip_prefix("socks5://") {
        Some(rest) => format!("socks5h://{rest}"),
        None => upstream_url.to_string(),
      };
      Proxy::all(remote_dns_url)?
    }
    "socks4" => {
      // Plain HTTP to a SOCKS4 upstream goes through a tunnel instead (see
      // `needs_tunnel_for_http`).
      return Err("SOCKS4 needs a tunnel to the site".into());
    }
    _ => {
      return Err(format!("Unsupported proxy scheme: {}", scheme).into());
    }
  };

  Ok(forwarding_client_builder().proxy(proxy).build()?)
}

/// Handle a single proxy connection (used by both the proxy worker and in-process proxy checks).
pub async fn handle_proxy_connection(
  mut stream: tokio::net::TcpStream,
  upstream_url: Option<String>,
  bypass_matcher: BypassMatcher,
  blocklist_matcher: BlocklistMatcher,
  resolver: Option<crate::profile_dns::ProfileResolver>,
) {
  let _ = stream.set_nodelay(true);

  if stream.readable().await.is_err() {
    return;
  }

  // Classify the connection by its request line. One read is not enough: TCP
  // may deliver fewer than the 7 bytes needed to recognise "CONNECT", and a
  // misclassified CONNECT goes to hyper, which refuses it with 501 rather than
  // tunneling it. Accumulate until the verb is decidable.
  let mut peek_buffer = [0u8; 16];
  let mut peeked = 0usize;
  const CONNECT_VERB_LEN: usize = 7;
  loop {
    match stream.read(&mut peek_buffer[peeked..]).await {
      Ok(0) => break,
      Ok(m) => {
        peeked += m;
        if peeked >= CONNECT_VERB_LEN {
          break;
        }
      }
      Err(_) => return,
    }
  }

  match peeked {
    0 => {}
    n => {
      let request_start_upper =
        String::from_utf8_lossy(&peek_buffer[..n.min(CONNECT_VERB_LEN)]).to_uppercase();
      let is_connect = request_start_upper.starts_with("CONNECT");

      if is_connect {
        let mut full_request = Vec::with_capacity(4096);
        full_request.extend_from_slice(&peek_buffer[..n]);

        let mut remaining = [0u8; 4096];
        let mut total_read = n;
        let max_reads = 100;
        let mut reads = 0;

        loop {
          if reads >= max_reads {
            break;
          }
          match stream.read(&mut remaining).await {
            Ok(0) => {
              if full_request.ends_with(b"\r\n\r\n")
                || full_request.ends_with(b"\n\n")
                || total_read > 0
              {
                break;
              }
              return;
            }
            Ok(m) => {
              reads += 1;
              total_read += m;
              full_request.extend_from_slice(&remaining[..m]);
              if full_request.ends_with(b"\r\n\r\n") || full_request.ends_with(b"\n\n") {
                break;
              }
            }
            Err(_) => {
              if total_read > 0 {
                break;
              }
              return;
            }
          }
        }

        let target_host = connect_target_host(&full_request);
        if let Err(e) = handle_connect_from_buffer(
          stream,
          full_request,
          upstream_url,
          bypass_matcher,
          blocklist_matcher,
          resolver.as_ref(),
        )
        .await
        {
          if crate::profile_dns::is_missing_name(e.as_ref()) {
            log::debug!("CONNECT to a name the profile DNS server does not know");
          } else {
            warn_upstream_failure(
              "CONNECT tunnel failed",
              &e.to_string(),
              target_host.as_deref(),
            );
          }
        }
        return;
      }

      // Non-CONNECT: prepend consumed bytes and pass to hyper
      let prepended_bytes = peek_buffer[..n].to_vec();
      let prepended_reader = PrependReader {
        prepended: prepended_bytes,
        prepended_pos: 0,
        inner: stream,
      };
      let io = TokioIo::new(prepended_reader);
      let service = service_fn(move |req| {
        handle_request(
          req,
          upstream_url.clone(),
          bypass_matcher.clone(),
          blocklist_matcher.clone(),
          resolver.clone(),
        )
      });

      let _ = http1::Builder::new().serve_connection(io, service).await;
    }
  }
}

/// Render an upstream proxy URL for logging with any embedded credentials
/// stripped. `config.upstream_url` carries `scheme://user:pass@host:port`, and
/// diagnostic logs and command responses must never expose the userinfo.
pub fn redacted_upstream(upstream: &str) -> String {
  if upstream.is_empty() {
    return "none".to_string();
  }
  match Url::parse(upstream) {
    Ok(u) => match (u.host_str(), u.port_or_known_default()) {
      (Some(host), Some(port)) => format!("{}://{host}:{port}", u.scheme()),
      (Some(host), None) => format!("{}://{host}", u.scheme()),
      _ => "<redacted>".to_string(),
    },
    Err(_) => "<redacted>".to_string(),
  }
}

/// The writing end of the pipe a plain thread waits on: a busy async runtime
/// cannot keep a stopped worker alive, and an idle worker is not woken ten
/// times a second to look for a signal.
#[cfg(unix)]
static TERMINATE_PIPE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

#[cfg(unix)]
extern "C" fn on_terminate(_signal: libc::c_int) {
  let pipe = TERMINATE_PIPE.load(Ordering::SeqCst);
  // SAFETY: `write` is async-signal-safe, and the pipe is never closed.
  unsafe { libc::write(pipe, [1_u8].as_ptr().cast(), 1) };
}

/// The app stops a worker with SIGTERM: write the last minute of traffic,
/// then exit. A write that hangs still exits after 3 s.
#[cfg(unix)]
fn exit_cleanly_on_terminate() {
  let mut ends = [0; 2];
  // SAFETY: `pipe` fills the two descriptors it is given.
  if unsafe { libc::pipe(ends.as_mut_ptr()) } != 0 {
    return;
  }
  let [reading, writing] = ends;
  TERMINATE_PIPE.store(writing, Ordering::SeqCst);
  let handler = on_terminate as extern "C" fn(libc::c_int) as libc::sighandler_t;
  // SAFETY: the handler only writes to a pipe, which is async-signal-safe.
  if unsafe { libc::signal(libc::SIGTERM, handler) } == libc::SIG_ERR {
    return;
  }
  std::thread::spawn(move || loop {
    let mut byte = 0_u8;
    // SAFETY: reads at most one byte into `byte`. A signal can interrupt it.
    if unsafe { libc::read(reading, (&raw mut byte).cast(), 1) } == 1 {
      std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(3));
        std::process::exit(0);
      });
      crate::traffic_stats::flush_traffic_before_exit();
      std::process::exit(0);
    }
  });
}

/// The process exit code that tells the app its worker had no allow list.
pub(crate) const EXIT_ALLOWLIST_UNREADABLE: i32 = 4;

/// The profile may reach only the sites of its allow list, and the list could
/// not be read.
#[derive(Debug)]
struct AllowlistUnreadable(String);

impl std::fmt::Display for AllowlistUnreadable {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "the allow list could not be read: {}", self.0)
  }
}

impl std::error::Error for AllowlistUnreadable {}

/// The exit code of a worker that ended with `error`.
pub fn worker_exit_code(error: &(dyn std::error::Error + 'static)) -> i32 {
  if error.is::<AllowlistUnreadable>() {
    EXIT_ALLOWLIST_UNREADABLE
  } else {
    1
  }
}

/// The profile's block or allow list. Without a block list the worker serves
/// unfiltered and says so in the log; without an allow list it does not start,
/// since every site would be open.
fn load_domain_list(config: &ProxyConfig) -> Result<BlocklistMatcher, AllowlistUnreadable> {
  let Some(path) = config.blocklist_file.as_deref() else {
    return Ok(BlocklistMatcher::new());
  };
  match BlocklistMatcher::from_file_with_mode(path, config.dns_allowlist_mode) {
    Ok(matcher) => Ok(matcher),
    Err(e) if config.dns_allowlist_mode => Err(AllowlistUnreadable(e.to_string())),
    Err(e) => {
      log::warn!("Blocklist load failed; filtering off path=\"{path}\" err=\"{e}\"");
      Ok(BlocklistMatcher::new())
    }
  }
}

pub async fn run_proxy_server(config: ProxyConfig) -> Result<(), Box<dyn std::error::Error>> {
  let started = std::time::Instant::now();
  let connection_limit = worker_connection_limit();
  // Load the config from disk to get the latest state
  let config = match crate::proxy_storage::get_proxy_config(&config.id) {
    Some(c) => c,
    None => {
      return Err("Config not found".into());
    }
  };

  // Initialize traffic tracker with profile ID if available.
  // This can be called multiple times to update the tracker.
  init_traffic_tracker(
    config.id.clone(),
    config.profile_id.clone(),
    config.record_domains,
  );

  // Determine the bind address
  let bind_addr = SocketAddr::from(([127, 0, 0, 1], config.local_port.unwrap_or(0)));

  // Bind to the port. Use SO_REUSEADDR so that a freshly-restarted worker
  // can bind a port that the previous worker left in TIME_WAIT, and retry
  // briefly to absorb transient races with the OS releasing the socket.
  let listener = {
    let mut attempts: u32 = 0;
    loop {
      let socket = tokio::net::TcpSocket::new_v4()?;
      let _ = socket.set_reuseaddr(true);
      match socket.bind(bind_addr) {
        Ok(()) => match socket.listen(1024) {
          Ok(l) => break l,
          Err(e) if attempts < 5 => {
            attempts += 1;
            let delay = std::time::Duration::from_millis(200 * u64::from(attempts));
            log::debug!(
              "listen() failed; retrying addr={bind_addr} attempt={attempts}/5 delay_ms={} err=\"{e}\"",
              delay.as_millis()
            );
            tokio::time::sleep(delay).await;
          }
          Err(e) => {
            return Err(format!("Failed to listen on {bind_addr} after 5 attempts: {e}").into())
          }
        },
        Err(e) if attempts < 5 => {
          attempts += 1;
          let delay = std::time::Duration::from_millis(200 * u64::from(attempts));
          log::debug!(
            "bind() failed; retrying addr={bind_addr} attempt={attempts}/5 delay_ms={} err=\"{e}\"",
            delay.as_millis()
          );
          tokio::time::sleep(delay).await;
        }
        Err(e) => return Err(format!("Failed to bind {bind_addr} after 5 attempts: {e}").into()),
      }
    }
  };
  let actual_port = listener.local_addr()?.port();

  // Protocol served to the browser: "socks5" (Wayfern) or "http" (default).
  let local_protocol = config.local_protocol_or_default();
  let serve_socks5 = local_protocol == "socks5";

  let upstream_url = Some(config.upstream_url.clone()).filter(|url| url != "DIRECT");
  // What the profile asked of its traffic comes before the worker says it is
  // ready: one that cannot do it must fail the launch, not serve without it.
  let blocklist_matcher = load_domain_list(&config)?;
  let resolver = match config.dns_server.as_deref() {
    None => None,
    Some(value) => match crate::profile_dns::DnsServer::parse(value) {
      Ok(server) => Some(crate::profile_dns::ProfileResolver::new(
        server,
        upstream_url.clone(),
      )),
      Err(_) => return Err("Invalid DNS server in proxy config".into()),
    },
  };

  // Update config with actual port and local_url (scheme matches the protocol
  // we serve, so the parent's readiness check and any consumer see the truth)
  let mut updated_config = config.clone();
  updated_config.pid = Some(std::process::id());
  updated_config.local_port = Some(actual_port);
  updated_config.local_url = Some(format!(
    "{}://127.0.0.1:{}",
    if serve_socks5 { "socks5" } else { "http" },
    actual_port
  ));

  if !crate::proxy_storage::update_proxy_config(&updated_config) {
    return Err("Failed to update proxy config".into());
  }

  // The worker's traffic loop. Every 2 s it collects the counters and, when
  // they changed, rewrites the small session snapshot the GUI reads. The
  // whole stats file is written at most once a minute with new traffic, and
  // when the worker exits. File work runs off the async workers, and a panic
  // in it ends one step, not the loop.
  tokio::spawn(async move {
    let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(2));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
      interval.tick().await;
      let Some(tracker) = get_traffic_tracker() else {
        continue;
      };
      match tokio::task::spawn_blocking(move || tracker.persist_tick()).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => warn_throttled(&format!("Traffic stats write failed err=\"{e}\"")),
        Err(panic) => log::error!("Traffic stats step panicked; continuing err={panic:?}"),
      }
    }
  });

  #[cfg(unix)]
  exit_cleanly_on_terminate();

  // Self-reaping supervisor. The worker is a detached process that outlives the
  // GUI, so it cannot rely on the GUI's in-memory death-monitor (which is lost
  // when the GUI restarts). Once the GUI records the browser PID and start time
  // this worker serves, poll that exact process identity and exit when it is
  // gone — never while it is alive. A 2-miss debounce avoids exiting on a
  // transient sysinfo false-negative under load / sleep-wake. The decision table
  // itself lives in `proxy_storage::supervisor_verdict` so every branch is unit
  // tested without spawning browsers.
  //
  // This runs on a DEDICATED OS THREAD, not a tokio task. If the worker's
  // accept/dial path ever busy-loops (e.g. a client retry-storm against a
  // failing upstream), it saturates the async runtime, and a tokio-based
  // supervisor would never be scheduled — leaving the worker spinning forever
  // even after its browser exits or its config is deleted (observed in the
  // field as pegged-CPU orphans that survive config deletion). A real thread
  // with a blocking sleep cannot be starved that way, so the worker always
  // reaps itself. Every call here is synchronous and safe off the runtime.
  {
    let watch_id = config.id.clone();
    let poll_interval = watchdog_poll_interval();
    let exit_line = move |reason: &str, detail: String| {
      crate::traffic_stats::flush_traffic_before_exit();
      log::info!(
        "Worker exiting kind=proxy id={watch_id} pid={} reason={reason}{detail} uptime_s={}",
        std::process::id(),
        started.elapsed().as_secs()
      );
    };
    let watch_id = config.id.clone();
    std::thread::spawn(move || {
      use crate::proxy_storage::SupervisorVerdict;

      let mut consecutive_misses: u32 = 0;
      loop {
        std::thread::sleep(poll_interval);
        let cfg = crate::proxy_storage::get_proxy_config(&watch_id);
        let verdict = crate::proxy_storage::supervisor_verdict(
          cfg.as_ref(),
          crate::proxy_storage::proxy_config_age_secs(&watch_id),
          crate::proxy_storage::browser_owner_is_alive,
        );

        match verdict {
          SupervisorVerdict::Keep => consecutive_misses = 0,
          SupervisorVerdict::ExitOwnerGone => {
            consecutive_misses += 1;
            if consecutive_misses >= 2 {
              let owner = cfg.as_ref().and_then(|c| c.browser_pid).unwrap_or(0);
              exit_line("owner_gone", format!(" owner_pid={owner}"));
              crate::proxy_storage::delete_proxy_config(&watch_id);
              std::process::exit(0);
            }
          }
          SupervisorVerdict::ExitNeverClaimed => {
            exit_line("never_claimed", String::new());
            crate::proxy_storage::delete_proxy_config(&watch_id);
            std::process::exit(0);
          }
          SupervisorVerdict::ExitConfigRemoved => {
            exit_line("config_removed", String::new());
            std::process::exit(0);
          }
        }
      }
    });
  }

  let bypass_matcher = BypassMatcher::new(&config.bypass_rules);

  // `dns` names the transport only: a DoH path can carry an account id.
  log::info!(
    "Worker started kind=proxy id={} pid={} listen=127.0.0.1:{actual_port} serve={local_protocol} upstream={} profile={} dns={} blocklist={} bypass_rules={} record_domains={} connections={connection_limit} elapsed_ms={}",
    config.id,
    std::process::id(),
    upstream_url
      .as_deref()
      .map_or_else(|| "direct".to_string(), redacted_upstream),
    config.profile_id.as_deref().unwrap_or("-"),
    resolver
      .as_ref()
      .map_or("route", |r| r.transport().as_str()),
    match &config.blocklist_file {
      Some(_) => format!(
        "{}:{}",
        if config.dns_allowlist_mode { "allow" } else { "block" },
        blocklist_matcher.domain_count()
      ),
      None => "none".to_string(),
    },
    config.bypass_rules.len(),
    config.record_domains,
    started.elapsed().as_millis()
  );

  if let Some(resolver) = resolver.clone() {
    tokio::spawn(async move { resolver.warm_up().await });
  }

  let conn_semaphore = Arc::new(tokio::sync::Semaphore::new(connection_limit));

  // Keep the runtime alive with an infinite loop
  // This ensures the process doesn't exit even if there are no active connections
  loop {
    // Reserve the full connection budget before opening another descriptor.
    let permit = conn_semaphore
      .clone()
      .acquire_owned()
      .await
      .expect("connection semaphore is never closed");
    match listener.accept().await {
      Ok((stream, _peer_addr)) => {
        let upstream = upstream_url.clone();
        let matcher = bypass_matcher.clone();
        let blocker = blocklist_matcher.clone();
        let resolver = resolver.clone();
        if serve_socks5 {
          tokio::task::spawn(async move {
            let _permit = permit;
            crate::socks5_local::handle_socks5_connection(
              stream, upstream, matcher, blocker, resolver,
            )
            .await;
          });
        } else {
          tokio::task::spawn(async move {
            let _permit = permit;
            handle_proxy_connection(stream, upstream, matcher, blocker, resolver).await;
          });
        }
      }
      Err(e) => {
        warn_throttled(&format!("Accept failed err=\"{e}\""));
        // Continue accepting connections even if one fails
        // Add a small delay to avoid busy-waiting on errors
        tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
      }
    }
  }
}

async fn refuse_connect(
  mut client_stream: TcpStream,
  reason: &str,
) -> Result<(), Box<dyn std::error::Error>> {
  let refusal = format!(
    "HTTP/1.1 403 Forbidden\r\nContent-Length: {}\r\n\r\n{reason}",
    reason.len()
  );
  let _ = client_stream.write_all(refusal.as_bytes()).await;
  Ok(())
}

async fn handle_connect_from_buffer(
  mut client_stream: TcpStream,
  request_buffer: Vec<u8>,
  upstream_url: Option<String>,
  bypass_matcher: BypassMatcher,
  blocklist_matcher: BlocklistMatcher,
  resolver: Option<&crate::profile_dns::ProfileResolver>,
) -> Result<(), Box<dyn std::error::Error>> {
  // Parse the CONNECT request from the buffer
  let request_str = String::from_utf8_lossy(&request_buffer);
  let lines: Vec<&str> = request_str.lines().collect();

  if lines.is_empty() {
    let _ = client_stream
      .write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n")
      .await;
    return Err("Empty CONNECT request".into());
  }

  // Parse CONNECT request: "CONNECT host:port HTTP/1.1"
  let parts: Vec<&str> = lines[0].split_whitespace().collect();
  if parts.len() < 2 || parts[0] != "CONNECT" {
    let _ = client_stream
      .write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n")
      .await;
    return Err("Invalid CONNECT request".into());
  }

  let (target_host, target_port) = split_authority(parts[1]);

  // Block if domain is in the DNS blocklist (before any connection)
  if blocklist_matcher.is_blocked(target_host) {
    log::debug!("Blocklist blocked CONNECT host={target_host}");
    return refuse_connect(client_stream, "Blocked by DNS blocklist").await;
  }

  if crate::local_destinations::refused(target_host, upstream_url.as_deref(), &bypass_matcher) {
    log::debug!("CONNECT to the computer itself refused");
    return refuse_connect(client_stream, crate::local_destinations::REFUSAL).await;
  }

  // Record domain access in traffic tracker
  let domain = target_host.to_string();
  if let Some(tracker) = get_traffic_tracker() {
    tracker.record_request(&domain, 0, 0);
  }

  log::debug!(
    "CONNECT {}:{} (upstream={})",
    target_host,
    target_port,
    upstream_url
      .as_deref()
      .map(redacted_upstream)
      .unwrap_or_else(|| "DIRECT".to_string())
  );

  // Connect to target (directly or via upstream proxy).
  let dialed = connect_to_target_via_upstream(
    target_host,
    target_port,
    upstream_url.as_deref(),
    &bypass_matcher,
    resolver,
  )
  .await;
  let reached = crate::local_destinations::unless_refused(dialed)?;
  let Some(target_stream) = reached else {
    return refuse_connect(client_stream, crate::local_destinations::REFUSAL).await;
  };

  // Send 200 Connection Established response to client
  // CRITICAL: Must flush after writing to ensure response is sent before tunneling
  client_stream
    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
    .await?;
  client_stream.flush().await?;

  log::trace!("Sent 200 Connection Established response, starting tunnel");

  tunnel_streams(client_stream, target_stream, domain).await;

  Ok(())
}

/// How often a self-reaping `donut-proxy` (a worker, the RAM volume host)
/// re-checks what keeps it alive. Overridable via
/// `DONUT_PROXY_WATCHDOG_INTERVAL_MS` so lifecycle tests can observe a real
/// process reaping itself in seconds instead of a minute; the floor keeps a
/// mistyped value from turning the supervisor into a spin loop.
const WATCHDOG_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);
const WATCHDOG_POLL_INTERVAL_FLOOR: std::time::Duration = std::time::Duration::from_millis(100);

pub(crate) fn watchdog_poll_interval() -> std::time::Duration {
  std::env::var("DONUT_PROXY_WATCHDOG_INTERVAL_MS")
    .ok()
    .and_then(|raw| raw.trim().parse::<u64>().ok())
    .map(std::time::Duration::from_millis)
    .map(|interval| interval.max(WATCHDOG_POLL_INTERVAL_FLOOR))
    .unwrap_or(WATCHDOG_POLL_INTERVAL)
}

/// Upper bound on concurrent connection handlers per worker. A real browser
/// never holds anywhere near this many simultaneous tunnels; the cap stops a
/// client retry-storm from spawning unbounded tasks (each of which parks a
/// Tokio blocking thread inside getaddrinfo).
const MAX_CONCURRENT_CONNECTIONS: usize = 512;

#[cfg(unix)]
fn connections_for_descriptor_limit(limit: u64) -> usize {
  // A SOCKS5 UDP relay uses four sockets, plus temporary resolver sockets.
  // Keep room for the runtime, logs, traffic files, and owner checks.
  const RESERVED: u64 = 64;
  const PER_CONNECTION: u64 = 6;
  ((limit.saturating_sub(RESERVED) / PER_CONNECTION).clamp(1, MAX_CONCURRENT_CONNECTIONS as u64))
    as usize
}

fn worker_connection_limit() -> usize {
  #[cfg(unix)]
  {
    let mut limit = libc::rlimit {
      rlim_cur: 0,
      rlim_max: 0,
    };
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
      return connections_for_descriptor_limit(256);
    }
    // macOS GUI children normally inherit a soft limit of 256. Request room
    // for the connection cap without changing the hard limit or the host.
    let requested = limit.rlim_max.min(4096);
    if limit.rlim_cur < requested {
      let raised = libc::rlimit {
        rlim_cur: requested,
        rlim_max: limit.rlim_max,
      };
      if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raised) } == 0 {
        limit = raised;
      }
    }
    connections_for_descriptor_limit(limit.rlim_cur)
  }
  #[cfg(not(unix))]
  {
    MAX_CONCURRENT_CONNECTIONS
  }
}

/// Limit for a direct (no-upstream) dial, name lookup included.
const DIRECT_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

async fn dial_direct(host: &str, port: u16) -> io::Result<TcpStream> {
  crate::dialer::connect_host("direct", host, port, DIRECT_CONNECT_TIMEOUT).await
}

/// With a profile DNS server and an upstream, the wait before the second
/// address of a name gets its own dial through the upstream.
const UPSTREAM_ATTEMPT_DELAY: std::time::Duration = std::time::Duration::from_secs(2);

/// Overall timeout for dialing an UPSTREAM proxy (TCP connect + CONNECT/SOCKS/SS
/// handshake). Without it, an upstream that accepts TCP but stalls before
/// replying hangs the worker task forever and holds a connection slot; under
/// load (e.g. two profiles sharing one proxy) the slots exhaust and the browser
/// sees `ERR_PROXY_CONNECTION_FAILED` until the profile is restarted. A
/// bounded dial fails fast and releases the slot.
pub(crate) const UPSTREAM_DIAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Cap on bytes buffered while waiting for the end of an upstream's CONNECT
/// reply.
const MAX_HTTP_HEADER_BUFFER: usize = 64 * 1024;

/// Host of a buffered `CONNECT host:port HTTP/1.1` request.
fn connect_target_host(request: &[u8]) -> Option<String> {
  let line_end = request
    .iter()
    .position(|&b| b == b'\r' || b == b'\n')
    .unwrap_or(request.len());
  let line = String::from_utf8_lossy(&request[..line_end]);
  let (host, _) = split_authority(line.split_whitespace().nth(1)?);
  (!host.is_empty()).then(|| host.to_string())
}

/// Host and port of a CONNECT authority, `host:port` or `[v6]:port`. The port
/// defaults to 443.
fn split_authority(target: &str) -> (&str, u16) {
  if let Some((host, rest)) = target.strip_prefix('[').and_then(|t| t.split_once(']')) {
    let port = rest.strip_prefix(':').and_then(|p| p.parse().ok());
    return (host, port.unwrap_or(443));
  }
  match target.split_once(':') {
    Some((host, port)) => (host, port.parse().unwrap_or(443)),
    None => (target, 443),
  }
}

/// Warn about a failed tunnel or proxied request, at most once per distinct
/// message every 30s. The target host is cut out of the message: these lines
/// reach the file, and the file must not list the sites a profile visited.
pub(crate) fn warn_upstream_failure(what: &str, err: &str, target_host: Option<&str>) {
  let err = match target_host {
    Some(host) if !host.is_empty() => err.replace(host, "<target>"),
    _ => err.to_string(),
  };
  warn_throttled(&format!("{what} err=\"{err}\""));
}

/// `log::warn!` the line at most once every 30s, with the count it dropped.
/// Stops a connect/DNS storm from writing the same line millions of times.
pub(crate) fn warn_throttled(line: &str) {
  static WORKER_LINES: crate::log_streak::Throttle =
    crate::log_streak::Throttle::new(std::time::Duration::from_secs(30));
  match WORKER_LINES.allow(line) {
    Some(0) => log::warn!("{line}"),
    Some(suppressed) => log::warn!("{line} suppressed_30s={suppressed}"),
    None => {}
  }
}

/// Read an upstream proxy's response to our CONNECT request.
///
/// TCP is a stream, not a sequence of messages, so a single `read` is wrong in
/// both directions: the status line can arrive split from the rest of the
/// headers (a lone `read` would reject a tunnel the upstream actually granted),
/// and the terminating CRLFCRLF can arrive with destination payload appended
/// (those bytes belong to the tunnel). Reads until the header terminator and
/// returns `(headers, bytes_after_headers)`.
async fn read_upstream_connect_response<S: AsyncRead + Unpin>(
  stream: &mut S,
) -> Result<(String, Vec<u8>), Box<dyn std::error::Error>> {
  let mut buffer = Vec::with_capacity(1024);
  let mut chunk = [0u8; 4096];
  // Only the terminator needs finding, so rescanning can resume from just
  // before the previous tail rather than restarting at 0 each read.
  let mut scanned = 0usize;

  loop {
    if buffer.len() > MAX_HTTP_HEADER_BUFFER {
      return Err("upstream proxy CONNECT response headers too large".into());
    }
    let n = tokio::time::timeout(UPSTREAM_DIAL_TIMEOUT, stream.read(&mut chunk))
      .await
      .map_err(|_| "upstream proxy CONNECT response timed out")??;
    if n == 0 {
      return Err("upstream proxy closed the connection during CONNECT".into());
    }
    buffer.extend_from_slice(&chunk[..n]);

    if let Some(pos) = buffer[scanned..]
      .windows(4)
      .position(|w| w == b"\r\n\r\n")
      .map(|p| p + scanned)
    {
      let header_end = pos + 4;
      let headers = String::from_utf8_lossy(&buffer[..header_end]).to_string();
      return Ok((headers, buffer[header_end..].to_vec()));
    }
    scanned = buffer.len().saturating_sub(3);
  }
}

/// `host:port` for a CONNECT line. An IPv6 literal (a SOCKS5 client sends one
/// for `http://[2001:db8::1]/`) needs brackets, or the proxy reads its last
/// group as the port.
pub(crate) fn connect_authority(host: &str, port: u16) -> String {
  if host.parse::<std::net::Ipv6Addr>().is_ok() {
    format!("[{host}]:{port}")
  } else {
    format!("{host}:{port}")
  }
}

/// Perform the HTTP CONNECT handshake over an already-established hop to the
/// proxy and return the tunnelled stream.
///
/// Generic over the hop so the identical handshake runs on a bare `TcpStream`
/// (`http`/`https`) and on a `TlsStream<TcpStream>` (`httpstls`). This is the
/// only place `Proxy-Authorization` is written, so whether those credentials
/// cross the network in the clear is decided entirely by which stream the
/// caller hands in, nothing here can weaken it.
async fn connect_via_http_proxy<S: AsyncStream + 'static>(
  mut proxy_stream: S,
  proxy_host: &str,
  proxy_port: u16,
  target_host: &str,
  target_port: u16,
  upstream: &Url,
) -> Result<BoxedAsyncStream, Box<dyn std::error::Error>> {
  let authority = connect_authority(target_host, target_port);
  let mut connect_req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");

  let (username, password) = upstream_userpass(upstream);
  if !username.is_empty() {
    use base64::{engine::general_purpose, Engine as _};
    let auth = general_purpose::STANDARD.encode(format!("{}:{}", username, password));
    connect_req.push_str(&format!("Proxy-Authorization: Basic {}\r\n", auth));
  }

  connect_req.push_str("\r\n");

  proxy_stream.write_all(connect_req.as_bytes()).await?;

  let (response_headers, coalesced) = read_upstream_connect_response(&mut proxy_stream).await?;
  let status_line = response_headers.lines().next().unwrap_or("").to_string();

  if !response_headers.starts_with("HTTP/1.1 200") && !response_headers.starts_with("HTTP/1.0 200")
  {
    // The caller warns with the status line; the target stays at debug.
    log::debug!(
      "Upstream CONNECT to {}:{} via {}:{} rejected: {}",
      target_host,
      target_port,
      proxy_host,
      proxy_port,
      status_line
    );
    return Err(format!("Upstream proxy CONNECT failed: {status_line}").into());
  }

  // Debug, not info: at info every tunnel the browser opens lands in the
  // worker log, which is a list of the sites the profile visited.
  log::debug!(
    "Upstream CONNECT to {}:{} via {}:{} accepted ({})",
    target_host,
    target_port,
    proxy_host,
    proxy_port,
    status_line
  );

  if coalesced.is_empty() {
    Ok(Box::new(proxy_stream))
  } else {
    // The upstream packed the destination's first bytes into the same
    // segment as its 200. They are tunnel payload, not proxy protocol:
    // replay them ahead of the socket so the client sees an unbroken
    // stream. Server-speaks-first protocols (SMTP/IMAP/SSH banners)
    // reach this reliably.
    log::debug!(
      "Upstream CONNECT response coalesced {} byte(s) of payload; forwarding",
      coalesced.len()
    );
    Ok(Box::new(PrependReader {
      prepended: coalesced,
      prepended_pos: 0,
      inner: proxy_stream,
    }))
  }
}

/// Wrap an established TCP hop to the proxy in TLS, verifying the proxy's
/// certificate against `proxy_host`.
///
/// There is deliberately no opportunistic downgrade and no
/// `danger_accept_invalid_certs` escape hatch: a failed handshake is a failed
/// connection. Certificate verification is what makes this hop resistant to an
/// active man-in-the-middle and not merely to a passive sniffer, and a bypass
/// switch would be clicked the first time a provider hands out a bare IP.
async fn tls_wrap_upstream_hop(
  tcp: TcpStream,
  proxy_host: &str,
) -> Result<tokio_native_tls::TlsStream<TcpStream>, Box<dyn std::error::Error>> {
  let connector = tokio_native_tls::TlsConnector::from(native_tls::TlsConnector::new()?);
  match tokio::time::timeout(UPSTREAM_DIAL_TIMEOUT, connector.connect(proxy_host, tcp)).await {
    Ok(result) => Ok(result?),
    Err(_) => Err(format!("TLS handshake with upstream proxy {proxy_host} timed out").into()),
  }
}

/// Establish a stream to `target_host:target_port`, either directly or through
/// the configured upstream proxy. Shared by the HTTP CONNECT path and the
/// local SOCKS5 server so every upstream type (direct, HTTP/HTTPS CONNECT,
/// TLS-wrapped CONNECT, SOCKS4/5, Shadowsocks) is dialed in exactly one place.
/// Returns a `BoxedAsyncStream` so the caller can tunnel over any upstream
/// uniformly.
///
/// With a profile DNS server, the name is resolved here and the upstream is
/// asked for the address. A bypassed host goes direct and keeps the system
/// resolver: bypass rules name local and intranet hosts that a public
/// resolver cannot answer for.
pub(crate) async fn connect_to_target_via_upstream(
  target_host: &str,
  target_port: u16,
  upstream_url: Option<&str>,
  bypass_matcher: &BypassMatcher,
  resolver: Option<&crate::profile_dns::ProfileResolver>,
) -> Result<BoxedAsyncStream, Box<dyn std::error::Error>> {
  let should_bypass = bypass_matcher.should_bypass(target_host);
  let Some(resolver) = resolver.filter(|_| !should_bypass) else {
    return dial_route(target_host, target_port, upstream_url, should_bypass).await;
  };
  let mut addresses = resolver.resolve(target_host).await?;
  if crate::local_destinations::has_upstream(upstream_url) {
    addresses = crate::local_destinations::without_own_computer(addresses)?;
  }
  let authority = connect_authority(target_host, target_port);
  if matches!(upstream_url, None | Some("DIRECT")) {
    let (stream, _) = crate::dialer::connect_addrs(
      &format!("direct connect to {authority}"),
      addresses
        .iter()
        .map(|ip| SocketAddr::new(*ip, target_port))
        .collect(),
      tokio::time::Instant::now() + DIRECT_CONNECT_TIMEOUT,
      DIRECT_CONNECT_TIMEOUT,
    )
    .await?;
    return Ok(Box::new(stream));
  }
  let what = format!("connect to {authority} through the upstream");
  let failure = match dial_addresses_via_upstream(&addresses, target_port, upstream_url).await {
    Ok((stream, reached)) => {
      resolver.note_reached(reached);
      return Ok(stream);
    }
    Err(failure) => failure,
  };
  let other = resolver.resolve_other_family(target_host, &addresses).await;
  let other = crate::local_destinations::without_own_computer(other).unwrap_or_default();
  if other.is_empty() {
    return Err(failure.into_error(&what, 2 * UPSTREAM_DIAL_TIMEOUT).into());
  }
  match dial_addresses_via_upstream(&other, target_port, upstream_url).await {
    Ok((stream, reached)) => {
      resolver.note_reached(reached);
      Ok(stream)
    }
    Err(failure) => Err(failure.into_error(&what, 2 * UPSTREAM_DIAL_TIMEOUT).into()),
  }
}

/// Dial the first two of `addresses` through the upstream. Each attempt is a
/// whole dial through the upstream, so the second address waits longer, and
/// only a second address gets a turn: it covers an exit that cannot reach the
/// first one.
async fn dial_addresses_via_upstream(
  addresses: &[IpAddr],
  target_port: u16,
  upstream_url: Option<&str>,
) -> Result<(BoxedAsyncStream, IpAddr), crate::dialer::RaceFailure> {
  let plan = crate::dialer::Race {
    stagger: UPSTREAM_ATTEMPT_DELAY,
    attempt_timeout: UPSTREAM_DIAL_TIMEOUT,
    deadline: tokio::time::Instant::now() + 2 * UPSTREAM_DIAL_TIMEOUT,
  };
  let candidates = addresses
    .iter()
    .take(2)
    .map(|ip| SocketAddr::new(*ip, target_port))
    .collect();
  crate::dialer::race(candidates, &plan, |address| async move {
    dial_route(&address.ip().to_string(), target_port, upstream_url, false)
      .await
      .map_err(|e| io::Error::other(e.to_string()))
  })
  .await
  .map(|(stream, address)| (stream, address.ip()))
}

/// Dial `target_host:target_port` over the route as given, with no name
/// resolution of its own: direct when `bypass` is set or there is no upstream.
pub(crate) async fn dial_route(
  target_host: &str,
  target_port: u16,
  upstream_url: Option<&str>,
  should_bypass: bool,
) -> Result<BoxedAsyncStream, Box<dyn std::error::Error>> {
  let target_stream: BoxedAsyncStream = match upstream_url {
    None | Some("DIRECT") => Box::new(dial_direct(target_host, target_port).await?),
    _ if should_bypass => Box::new(dial_direct(target_host, target_port).await?),
    Some(upstream_url_str) => {
      let dialed: Result<BoxedAsyncStream, Box<dyn std::error::Error>> = async {
        let upstream = Url::parse(upstream_url_str)?;
        let scheme = upstream.scheme();

        Ok(match scheme {
          // `https` here is NOT TLS to the proxy: it is a label many providers
          // put on a plaintext CONNECT endpoint, and Donut has always treated it
          // byte-for-byte like `http`. Changing that would silently break every
          // stored `https` proxy, so the encrypted hop is the separate
          // `httpstls` scheme below.
          "http" | "https" => {
            let (proxy_host, proxy_port) = upstream_endpoint(&upstream, 8080);
            let proxy_stream = crate::dialer::connect_host(
              "upstream proxy",
              proxy_host,
              proxy_port,
              UPSTREAM_DIAL_TIMEOUT,
            )
            .await?;

            connect_via_http_proxy(
              proxy_stream,
              proxy_host,
              proxy_port,
              target_host,
              target_port,
              &upstream,
            )
            .await?
          }
          // TLS to the proxy first, CONNECT second. The target hostname and the
          // `Proxy-Authorization` credentials are written only after the
          // handshake, so neither reaches the wire in the clear.
          "httpstls" => {
            let (proxy_host, proxy_port) = upstream_endpoint(&upstream, 443);
            let tcp = crate::dialer::connect_host(
              "upstream proxy",
              proxy_host,
              proxy_port,
              UPSTREAM_DIAL_TIMEOUT,
            )
            .await?;

            let tls = tls_wrap_upstream_hop(tcp, proxy_host).await?;

            connect_via_http_proxy(
              tls,
              proxy_host,
              proxy_port,
              target_host,
              target_port,
              &upstream,
            )
            .await?
          }
          "socks4" | "socks5" => {
            let (socks_host, socks_port) = upstream_endpoint(&upstream, 1080);

            let (username, password) = upstream_userpass(&upstream);
            let auth = (!username.is_empty()).then_some((username.as_str(), password.as_str()));

            let stream = connect_via_socks(
              socks_host,
              socks_port,
              target_host,
              target_port,
              scheme == "socks5",
              auth,
            )
            .await?;
            Box::new(stream)
          }
          "ss" | "shadowsocks" => {
            // Shadowsocks: URL format is ss://method:password@host:port
            // where "method" is the cipher (e.g. aes-256-gcm, chacha20-ietf-poly1305)
            // and "password" is the SS server password.
            let (ss_host, ss_port) = upstream_endpoint(&upstream, 8388);

            // The "username" field carries the cipher method
            let method_str = urlencoding::decode(upstream.username())
              .unwrap_or_default()
              .to_string();
            let password = urlencoding::decode(upstream.password().unwrap_or(""))
              .unwrap_or_default()
              .to_string();

            if method_str.is_empty() || password.is_empty() {
              return Err(
                "Shadowsocks requires method and password (URL: ss://method:password@host:port)"
                  .into(),
              );
            }

            let cipher = method_str.parse::<shadowsocks::crypto::CipherKind>().map_err(|_| {
              format!("Unsupported Shadowsocks cipher: {method_str}. Use e.g. aes-256-gcm, chacha20-ietf-poly1305, aes-128-gcm")
            })?;

            let svr_cfg = shadowsocks::config::ServerConfig::new(
              shadowsocks::config::ServerAddr::from((ss_host.to_string(), ss_port)),
              &password,
              cipher,
            )
            .map_err(|e| format!("Invalid Shadowsocks config: {e}"))?;

            let target_addr = match target_host.parse::<std::net::IpAddr>() {
              Ok(ip) => shadowsocks::relay::Address::SocketAddress(SocketAddr::new(ip, target_port)),
              Err(_) => {
                shadowsocks::relay::Address::DomainNameAddress(target_host.to_string(), target_port)
              }
            };

            Box::new(connect_via_shadowsocks(ss_host, ss_port, &svr_cfg, target_addr).await?)
          }
          crate::ssh_upstream::SCHEME => {
            Box::new(crate::ssh_upstream::connect(&upstream, target_host, target_port).await?)
          }
          _ => {
            return Err(format!("Unsupported upstream proxy scheme: {}", scheme).into());
          }
        })
      }
      .await;
      if let Some(tracker) = get_traffic_tracker() {
        tracker.record_upstream(upstream_outcome(&dialed));
      }
      dialed?
    }
  };

  Ok(target_stream)
}

/// How a dial through the upstream proxy ended, for the route health the app
/// shows. A refusal about the destination still proves the proxy answered.
fn upstream_outcome(
  result: &Result<BoxedAsyncStream, Box<dyn std::error::Error>>,
) -> UpstreamOutcome {
  let error = match result {
    Ok(_) => return UpstreamOutcome::Reached,
    Err(error) => error,
  };
  if let Some(socks) = error.downcast_ref::<async_socks5::Error>() {
    return match socks {
      async_socks5::Error::Io(io) => io_outcome(io),
      async_socks5::Error::Response(_) => UpstreamOutcome::Reached,
      async_socks5::Error::InvalidAuthStatus(_)
      | async_socks5::Error::InvalidAuthSubnegotiation(_)
      | async_socks5::Error::InvalidAuthMethod(_)
      | async_socks5::Error::NoAcceptableMethods => UpstreamOutcome::AuthRefused,
      _ => UpstreamOutcome::ConnectFailed,
    };
  }
  if let Some(io) = error.downcast_ref::<std::io::Error>() {
    return io_outcome(io);
  }
  upstream_outcome_from_text(&error.to_string())
}

fn io_outcome(error: &std::io::Error) -> UpstreamOutcome {
  if error.kind() == std::io::ErrorKind::TimedOut {
    UpstreamOutcome::TimedOut
  } else {
    UpstreamOutcome::ConnectFailed
  }
}

/// The same, for the errors this file writes as text.
fn upstream_outcome_from_text(text: &str) -> UpstreamOutcome {
  if let Some(status) = text.strip_prefix("Upstream proxy CONNECT failed: ") {
    return if status.contains(" 407") {
      UpstreamOutcome::AuthRefused
    } else if status.contains(" 402") {
      UpstreamOutcome::PaymentRequired
    } else {
      UpstreamOutcome::Reached
    };
  }
  if text.contains("timed out") {
    return UpstreamOutcome::TimedOut;
  }
  if text.starts_with("SOCKS4 connection failed")
    || text.starts_with("SOCKS4 does not support")
    || text.starts_with("SOCKS4 target host")
  {
    return UpstreamOutcome::Reached;
  }
  UpstreamOutcome::ConnectFailed
}

/// Bidirectionally relay `client_stream` <-> `target_stream` until either side
/// closes, counting bytes for traffic stats and attributing them to `domain`.
/// The caller is responsible for having already sent any protocol-specific
/// success reply (HTTP `200` or SOCKS5 reply) before calling this.
pub(crate) async fn tunnel_streams(
  client_stream: TcpStream,
  target_stream: BoxedAsyncStream,
  domain: String,
) {
  // Count each payload byte once, when it is successfully written to its
  // destination. Writes to the target are uploads; writes to the client are
  // downloads.
  let mut counting_client = CountingStream::new(client_stream, TrafficDirection::Received);
  let mut counting_target = CountingStream::new(target_stream, TrafficDirection::Sent);

  log::trace!("Starting bidirectional tunnel");

  // Relay both directions in this single task. Spawning one task per
  // direction and returning when the first finishes would detach the
  // surviving copy, leaving it (and both underlying sockets) alive
  // indefinitely when a peer dies without FIN.
  match tokio::io::copy_bidirectional(&mut counting_client, &mut counting_target).await {
    Ok((to_target, to_client)) => {
      log::trace!("Tunneled {to_target} bytes client->target, {to_client} bytes target->client");
    }
    Err(e) => {
      log::debug!("Tunnel ended with error: {e:?}");
    }
  }

  // Log final byte counts and update domain stats
  let final_sent = counting_target.bytes_written.load(Ordering::Relaxed);
  let final_recv = counting_client.bytes_written.load(Ordering::Relaxed);
  log::trace!("Tunnel closed - sent: {final_sent} bytes, received: {final_recv} bytes");

  // Update domain-specific byte counts now that tunnel is complete
  if let Some(tracker) = get_traffic_tracker() {
    tracker.update_domain_bytes(&domain, final_sent, final_recv);
  }
}

#[cfg(test)]
#[path = "proxy_server_plain_http_tests.rs"]
mod plain_http_tests;

#[cfg(test)]
mod tests {
  use super::*;
  use std::io::Write;

  fn matcher_of(names: &[&str]) -> BlocklistMatcher {
    BlocklistMatcher {
      domains: Arc::new(DomainSet::from_lines(&names.join("\n")).unwrap()),
      allowlist_mode: false,
    }
  }

  #[test]
  fn an_allow_list_that_cannot_be_read_stops_the_worker() {
    let missing = tempfile::tempdir().unwrap().path().join("custom.txt");
    let config = |allowlist_mode: bool| {
      ProxyConfig::new("w".to_string(), "DIRECT".to_string(), Some(1))
        .with_blocklist_file(Some(missing.to_string_lossy().into_owned()))
        .with_dns_allowlist_mode(allowlist_mode)
    };

    let error = load_domain_list(&config(true)).err().unwrap();
    assert_eq!(worker_exit_code(&error), EXIT_ALLOWLIST_UNREADABLE);
    let unfiltered = load_domain_list(&config(false)).unwrap();
    assert!(!unfiltered.is_blocked("tracker.net"));
    assert_eq!(worker_exit_code(&io::Error::other("port in use")), 1);
  }

  #[test]
  fn parent_domains_match_and_lookalikes_do_not() {
    let matcher = matcher_of(&["example.com", "co.uk"]);
    assert!(matcher.is_blocked("deep.sub.example.com"));
    assert!(matcher.is_blocked("shop.co.uk"));
    assert!(!matcher.is_blocked("example.com.evil.net"));
    assert!(!matcher.is_blocked("com"));
    assert!(!matcher.is_blocked("xexample.com"));
  }

  #[test]
  fn only_a_proxy_that_does_not_answer_counts_against_the_route() {
    assert_eq!(
      upstream_outcome_from_text("upstream proxy connect to gw:8080 timed out"),
      UpstreamOutcome::TimedOut
    );
    assert_eq!(
      upstream_outcome_from_text("upstream proxy closed the connection during CONNECT"),
      UpstreamOutcome::ConnectFailed
    );
    assert_eq!(
      upstream_outcome_from_text(
        "Upstream proxy CONNECT failed: HTTP/1.1 407 Proxy Authentication Required"
      ),
      UpstreamOutcome::AuthRefused
    );
    assert_eq!(
      upstream_outcome_from_text("Upstream proxy CONNECT failed: HTTP/1.1 402 user reached limit"),
      UpstreamOutcome::PaymentRequired
    );
    // The proxy answered; the site behind it is the one that failed.
    assert_eq!(
      upstream_outcome_from_text("Upstream proxy CONNECT failed: HTTP/1.1 502 Bad Gateway"),
      UpstreamOutcome::Reached
    );
    assert_eq!(
      upstream_outcome_from_text("SOCKS4 connection failed"),
      UpstreamOutcome::Reached
    );
  }

  #[test]
  fn dial_errors_are_classified_by_their_type() {
    let refused: Result<BoxedAsyncStream, Box<dyn std::error::Error>> = Err(Box::new(
      std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "refused"),
    ));
    assert_eq!(upstream_outcome(&refused), UpstreamOutcome::ConnectFailed);
    let target: Result<BoxedAsyncStream, Box<dyn std::error::Error>> = Err(Box::new(
      async_socks5::Error::Response(async_socks5::UnsuccessfulReply::HostUnreachable),
    ));
    assert_eq!(upstream_outcome(&target), UpstreamOutcome::Reached);
    let auth: Result<BoxedAsyncStream, Box<dyn std::error::Error>> =
      Err(Box::new(async_socks5::Error::InvalidAuthStatus(1)));
    assert_eq!(upstream_outcome(&auth), UpstreamOutcome::AuthRefused);
  }

  #[test]
  #[cfg(unix)]
  fn connection_budget_leaves_room_for_dns_and_worker_files() {
    assert_eq!(connections_for_descriptor_limit(128), 10);
    assert_eq!(connections_for_descriptor_limit(256), 32);
    assert_eq!(
      connections_for_descriptor_limit(4096),
      MAX_CONCURRENT_CONNECTIONS
    );
    assert_eq!(
      connections_for_descriptor_limit(u64::MAX),
      MAX_CONCURRENT_CONNECTIONS
    );
    assert_eq!(connections_for_descriptor_limit(32), 1);
  }

  /// Build an upstream URL with `urlencoding::encode`-d user/pass,
  /// mirroring what `proxy_manager::build_proxy_url` actually emits
  fn parse_encoded_upstream(scheme: &str, user: &str, pass: &str) -> Url {
    let s = format!(
      "{}://{}:{}@127.0.0.1:1080",
      scheme,
      urlencoding::encode(user),
      urlencoding::encode(pass),
    );
    Url::parse(&s).unwrap()
  }

  #[test]
  fn upstream_userpass_handles_plain_ascii() {
    let u = parse_encoded_upstream("socks5", "alice", "secret123");
    assert_eq!(upstream_userpass(&u), ("alice".into(), "secret123".into()));
  }

  #[test]
  fn upstream_userpass_decodes_special_chars() {
    // These characters all get percent-encoded by build_proxy_url before
    // landing in the URL, and must be decoded back to the original literal
    // before being handed off to the upstream
    let cases = [
      ("alice", "p@ssw0rd"),
      ("alice", "p:assw0rd"),
      ("alice", "p ass word"),
      ("alice", "abc/d+e=f"),
      ("alice", "100%off!"),
      ("alice", "测试密码"),
      ("u@name", "v@lue"),
    ];
    for (user, pass) in cases {
      let u = parse_encoded_upstream("socks5", user, pass);
      assert_eq!(
        upstream_userpass(&u),
        (user.to_string(), pass.to_string()),
        "decode failed: user={user:?} pass={pass:?}"
      );
    }
  }

  #[test]
  fn upstream_userpass_empty_when_no_credentials() {
    let u = Url::parse("socks5://127.0.0.1:1080").unwrap();
    assert_eq!(upstream_userpass(&u), (String::new(), String::new()));
  }

  #[test]
  fn upstream_userpass_handles_username_only() {
    let s = format!("socks5://{}@127.0.0.1:1080", urlencoding::encode("u@name"));
    let u = Url::parse(&s).unwrap();
    assert_eq!(upstream_userpass(&u), ("u@name".into(), String::new()));
  }

  #[test]
  fn upstream_log_value_never_contains_credentials() {
    assert_eq!(
      redacted_upstream("http://user:p%40ss@example.com:8080"),
      "http://example.com:8080"
    );
    assert_eq!(redacted_upstream("not a URL"), "<redacted>");
    assert_eq!(redacted_upstream(""), "none");
  }

  fn endpoint_of(url: &str, fallback_port: u16) -> (String, u16) {
    let url = Url::parse(url).unwrap();
    let (host, port) = upstream_endpoint(&url, fallback_port);
    (host.to_string(), port)
  }

  #[test]
  fn an_upstream_on_its_schemes_default_port_is_dialed_there() {
    let built =
      crate::proxy_storage::build_proxy_url("http", "proxy.example.com", 80, Some("u"), Some("p"));
    assert_eq!(endpoint_of(&built, 8080), ("proxy.example.com".into(), 80));
    assert_eq!(
      endpoint_of("https://u:p@proxy.example.com:443", 8080),
      ("proxy.example.com".into(), 443)
    );
    assert_eq!(redacted_upstream(&built), "http://proxy.example.com:80");
    assert_eq!(
      redacted_upstream("https://proxy.example.com:443"),
      "https://proxy.example.com:443"
    );
  }

  #[test]
  fn an_upstream_port_is_dialed_as_written() {
    assert_eq!(
      endpoint_of("http://proxy.example.com:3128", 8080),
      ("proxy.example.com".into(), 3128)
    );
    assert_eq!(
      endpoint_of("https://proxy.example.com:80", 8080),
      ("proxy.example.com".into(), 80)
    );
    assert_eq!(
      endpoint_of("socks5://[::1]:1081", 1080),
      ("::1".into(), 1081)
    );
    assert_eq!(
      endpoint_of("httpstls://proxy.example.com:8443", 443),
      ("proxy.example.com".into(), 8443)
    );
  }

  #[test]
  fn an_upstream_without_a_port_uses_its_schemes_default_then_the_fallback() {
    assert_eq!(
      endpoint_of("http://proxy.example.com", 8080),
      ("proxy.example.com".into(), 80)
    );
    assert_eq!(
      endpoint_of("socks5://proxy.example.com", 1080),
      ("proxy.example.com".into(), 1080)
    );
    assert_eq!(
      endpoint_of("ss://aes-256-gcm:pw@proxy.example.com", 8388),
      ("proxy.example.com".into(), 8388)
    );
    assert_eq!(
      endpoint_of("httpstls://proxy.example.com", 443),
      ("proxy.example.com".into(), 443)
    );
  }

  #[test]
  fn test_blocklist_exact_match() {
    let matcher = matcher_of(&["example.com", "tracker.net"]);

    assert!(matcher.is_blocked("example.com"));
    assert!(matcher.is_blocked("tracker.net"));
    assert!(!matcher.is_blocked("safe.com"));
  }

  #[test]
  fn test_blocklist_subdomain_match() {
    let matcher = matcher_of(&["example.com"]);

    assert!(matcher.is_blocked("foo.example.com"));
    assert!(matcher.is_blocked("bar.baz.example.com"));
    assert!(matcher.is_blocked("a.b.c.example.com"));
  }

  #[tokio::test]
  async fn a_socks4_upstream_receives_a_hostname_as_socks4a() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
      let (mut socket, _) = listener.accept().await.unwrap();
      let mut request = vec![0_u8; 8 + 1 + "example.com".len() + 1];
      socket.read_exact(&mut request).await.unwrap();
      socket
        .write_all(&[0, 0x5A, 0, 0, 0, 0, 0, 0])
        .await
        .unwrap();
      request
    });

    connect_via_socks("127.0.0.1", port, "example.com", 443, false, None)
      .await
      .expect("SOCKS4a connect");
    let request = server.await.unwrap();
    assert_eq!(&request[..8], &[4, 1, 1, 187, 0, 0, 0, 1]);
    assert_eq!(&request[8..], b"\0example.com\0");
  }

  #[test]
  fn a_connect_authority_brackets_ipv6_literals_only() {
    assert_eq!(connect_authority("2001:db8::1", 443), "[2001:db8::1]:443");
    assert_eq!(connect_authority("203.0.113.5", 80), "203.0.113.5:80");
    assert_eq!(connect_authority("example.com", 443), "example.com:443");
  }

  #[test]
  fn a_connect_target_with_an_ipv6_literal_keeps_its_address() {
    assert_eq!(split_authority("[2001:db8::1]:8443"), ("2001:db8::1", 8443));
    assert_eq!(split_authority("[2001:db8::1]"), ("2001:db8::1", 443));
    assert_eq!(split_authority("example.com:80"), ("example.com", 80));
    assert_eq!(split_authority("example.com"), ("example.com", 443));
    assert_eq!(
      connect_target_host(b"CONNECT [2001:db8::1]:443 HTTP/1.1\r\n\r\n").as_deref(),
      Some("2001:db8::1")
    );
  }

  #[test]
  fn a_fully_qualified_name_with_a_trailing_dot_is_still_blocked() {
    let matcher = matcher_of(&["tracker.com"]);

    assert!(matcher.is_blocked("tracker.com."));
    assert!(matcher.is_blocked("ads.TRACKER.com."));
    assert!(!matcher.is_blocked("safe.com."));
  }

  #[test]
  fn test_blocklist_no_false_positives() {
    let matcher = matcher_of(&["example.com"]);

    // "notexample.com" should NOT match "example.com"
    assert!(!matcher.is_blocked("notexample.com"));
    assert!(!matcher.is_blocked("myexample.com"));
    // But subdomain should
    assert!(matcher.is_blocked("sub.example.com"));
  }

  #[test]
  fn test_blocklist_empty_blocks_nothing() {
    let matcher = BlocklistMatcher::new();
    assert!(!matcher.is_blocked("anything.com"));
    assert!(!matcher.is_blocked("example.com"));
  }

  #[test]
  fn test_allowlist_mode_blocks_everything_not_listed() {
    let mut matcher = matcher_of(&["example.com", "api.trusted.io"]);
    matcher.allowlist_mode = true;

    // Listed domains (and their subdomains) are allowed.
    assert!(!matcher.is_blocked("example.com"));
    assert!(!matcher.is_blocked("cdn.example.com"));
    assert!(!matcher.is_blocked("api.trusted.io"));
    // Everything else is blocked.
    assert!(matcher.is_blocked("evil.com"));
    assert!(matcher.is_blocked("trusted.io")); // parent of api.trusted.io is NOT allowed
    assert!(matcher.is_blocked("google.com"));
  }

  #[test]
  fn test_allowlist_mode_empty_fails_open() {
    let mut matcher = BlocklistMatcher::new();
    matcher.allowlist_mode = true;
    // Empty allowlist would block everything and brick the browser — fail open.
    assert!(!matcher.is_blocked("anything.com"));
  }

  #[test]
  fn test_blocklist_case_insensitive() {
    let matcher = matcher_of(&["example.com"]);

    assert!(matcher.is_blocked("EXAMPLE.COM"));
    assert!(matcher.is_blocked("Example.Com"));
    assert!(matcher.is_blocked("FOO.EXAMPLE.COM"));
  }

  #[test]
  fn test_blocklist_from_file() {
    let mut tmpfile = tempfile::NamedTempFile::new().unwrap();
    writeln!(tmpfile, "# This is a comment").unwrap();
    writeln!(tmpfile).unwrap();
    writeln!(tmpfile, "tracker.example.com").unwrap();
    writeln!(tmpfile, "ads.network.com").unwrap();
    writeln!(tmpfile, "# Another comment").unwrap();
    writeln!(tmpfile, "malware.site").unwrap();
    tmpfile.flush().unwrap();

    let matcher = BlocklistMatcher::from_file(tmpfile.path().to_str().unwrap()).unwrap();

    assert!(matcher.is_blocked("tracker.example.com"));
    assert!(matcher.is_blocked("ads.network.com"));
    assert!(matcher.is_blocked("malware.site"));
    assert!(matcher.is_blocked("sub.malware.site"));
    assert!(!matcher.is_blocked("safe.com"));
    // Comments and empty lines should be skipped: 3 domains loaded
    assert_eq!(matcher.domains.len(), 3);
  }

  /// Serve one canned upstream CONNECT reply, written as the given segments so
  /// the reader is forced to cope with real TCP framing.
  async fn serve_connect_reply(
    segments: Vec<&'static [u8]>,
  ) -> (TcpStream, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
      let (mut s, _) = listener.accept().await.unwrap();
      let _ = s.set_nodelay(true);
      for seg in segments {
        if s.write_all(seg).await.is_err() {
          return;
        }
        let _ = s.flush().await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
      }
      // Hold the connection open so the reader never sees a premature EOF.
      tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    });
    let client = TcpStream::connect(addr).await.unwrap();
    (client, server)
  }

  #[tokio::test]
  async fn read_upstream_connect_response_forwards_coalesced_payload() {
    // The upstream packs the destination's first bytes into the same segment as
    // its 200. Dropping them corrupts the tunnel for any server-speaks-first
    // protocol, so they must come back as leftover for the caller to replay.
    let (mut client, server) = serve_connect_reply(vec![
      b"HTTP/1.1 200 Connection Established\r\n\r\nSSH-2.0-OpenSSH_9.6",
    ])
    .await;

    let (headers, leftover) = read_upstream_connect_response(&mut client).await.unwrap();
    assert!(headers.starts_with("HTTP/1.1 200"));
    assert_eq!(leftover, b"SSH-2.0-OpenSSH_9.6");
    server.abort();
  }

  #[tokio::test]
  async fn read_upstream_connect_response_accepts_split_status_line() {
    // A single read would see only "HTTP/1.1 " here and reject a tunnel the
    // upstream actually granted.
    let (mut client, server) = serve_connect_reply(vec![
      b"HTTP/1.1 ",
      b"200 Connection Established\r\n",
      b"Proxy-Agent: squid\r\n\r\n",
    ])
    .await;

    let (headers, leftover) = read_upstream_connect_response(&mut client).await.unwrap();
    assert!(headers.starts_with("HTTP/1.1 200"));
    assert!(headers.contains("Proxy-Agent: squid"));
    assert!(
      leftover.is_empty(),
      "no payload followed the headers, so nothing should be replayed"
    );
    server.abort();
  }

  #[tokio::test]
  async fn read_upstream_connect_response_waits_for_terminator_across_segments() {
    // The terminating CRLFCRLF straddles two segments. Without a scan that
    // spans the boundary the reader would miss it and relay header bytes into
    // the tunnel as if they were payload.
    let (mut client, server) = serve_connect_reply(vec![
      b"HTTP/1.1 200 OK\r\nProxy-Agent: x\r",
      b"\n\r\nPAYLOAD",
    ])
    .await;

    let (headers, leftover) = read_upstream_connect_response(&mut client).await.unwrap();
    assert!(headers.ends_with("\r\n\r\n"));
    assert_eq!(leftover, b"PAYLOAD");
    server.abort();
  }

  #[tokio::test]
  async fn read_upstream_connect_response_errors_on_early_close() {
    let (mut client, server) = serve_connect_reply(vec![]).await;
    // serve_connect_reply holds the socket open with no data; a closed upstream
    // is simulated by dropping the server task and shutting the peer down.
    server.abort();
    let _ = client.shutdown().await;
    let result = read_upstream_connect_response(&mut client).await;
    assert!(result.is_err(), "a CONNECT with no reply must not succeed");
  }

  #[tokio::test]
  #[serial_test::serial]
  async fn tunnel_traffic_counts_chunked_duplex_bytes_once_per_direction() {
    let temp_dir = tempfile::tempdir().unwrap();
    let _cache_guard = crate::app_dirs::set_test_cache_dir(temp_dir.path().to_path_buf());
    let profile_id = "traffic-counting-profile";
    let domain = "counting.example";
    init_traffic_tracker(
      "traffic-counting-proxy".into(),
      Some(profile_id.into()),
      true,
    );
    let tracker = get_traffic_tracker().unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (browser_result, accepted_result) =
      tokio::join!(TcpStream::connect(addr), listener.accept());
    let browser_stream = browser_result.unwrap();
    let (proxy_client_stream, _) = accepted_result.unwrap();

    // Keep the duplex buffer deliberately small so client-to-target writes
    // must make partial progress while both directions remain active.
    let (proxy_target_stream, target_stream) = tokio::io::duplex(11);
    let tunnel = tokio::spawn(tunnel_streams(
      proxy_client_stream,
      Box::new(proxy_target_stream),
      domain.into(),
    ));

    let upload_chunks = vec![vec![0x11; 3], vec![0x22; 31], vec![0x33; 8_193]];
    let download_chunks = vec![vec![0x44; 5], vec![0x55; 47], vec![0x66; 5_003]];
    let expected_upload = upload_chunks.concat();
    let expected_download = download_chunks.concat();
    let upload_len = expected_upload.len();
    let download_len = expected_download.len();

    let (browser_reader, mut browser_writer) = browser_stream.into_split();
    let (target_reader, mut target_writer) = tokio::io::split(target_stream);
    let transfer = async move {
      let send_upload = async move {
        for chunk in upload_chunks {
          browser_writer.write_all(&chunk).await.unwrap();
          tokio::task::yield_now().await;
        }
        browser_writer.flush().await.unwrap();
        browser_writer
      };
      let send_download = async move {
        for chunk in download_chunks {
          target_writer.write_all(&chunk).await.unwrap();
          tokio::task::yield_now().await;
        }
        target_writer.flush().await.unwrap();
        target_writer
      };
      let receive_upload = async move {
        let mut target_reader = target_reader;
        let mut bytes = vec![0; upload_len];
        target_reader.read_exact(&mut bytes).await.unwrap();
        (target_reader, bytes)
      };
      let receive_download = async move {
        let mut browser_reader = browser_reader;
        let mut bytes = vec![0; download_len];
        browser_reader.read_exact(&mut bytes).await.unwrap();
        (browser_reader, bytes)
      };

      tokio::join!(send_upload, send_download, receive_upload, receive_download)
    };

    let (
      mut browser_writer,
      mut target_writer,
      (target_reader, actual_upload),
      (browser_reader, actual_download),
    ) = tokio::time::timeout(std::time::Duration::from_secs(5), transfer)
      .await
      .expect("duplex transfer timed out");

    assert_eq!(actual_upload, expected_upload);
    assert_eq!(actual_download, expected_download);
    assert!(
      !tunnel.is_finished(),
      "the tunnel should remain live until its peers close"
    );
    assert_eq!(
      tracker.get_snapshot(),
      (upload_len as u64, download_len as u64, 0),
      "global counters must update in real time without double-counting"
    );

    let (browser_shutdown, target_shutdown) =
      tokio::join!(browser_writer.shutdown(), target_writer.shutdown());
    browser_shutdown.unwrap();
    target_shutdown.unwrap();
    drop((browser_writer, target_writer, browser_reader, target_reader));
    tokio::time::timeout(std::time::Duration::from_secs(5), tunnel)
      .await
      .expect("tunnel did not close")
      .expect("tunnel task panicked");

    assert_eq!(
      tracker.get_snapshot(),
      (upload_len as u64, download_len as u64, 0),
      "closing the tunnel must not add another copy of its traffic"
    );
    assert_eq!(
      tracker.flush_to_disk().unwrap(),
      Some((upload_len as u64, download_len as u64))
    );

    let stats = crate::traffic_stats::load_traffic_stats(profile_id).unwrap();
    assert_eq!(stats.total_bytes_sent, upload_len as u64);
    assert_eq!(stats.total_bytes_received, download_len as u64);
    let domain_stats = stats.domains.get(domain).unwrap();
    assert_eq!(domain_stats.bytes_sent, upload_len as u64);
    assert_eq!(domain_stats.bytes_received, download_len as u64);
  }

  /// Dial `connect_to_target_via_upstream` at a listener that never answers and
  /// return the first bytes it puts on the wire.
  ///
  /// The dial cannot complete (nothing on the far end speaks proxy or TLS), and
  /// that is the point: what matters is what leaves this machine BEFORE the
  /// other side has proved anything.
  async fn first_bytes_sent_to_upstream(scheme: &str) -> Vec<u8> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let upstream = format!("{scheme}://donutuser:hunter2secret@127.0.0.1:{port}");

    let dial = tokio::spawn(async move {
      let matcher = BypassMatcher::new(&[]);
      let _ = connect_to_target_via_upstream(
        "private-target.example.com",
        443,
        Some(&upstream),
        &matcher,
        None,
      )
      .await;
    });

    let (mut server, _) = listener.accept().await.unwrap();
    let mut buf = vec![0u8; 4096];
    let n = tokio::time::timeout(std::time::Duration::from_secs(10), server.read(&mut buf))
      .await
      .expect("upstream saw no bytes at all before the timeout")
      .expect("reading from the mock upstream failed");
    buf.truncate(n);

    dial.abort();
    buf
  }

  #[tokio::test]
  async fn httpstls_upstream_negotiates_tls_before_writing_anything_readable() {
    // This is the whole point of the type. Nothing readable may reach the wire
    // ahead of the TLS handshake: not the CONNECT verb, not the target host,
    // and above all not the Proxy-Authorization credentials. The handshake here
    // never completes, which proves the credentials never left the machine.
    let first = first_bytes_sent_to_upstream("httpstls").await;

    assert_eq!(
      first.first().copied(),
      Some(0x16),
      "the first byte must be a TLS handshake record (0x16), got {:02x?}",
      &first[..first.len().min(16)]
    );

    let as_text = String::from_utf8_lossy(&first);
    for secret in [
      "CONNECT ",
      "Proxy-Authorization",
      "private-target.example.com",
      "donutuser",
      "hunter2secret",
    ] {
      assert!(
        !as_text.contains(secret),
        "a CONNECT detail or credential reached the wire in the clear on an httpstls upstream"
      );
    }
  }

  #[tokio::test]
  async fn http_upstream_still_writes_a_plaintext_connect() {
    // The counterpart, pinning today's behaviour rather than wishing it away.
    // If this ever stops holding, the `http` path changed and every stored
    // plaintext proxy changed with it.
    let first = first_bytes_sent_to_upstream("http").await;
    let as_text = String::from_utf8_lossy(&first);

    assert!(
      as_text.starts_with("CONNECT private-target.example.com:443 "),
      "expected a plaintext CONNECT, got {as_text:?}"
    );
    assert!(
      as_text.contains("Proxy-Authorization: Basic "),
      "expected plaintext proxy credentials, got {as_text:?}"
    );
  }

  #[tokio::test]
  async fn https_upstream_is_a_plaintext_hop_despite_the_name() {
    // `https` is a provider label, not TLS to the proxy. The UI now says so;
    // this is the assertion that keeps the code and the copy agreeing.
    let first = first_bytes_sent_to_upstream("https").await;
    assert!(
      String::from_utf8_lossy(&first).starts_with("CONNECT "),
      "the `https` type must keep behaving exactly like `http`"
    );
    assert_ne!(
      first.first().copied(),
      Some(0x16),
      "`https` must not have silently become a TLS hop"
    );
  }

  #[tokio::test]
  async fn httpstls_refuses_a_hop_that_answers_in_plaintext() {
    // The downgrade case: a proxy (or something sitting in front of it)
    // answering the way a plaintext CONNECT endpoint would. There is no
    // opportunistic fallback, a failed handshake is a failed connection, or
    // the whole type is worth nothing against an active attacker.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    let server = tokio::spawn(async move {
      let (mut socket, _) = listener.accept().await.unwrap();
      let mut scratch = [0u8; 1024];
      let _ = socket.read(&mut scratch).await;
      let _ = socket
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await;
      tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    });

    let upstream = format!("httpstls://user:pass@127.0.0.1:{port}");
    let matcher = BypassMatcher::new(&[]);
    let result = tokio::time::timeout(
      std::time::Duration::from_secs(20),
      connect_to_target_via_upstream("example.com", 443, Some(&upstream), &matcher, None),
    )
    .await
    .expect("the dial must not hang");

    assert!(
      result.is_err(),
      "a plaintext answer must not yield a usable tunnel on an httpstls upstream"
    );
    server.abort();
  }

  #[tokio::test]
  async fn build_reqwest_client_with_proxy_accepts_the_tls_scheme() {
    // reqwest rejects the `httpstls` scheme outright, so without the rewrite
    // every plain-HTTP request through such a proxy fails to build a client.
    build_reqwest_client_with_proxy("httpstls://user:pass@proxy.example.com:443")
      .expect("httpstls must build a reqwest client");
    build_reqwest_client_with_proxy("http://proxy.example.com:8080")
      .expect("http must keep building a reqwest client");
  }

  #[tokio::test]
  async fn prepend_reader_replays_payload_over_a_non_tcp_stream() {
    // The coalesced-payload replay has to survive the TLS stream type, not just
    // TcpStream. `duplex` stands in for any non-TCP AsyncRead+AsyncWrite.
    let (mut peer, inner) = tokio::io::duplex(1024);
    peer.write_all(b"-rest-of-stream").await.unwrap();

    let mut reader = PrependReader {
      prepended: b"replayed-".to_vec(),
      prepended_pos: 0,
      inner,
    };

    let mut got = [0u8; 24];
    let mut filled = 0;
    while filled < got.len() {
      let n = reader.read(&mut got[filled..]).await.unwrap();
      assert_ne!(n, 0, "stream ended before the expected bytes arrived");
      filled += n;
    }
    assert_eq!(&got[..filled], b"replayed--rest-of-stream");
  }

  #[tokio::test]
  async fn read_upstream_connect_response_works_off_a_non_tcp_stream() {
    // Guards the generic bound: a `&mut TcpStream` signature would not compile
    // against the TLS stream the httpstls path hands it.
    let (mut peer, mut inner) = tokio::io::duplex(1024);
    peer
      .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\nBANNER")
      .await
      .unwrap();

    let (headers, leftover) = read_upstream_connect_response(&mut inner).await.unwrap();
    assert!(headers.starts_with("HTTP/1.1 200"));
    assert_eq!(leftover, b"BANNER");
  }

  #[test]
  fn test_blocklist_comments_skipped() {
    let mut tmpfile = tempfile::NamedTempFile::new().unwrap();
    writeln!(tmpfile, "# Title: HaGeZi's Light DNS Blocklist").unwrap();
    writeln!(tmpfile, "# Description: test").unwrap();
    writeln!(tmpfile, "# Version: 2026.0330.0928.01").unwrap();
    writeln!(tmpfile).unwrap();
    writeln!(tmpfile, "domain1.com").unwrap();
    writeln!(tmpfile, "domain2.com").unwrap();
    tmpfile.flush().unwrap();

    let matcher = BlocklistMatcher::from_file(tmpfile.path().to_str().unwrap()).unwrap();
    assert_eq!(matcher.domains.len(), 2);
    assert!(matcher.is_blocked("domain1.com"));
    assert!(matcher.is_blocked("domain2.com"));
  }
}
