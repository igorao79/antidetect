//! The UDP relay loops end to end, over sockets on this computer.

use super::*;
use tokio::net::TcpListener;

const PATIENCE: Duration = Duration::from_secs(5);
/// Long enough for a datagram that is wrongly let through to arrive.
const NOTHING_CAME: Duration = Duration::from_millis(300);

async fn udp_socket() -> UdpSocket {
  UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap()
}

/// The browser's control connection and the worker's end of it.
async fn control_connection() -> (TcpStream, TcpStream) {
  let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
  let address = listener.local_addr().unwrap();
  let (browser, accepted) = tokio::join!(TcpStream::connect(address), listener.accept());
  (browser.unwrap(), accepted.unwrap().0)
}

fn datagram_to(destination: SocketAddr, payload: &[u8]) -> Vec<u8> {
  build_udp_response(destination, payload)
}

fn datagram_to_name(name: &str, port: u16, payload: &[u8]) -> Vec<u8> {
  let mut datagram = vec![0, 0, 0, 0x03, name.len() as u8];
  datagram.extend_from_slice(name.as_bytes());
  datagram.extend_from_slice(&port.to_be_bytes());
  datagram.extend_from_slice(payload);
  datagram
}

async fn receive(socket: &UdpSocket, patience: Duration) -> Option<(Vec<u8>, SocketAddr)> {
  let mut buffer = [0u8; 2048];
  let (length, from) = tokio::time::timeout(patience, socket.recv_from(&mut buffer))
    .await
    .ok()?
    .unwrap();
  Some((buffer[..length].to_vec(), from))
}

#[tokio::test]
async fn an_association_belongs_to_the_first_address_that_sends() {
  let (_browser_control, control) = control_connection().await;
  let relay = udp_socket().await;
  let relay_address = relay.local_addr().unwrap();
  let egress = udp_socket().await;
  let relaying = tokio::spawn(run_udp_relay_direct(
    control,
    relay,
    egress,
    UdpRelayContext::new(BlocklistMatcher::new()),
    None,
  ));
  let (browser, stranger, site) = (udp_socket().await, udp_socket().await, udp_socket().await);
  let site_address = site.local_addr().unwrap();

  browser
    .send_to(&datagram_to(site_address, b"browser"), relay_address)
    .await
    .unwrap();
  let (first, egress_address) = receive(&site, PATIENCE)
    .await
    .expect("the browser's datagram");
  assert_eq!(first, b"browser");

  stranger
    .send_to(&datagram_to(site_address, b"stranger"), relay_address)
    .await
    .unwrap();
  assert!(receive(&site, NOTHING_CAME).await.is_none());

  site.send_to(b"reply", egress_address).await.unwrap();
  let (reply, _) = receive(&browser, PATIENCE).await.expect("the site's reply");
  assert!(reply.ends_with(b"reply"));
  assert!(receive(&stranger, NOTHING_CAME).await.is_none());
  relaying.abort();
}

/// One field of a login: its length, then its text.
async fn read_field(stream: &mut TcpStream) -> String {
  let length = stream.read_u8().await.unwrap() as usize;
  let mut value = vec![0u8; length];
  stream.read_exact(&mut value).await.unwrap();
  String::from_utf8(value).unwrap()
}

/// An upstream SOCKS5 proxy that grants UDP. Returns its URL, the socket its
/// datagrams arrive at and the login it was given.
async fn start_udp_upstream(
  credentials: &str,
) -> (String, UdpSocket, tokio::task::JoinHandle<(String, String)>) {
  let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
  let port = listener.local_addr().unwrap().port();
  let datagrams = udp_socket().await;
  let datagram_address = datagrams.local_addr().unwrap();
  let serving = tokio::spawn(async move {
    let (mut stream, _) = listener.accept().await.unwrap();
    let mut greeting = [0u8; 2];
    stream.read_exact(&mut greeting).await.unwrap();
    let mut methods = vec![0u8; greeting[1] as usize];
    stream.read_exact(&mut methods).await.unwrap();
    stream.write_all(&[5, 2]).await.unwrap();
    assert_eq!(stream.read_u8().await.unwrap(), 1);
    let login = read_field(&mut stream).await;
    let password = read_field(&mut stream).await;
    stream.write_all(&[1, 0]).await.unwrap();
    let mut request = [0u8; 10];
    stream.read_exact(&mut request).await.unwrap();
    assert_eq!(request[1], CMD_UDP_ASSOCIATE);
    send_reply(&mut stream, REP_SUCCEEDED, datagram_address)
      .await
      .unwrap();
    // The association lives as long as this connection.
    tokio::spawn(async move {
      let _ = stream.read_u8().await;
    });
    (login, password)
  });
  let url = format!("socks5://{credentials}@127.0.0.1:{port}");
  (url, datagrams, serving)
}

#[tokio::test]
async fn datagrams_to_the_computer_itself_never_reach_the_upstream() {
  let (url, upstream, serving) = start_udp_upstream("u%40name:p%3Ass").await;
  let datagram = associate_upstream(&url).await.unwrap();
  assert_eq!(
    serving.await.unwrap(),
    ("u@name".to_string(), "p:ss".to_string()),
    "the login is sent as the person wrote it"
  );
  let (_browser_control, control) = control_connection().await;
  let relay = udp_socket().await;
  let relay_address = relay.local_addr().unwrap();
  let relaying = tokio::spawn(run_udp_relay_socks5(
    control,
    relay,
    datagram,
    UdpRelayContext::new(BlocklistMatcher::new()),
    None,
  ));
  let browser = udp_socket().await;

  for refused in [
    datagram_to("127.0.0.1:3478".parse().unwrap(), b"loopback"),
    datagram_to("169.254.1.1:3478".parse().unwrap(), b"link-local"),
    datagram_to("[::1]:3478".parse().unwrap(), b"loopback v6"),
    datagram_to_name("localhost", 3478, b"by name"),
  ] {
    browser.send_to(&refused, relay_address).await.unwrap();
  }
  let allowed = datagram_to("203.0.113.4:3478".parse().unwrap(), b"site");
  browser.send_to(&allowed, relay_address).await.unwrap();

  let (first, _) = receive(&upstream, PATIENCE)
    .await
    .expect("the site's datagram");
  assert_eq!(first, allowed);
  relaying.abort();
}

#[tokio::test]
async fn a_relay_socket_that_keeps_failing_is_read_at_a_slow_pace() {
  let mut failures = RecvFailures::default();
  let started = Instant::now();
  for _ in 0..RecvFailures::BEFORE_PAUSE {
    failures.failed().await;
  }
  assert!(
    started.elapsed() < RecvFailures::PAUSE,
    "a few failures cost nothing"
  );
  let paused = Instant::now();
  for _ in 0..3 {
    failures.failed().await;
  }
  assert!(paused.elapsed() >= RecvFailures::PAUSE * 3);
  failures.succeeded();
  let resumed = Instant::now();
  failures.failed().await;
  assert!(
    resumed.elapsed() < RecvFailures::PAUSE,
    "a read that works resets the count"
  );
}
