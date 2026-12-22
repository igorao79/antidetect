//! Destinations that never leave through a profile's proxy (fork).
//!
//! `localhost`, a loopback address, an address of the local link or the
//! unspecified address mean "the computer that opens the connection". Sent
//! through a proxy that is the proxy's own computer, where a page has no
//! business. Such a destination is refused when there is an upstream; a bypass
//! rule that names it sends it to this computer instead, as the person asked.
//! Private ranges stay reachable: they are what a VPN is for.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::bypass_rules::BypassMatcher;

pub(crate) const REFUSAL: &str = "Addresses of the computer itself are not opened through a proxy";

/// A name whose only addresses are the computer's own.
#[derive(Debug)]
pub(crate) struct Refused;

impl fmt::Display for Refused {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(REFUSAL)
  }
}

impl std::error::Error for Refused {}

pub(crate) fn is_refusal(error: &(dyn std::error::Error + 'static)) -> bool {
  error.is::<Refused>()
}

/// What a dial came to, or `None` when it was refused.
pub(crate) fn unless_refused<T>(
  dialed: Result<T, Box<dyn std::error::Error>>,
) -> Result<Option<T>, Box<dyn std::error::Error>> {
  match dialed {
    Ok(reached) => Ok(Some(reached)),
    Err(e) if is_refusal(e.as_ref()) => Ok(None),
    Err(e) => Err(e),
  }
}

pub(crate) fn has_upstream(upstream_url: Option<&str>) -> bool {
  upstream_url.is_some_and(|url| url != "DIRECT")
}

/// Whether a request for `host` must not be sent to the upstream.
pub(crate) fn refused(host: &str, upstream_url: Option<&str>, bypass: &BypassMatcher) -> bool {
  has_upstream(upstream_url)
    && !local_targets_allowed()
    && names_own_computer(host)
    && !bypass.should_bypass(host)
}

/// The addresses of a name that may be asked of the upstream.
pub(crate) fn without_own_computer(addresses: Vec<IpAddr>) -> Result<Vec<IpAddr>, Refused> {
  if local_targets_allowed() {
    return Ok(addresses);
  }
  let kept: Vec<IpAddr> = addresses
    .into_iter()
    .filter(|address| !is_own_computer(*address))
    .collect();
  if kept.is_empty() {
    return Err(Refused);
  }
  Ok(kept)
}

/// Tests put their sites on this computer behind a proxy that runs on it too.
/// A release build never looks at the variable.
fn local_targets_allowed() -> bool {
  cfg!(debug_assertions) && std::env::var("OWL_ALLOW_LOCAL_TARGETS").is_ok_and(|v| v == "1")
}

/// Whether a host as a browser writes it is the computer itself: a name kept
/// for it, or an address in any spelling (`127.1`, `0x7f000001`, `[::1]`).
pub(crate) fn names_own_computer(host: &str) -> bool {
  let host = crate::proxy_storage::bare_host(host).trim_end_matches('.');
  let address = host.parse::<IpAddr>().ok().or_else(|| {
    // The spellings a URL allows besides four numbers.
    match url::Host::parse(host) {
      Ok(url::Host::Ipv4(ip)) => Some(IpAddr::V4(ip)),
      Ok(url::Host::Ipv6(ip)) => Some(IpAddr::V6(ip)),
      _ => None,
    }
  });
  if let Some(address) = address {
    return is_own_computer(address);
  }
  let name = host.to_ascii_lowercase();
  matches!(
    name.as_str(),
    "localhost" | "localhost.localdomain" | "ip6-localhost" | "ip6-loopback"
  ) || name.ends_with(".localhost")
}

pub(crate) fn is_own_computer(address: IpAddr) -> bool {
  match address {
    IpAddr::V4(v4) => is_own_computer_v4(v4),
    IpAddr::V6(v6) => {
      v6.is_loopback()
        || v6.is_unspecified()
        || v6.is_unicast_link_local()
        || embedded_v4(v6).is_some_and(is_own_computer_v4)
    }
  }
}

fn is_own_computer_v4(address: Ipv4Addr) -> bool {
  // All of 0.0.0.0/8 is "this network", which some systems answer themselves.
  address.is_loopback() || address.is_link_local() || address.octets()[0] == 0
}

/// The IPv4 address an IPv6 one stands for: mapped, compatible, or behind the
/// well-known NAT64 prefix.
fn embedded_v4(address: Ipv6Addr) -> Option<Ipv4Addr> {
  let segments = address.segments();
  let tail = || {
    let [.., a, b, c, d] = address.octets();
    Ipv4Addr::new(a, b, c, d)
  };
  match segments {
    [0, 0, 0, 0, 0, 0 | 0xffff, ..] => Some(tail()),
    [0x64, 0xff9b, 0, 0, 0, 0, ..] => Some(tail()),
    _ => None,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::sync::atomic::{AtomicUsize, Ordering};
  use std::sync::Arc;
  use std::time::Duration;
  use tokio::io::{AsyncReadExt, AsyncWriteExt};
  use tokio::net::{TcpListener, TcpStream};

  const PROXY: Option<&str> = Some("socks5://198.51.100.7:1080");

  fn no_rules() -> BypassMatcher {
    BypassMatcher::new(&[])
  }

  #[test]
  fn the_computers_own_addresses_are_not_sent_to_a_proxy() {
    for host in [
      "localhost",
      "LOCALHOST.",
      "app.localhost",
      "127.0.0.1",
      "127.8.9.10",
      "127.1",
      "2130706433",
      "0x7f.0.0.1",
      "0.0.0.0",
      "169.254.10.20",
      "::1",
      "[::1]",
      "::",
      "fe80::1",
      "::ffff:127.0.0.1",
      "::ffff:169.254.1.1",
      "64:ff9b::7f00:1",
    ] {
      assert!(refused(host, PROXY, &no_rules()), "{host}");
    }
  }

  #[test]
  fn every_other_address_is_sent_to_the_proxy() {
    for host in [
      "example.com",
      "localhost.example.com",
      "mylocalhost",
      "10.0.0.5",
      "192.168.1.1",
      "172.16.3.4",
      "100.64.0.1",
      "fd00::5",
      "203.0.113.4",
      "2606:4700::1111",
      "::ffff:192.168.1.1",
      "",
    ] {
      assert!(!refused(host, PROXY, &no_rules()), "{host}");
    }
  }

  #[test]
  fn a_bypass_rule_opens_it_on_this_computer() {
    let rules = BypassMatcher::new(&["localhost".to_string(), "127.0.0.0/8".to_string()]);
    assert!(!refused("localhost", PROXY, &rules));
    assert!(!refused("127.0.0.1", PROXY, &rules));
    assert!(refused("::1", PROXY, &rules), "no rule names it");
  }

  #[test]
  fn without_a_proxy_nothing_is_refused() {
    assert!(!refused("127.0.0.1", None, &no_rules()));
    assert!(!refused("localhost", Some("DIRECT"), &no_rules()));
  }

  #[test]
  fn a_name_keeps_only_the_addresses_that_may_be_asked_of_the_proxy() {
    let ip = |text: &str| text.parse::<IpAddr>().unwrap();
    assert_eq!(
      without_own_computer(vec![ip("127.0.0.1"), ip("203.0.113.4")]).unwrap(),
      [ip("203.0.113.4")]
    );
    assert!(without_own_computer(vec![ip("0.0.0.0"), ip("::1")]).is_err());
  }

  /// A listener on this computer that counts who comes and answers like a site.
  async fn local_site() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let visits = Arc::new(AtomicUsize::new(0));
    let counter = visits.clone();
    tokio::spawn(async move {
      while let Ok((mut stream, _)) = listener.accept().await {
        counter.fetch_add(1, Ordering::SeqCst);
        tokio::spawn(async move {
          let _ = stream.read(&mut [0u8; 1024]).await;
          let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await;
        });
      }
    });
    (port, visits)
  }

  /// The first bytes a worker with a proxy behind it answers `request` with.
  async fn ask_worker(
    socks_front: bool,
    upstream: u16,
    rules: &[String],
    request: &[u8],
  ) -> Vec<u8> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let upstream = Some(format!("http://127.0.0.1:{upstream}"));
    let rules = BypassMatcher::new(rules);
    let worker = tokio::spawn(async move {
      let (stream, _) = listener.accept().await.unwrap();
      let blocklist = crate::proxy_server::BlocklistMatcher::new();
      if socks_front {
        crate::socks5_local::handle_socks5_connection(stream, upstream, rules, blocklist, None)
          .await;
      } else {
        crate::proxy_server::handle_proxy_connection(stream, upstream, rules, blocklist, None)
          .await;
      }
    });
    let mut browser = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    if socks_front {
      browser.write_all(&[5, 1, 0]).await.unwrap();
      browser.read_exact(&mut [0u8; 2]).await.unwrap();
    }
    browser.write_all(request).await.unwrap();
    let mut answer = vec![0u8; 256];
    let read = tokio::time::timeout(Duration::from_secs(10), browser.read(&mut answer))
      .await
      .expect("the worker must answer")
      .unwrap();
    worker.abort();
    answer.truncate(read);
    answer
  }

  #[tokio::test]
  #[serial_test::serial] // the worker counts every request in one global tracker
  async fn a_page_reaches_this_computer_only_through_a_bypass_rule() {
    let (site, visits) = local_site().await;
    let (upstream, upstream_visits) = local_site().await;
    let [high, low] = site.to_be_bytes();
    // The protocol (SOCKS or HTTP), the request, the refusal and the way through.
    type Request = (bool, Vec<u8>, &'static [u8], &'static [u8]);
    let requests: [Request; 3] = [
      (
        false,
        format!("GET http://127.0.0.1:{site}/ HTTP/1.1\r\nHost: 127.0.0.1:{site}\r\n\r\n")
          .into_bytes(),
        b"HTTP/1.1 403",
        b"HTTP/1.1 200",
      ),
      (
        false,
        format!("CONNECT 127.0.0.1:{site} HTTP/1.1\r\n\r\n").into_bytes(),
        b"HTTP/1.1 403",
        b"HTTP/1.1 200",
      ),
      (
        true,
        vec![5, 1, 0, 1, 127, 0, 0, 1, high, low],
        &[5, 2],
        &[5, 0],
      ),
    ];
    for (n, (socks_front, request, refused, reached)) in requests.iter().enumerate() {
      let answer = ask_worker(*socks_front, upstream, &[], request).await;
      assert!(answer.starts_with(refused), "request {n}: {answer:?}");
      assert_eq!(visits.load(Ordering::SeqCst), n, "request {n}");

      let rules = ["127.0.0.1".to_string()];
      let answer = ask_worker(*socks_front, upstream, &rules, request).await;
      assert!(answer.starts_with(reached), "request {n}: {answer:?}");
      // A tunnel answers once it is open, before the site has seen its visitor.
      let _ = tokio::time::timeout(Duration::from_secs(10), async {
        while visits.load(Ordering::SeqCst) <= n {
          tokio::time::sleep(Duration::from_millis(5)).await;
        }
      })
      .await;
      assert_eq!(visits.load(Ordering::SeqCst), n + 1, "request {n}");
    }
    assert_eq!(upstream_visits.load(Ordering::SeqCst), 0);
  }
}
