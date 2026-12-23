//! Proxies in pasted or imported text, one a line, in the formats providers
//! hand out (fork). A line that reads in two ways, or whose login could only
//! be kept by changing it, is reported and never guessed.

use crate::proxy_manager::{
  normalize_proxy_host, split_proxy_fields, ParsedProxyLine, ProxyParseResult,
};
use base64::{
  engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD},
  Engine as _,
};

const HOST_FIRST: &str = "host:port:username:password";
const LOGIN_FIRST: &str = "username:password:host:port";
const HOST_BEFORE_AT: &str = "host:port@username:password";
const LOGIN_BEFORE_AT: &str = "username:password@host:port";

const NO_FORMAT: &str = "Not a known proxy format";
const BAD_PORT: &str = "Invalid port number";
const BAD_HOST: &str = "Invalid host";
const BAD_ENCODING: &str = "The login is not valid percent-encoded text";
const UNKNOWN_TYPE: &str = "Unknown proxy type";
const SPACE_INSIDE: &str = "A space inside the line: put a note after #";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Endpoint {
  host: String,
  port: u16,
  username: Option<String>,
  password: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Unread {
  /// The colon-separated line the person chooses a format for, likeliest first.
  Ambiguous {
    body: String,
    formats: [&'static str; 2],
  },
  Invalid(&'static str),
}

type Reading = Result<Endpoint, Unread>;

/// Every line that is not empty and not a comment, with its number in the text.
pub fn parse_numbered(content: &str) -> Vec<(usize, ProxyParseResult)> {
  content
    .trim_start_matches('\u{feff}')
    .lines()
    .enumerate()
    .map(|(index, line)| (index + 1, line.trim()))
    .filter(|(_, line)| !line.is_empty() && !line.starts_with('#'))
    .map(|(number, line)| (number, parse_line(line)))
    .collect()
}

/// The proxies an import can store, and one sentence for every other line. The
/// line is named by its number, since it may hold a password.
pub fn usable(content: &str) -> (Vec<ParsedProxyLine>, Vec<String>) {
  let mut proxies = Vec::new();
  let mut problems = Vec::new();
  for (number, result) in parse_numbered(content) {
    match result {
      ProxyParseResult::Parsed(proxy) => proxies.push(proxy),
      ProxyParseResult::Ambiguous {
        possible_formats, ..
      } => problems.push(format!(
        "Line {number}: could be {}",
        possible_formats.join(" or ")
      )),
      ProxyParseResult::Invalid { reason, .. } => {
        problems.push(format!("Line {number}: {reason}"));
      }
    }
  }
  (proxies, problems)
}

fn parse_line(line: &str) -> ProxyParseResult {
  if crate::xray::XrayProtocol::from_share_link(line).is_some() {
    return parse_share_link(line);
  }
  let text = without_note(line);
  let invalid = |reason: &str| ProxyParseResult::Invalid {
    line: line.to_string(),
    reason: reason.to_string(),
  };
  let (scheme, reading) = match split_scheme(text) {
    None => ("", read_plain(text)),
    Some((_, body)) if body.contains(char::is_whitespace) => return invalid(SPACE_INSIDE),
    Some((scheme, body)) => match proxy_type_of(scheme) {
      None => return invalid(UNKNOWN_TYPE),
      Some("ss") => (scheme, read_shadowsocks(body)),
      Some(_) => (scheme, read_url_body(body)),
    },
  };
  match reading {
    Ok(endpoint) => ProxyParseResult::Parsed(ParsedProxyLine {
      proxy_type: proxy_type_of(scheme).unwrap_or("http").to_string(),
      host: endpoint.host,
      port: endpoint.port,
      username: endpoint.username,
      password: endpoint.password,
      vless_uri: None,
      original_line: line.to_string(),
    }),
    Err(Unread::Ambiguous { body, formats }) => ProxyParseResult::Ambiguous {
      line: if scheme.is_empty() {
        body
      } else {
        format!("{scheme}://{body}")
      },
      possible_formats: formats.map(str::to_string).to_vec(),
    },
    Err(Unread::Invalid(reason)) => invalid(reason),
  }
}

fn parse_share_link(line: &str) -> ProxyParseResult {
  match crate::xray::parse_share_link(line) {
    Ok(parsed) => ProxyParseResult::Parsed(ParsedProxyLine {
      proxy_type: parsed.config.protocol().proxy_type().to_string(),
      host: parsed.config.address,
      port: parsed.config.port,
      username: None,
      password: None,
      vless_uri: Some(line.to_string()),
      original_line: line.to_string(),
    }),
    Err(error) => ProxyParseResult::Invalid {
      line: line.to_string(),
      reason: error.to_string(),
    },
  }
}

/// The line without the note after it: `1.2.3.4:80 # Berlin`.
fn without_note(line: &str) -> &str {
  let note = line
    .char_indices()
    .zip(line.chars().skip(1))
    .find(|((_, c), next)| c.is_whitespace() && *next == '#');
  note.map_or(line, |((at, _), _)| line[..at].trim_end())
}

/// `scheme://body`. A `://` further into the line belongs to a password.
fn split_scheme(text: &str) -> Option<(&str, &str)> {
  let (scheme, body) = text.split_once("://")?;
  let is_scheme = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
    && scheme
      .chars()
      .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
  is_scheme.then_some((scheme, body))
}

/// The stored type a scheme stands for. `https` stays the plain CONNECT type:
/// provider lists write it for endpoints that do no TLS at all, and the type
/// with TLS to the proxy is written `httpstls`.
pub(crate) fn proxy_type_of(scheme: &str) -> Option<&'static str> {
  Some(match scheme.to_ascii_lowercase().as_str() {
    "http" => "http",
    "https" => "https",
    "httpstls" => "httpstls",
    // The workers let the proxy resolve names on both, with or without the
    // letter that asks for it.
    "socks4" | "socks4a" => "socks4",
    "socks" | "socks5" | "socks5h" => "socks5",
    "ss" | "shadowsocks" => "ss",
    "ssh" => crate::ssh_upstream::SCHEME,
    _ => return None,
  })
}

fn port_of(text: &str) -> Option<u16> {
  let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
  digits
    .then(|| text.parse().ok())
    .flatten()
    .filter(|&port| port != 0)
}

fn endpoint(host: &str, port: &str, login: Option<(&str, &str)>) -> Reading {
  let port = port_of(port).ok_or(Unread::Invalid(BAD_PORT))?;
  if normalize_proxy_host(host).is_none() {
    return Err(Unread::Invalid(BAD_HOST));
  }
  Ok(Endpoint {
    host: host.to_string(),
    port,
    username: login.map(|(username, _)| username.to_string()),
    password: login.map(|(_, password)| password.to_string()),
  })
}

fn host_and_port(text: &str, login: Option<(&str, &str)>) -> Reading {
  let (host, port) = text.rsplit_once(':').ok_or(Unread::Invalid(NO_FORMAT))?;
  endpoint(host, port, login)
}

/// Four fields, whose order the port tells unless both places could hold one.
fn read_quad(fields: &[&str]) -> Reading {
  let &[a, b, c, d] = fields else {
    return Err(Unread::Invalid(NO_FORMAT));
  };
  match (endpoint(a, b, Some((c, d))), endpoint(c, d, Some((a, b)))) {
    (Ok(_), Ok(_)) if fields.iter().any(|field| field.contains(':')) => {
      Err(Unread::Invalid("The order of the fields is unclear"))
    }
    (Ok(_), Ok(_)) => Err(Unread::Ambiguous {
      body: fields.join(":"),
      formats: [HOST_FIRST, LOGIN_FIRST],
    }),
    (Ok(read), Err(_)) | (Err(_), Ok(read)) => Ok(read),
    (Err(reason), Err(_)) => Err(reason),
  }
}

pub(crate) fn is_ip(host: &str) -> bool {
  let bare = host.trim_start_matches('[').trim_end_matches(']');
  bare.parse::<std::net::IpAddr>().is_ok()
}

/// Whether a host looks like an address and not like a user name.
pub(crate) fn is_plain_address(host: &str) -> bool {
  is_ip(host) || host.contains('.')
}

/// `host:port@username:password`, which some providers print.
fn read_host_before_at(text: &str) -> Reading {
  let (address, login) = text.split_once('@').ok_or(Unread::Invalid(NO_FORMAT))?;
  let login = login.split_once(':').ok_or(Unread::Invalid(NO_FORMAT))?;
  host_and_port(address, Some(login))
}

/// The same, when the host is an IP address and none follows the `@`. No user is
/// called by an IP address, so nobody has to be asked which side is the login.
fn read_ip_before_at(text: &str) -> Option<Endpoint> {
  let read = read_host_before_at(text).ok()?;
  let (_, address) = text.rsplit_once('@')?;
  let is_ip_after =
    host_and_port(authority_end(address), None).is_ok_and(|after| is_ip(&after.host));
  (is_ip(&read.host) && !is_ip_after).then_some(read)
}

/// A line without a scheme.
fn read_plain(text: &str) -> Reading {
  if text.contains(char::is_whitespace) {
    return read_separated(text).unwrap_or(Err(Unread::Invalid(SPACE_INSIDE)));
  }
  if let Some(read) = read_ip_before_at(text) {
    return Ok(read);
  }
  // A word in the place of the type, as in `4G://user:pass@host:80`, is no login.
  if text
    .split_once(':')
    .is_some_and(|(_, rest)| rest.starts_with("//"))
  {
    return read_separated(text).unwrap_or(Err(Unread::Invalid(UNKNOWN_TYPE)));
  }
  let fields = split_proxy_fields(text);
  let first = match fields.len() {
    2 => host_and_port(text, None),
    4 => read_quad(&fields),
    _ => Err(Unread::Invalid(NO_FORMAT)),
  };
  let Err(Unread::Invalid(reason)) = first else {
    return first;
  };
  let login_first = text
    .rsplit_once('@')
    .and_then(|(login, address)| host_and_port(address, Some(login.split_once(':')?)).ok());
  match (login_first, read_host_before_at(text).ok()) {
    (Some(read), Some(other)) if is_plain_address(&other.host) && !is_plain_address(&read.host) => {
      Err(Unread::Ambiguous {
        body: text.to_string(),
        formats: [HOST_BEFORE_AT, LOGIN_BEFORE_AT],
      })
    }
    (Some(read), _) | (None, Some(read)) => Ok(read),
    (None, None) => read_separated(text).unwrap_or(Err(Unread::Invalid(reason))),
  }
}

/// Fields set apart by something other than a colon, as a spreadsheet or a
/// provider's table gives them. `None` when no separator makes sense of it.
fn read_separated(text: &str) -> Option<Reading> {
  ['\t', ';', ',', '|', ' ', '/']
    .into_iter()
    .filter(|&separator| text.contains(separator))
    .find_map(|separator| {
      let fields: Vec<&str> = text
        .split(separator)
        .map(str::trim)
        .filter(|field| separator != ' ' || !field.is_empty())
        .collect();
      if fields
        .iter()
        .any(|field| field.is_empty() || field.contains(char::is_whitespace))
      {
        return None;
      }
      let reading = match fields[..] {
        [host, port] if !host.contains(':') => endpoint(host, port, None),
        [address, login] => with_address_first(address, login.split_once(':')),
        [address, username, password] => with_address_first(address, Some((username, password))),
        [_, _, _, _] => read_quad(&fields),
        _ => return None,
      };
      (!matches!(reading, Err(Unread::Invalid(_)))).then_some(reading)
    })
}

/// `host:port` and a login beside it, when the first is plainly an address.
fn with_address_first(address: &str, login: Option<(&str, &str)>) -> Reading {
  let login = login.ok_or(Unread::Invalid(NO_FORMAT))?;
  host_and_port(address, Some(login)).and_then(|read| {
    if is_plain_address(&read.host) {
      Ok(read)
    } else {
      Err(Unread::Invalid(NO_FORMAT))
    }
  })
}

/// The address of a URL, without the path, query or name that may follow it.
fn authority_end(text: &str) -> &str {
  text.find(['/', '?', '#']).map_or(text, |end| &text[..end])
}

fn percent_decoded(text: &str) -> Result<String, Unread> {
  urlencoding::decode(text)
    .map(|decoded| decoded.into_owned())
    .map_err(|_| Unread::Invalid(BAD_ENCODING))
}

/// What follows `scheme://`: a URL's login and address, or the colon-separated
/// fields some providers put behind a scheme.
fn read_url_body(body: &str) -> Reading {
  if let Some(read) = read_ip_before_at(body) {
    return Ok(read);
  }
  let Some((login, address)) = body.rsplit_once('@') else {
    let fields = split_proxy_fields(body);
    if fields.len() == 4 && fields.iter().all(|field| !field.is_empty()) {
      return read_quad(&fields);
    }
    return host_and_port(authority_end(body), None);
  };
  match host_and_port(authority_end(address), None) {
    Ok(read) => {
      let (username, password) = match login.split_once(':') {
        Some((username, password)) => (username, Some(password)),
        None => (login, None),
      };
      Ok(Endpoint {
        username: Some(percent_decoded(username)?),
        password: password.map(percent_decoded).transpose()?,
        ..read
      })
    }
    Err(reason) => read_host_before_at(body).map_err(|_| reason),
  }
}

fn base64_text(encoded: &str) -> Option<String> {
  let encoded = urlencoding::decode(encoded).ok()?;
  let bytes = [URL_SAFE_NO_PAD, URL_SAFE, STANDARD_NO_PAD, STANDARD]
    .iter()
    .find_map(|engine| engine.decode(encoded.as_bytes()).ok())?;
  String::from_utf8(bytes).ok()
}

/// Shadowsocks links: the cipher and password as text, in Base64 before the
/// address, or the whole link in Base64 as older clients write it.
fn read_shadowsocks(body: &str) -> Reading {
  const UNREADABLE: Unread = Unread::Invalid("The Shadowsocks login cannot be read");
  let Some((login, address)) = body.rsplit_once('@') else {
    let encoded = body.split(['#', '?']).next().unwrap_or_default();
    let whole = base64_text(encoded).or_else(|| base64_text(encoded.trim_end_matches('/')));
    return match whole.as_deref().and_then(|link| link.rsplit_once('@')) {
      Some((login, address)) => {
        host_and_port(address, Some(login.split_once(':').ok_or(UNREADABLE)?))
      }
      None => read_url_body(body),
    };
  };
  if address.contains("plugin=") {
    return Err(Unread::Invalid("Shadowsocks plugins are not supported"));
  }
  if login.contains(':') || is_cipher(login) {
    return read_url_body(body);
  }
  let login = base64_text(login).ok_or(UNREADABLE)?;
  let login = login.split_once(':').ok_or(UNREADABLE)?;
  host_and_port(authority_end(address), Some(login))
}

fn is_cipher(name: &str) -> bool {
  name.parse::<shadowsocks::crypto::CipherKind>().is_ok()
}

#[cfg(test)]
mod tests {
  use super::*;

  fn only(line: &str) -> ProxyParseResult {
    let mut results = parse_numbered(line);
    assert_eq!(results.len(), 1, "{line:?}");
    results.remove(0).1
  }

  /// `type host port user password` of a line that must parse.
  fn read(line: &str) -> String {
    match only(line) {
      ProxyParseResult::Parsed(p) => format!(
        "{} {} {} {} {}",
        p.proxy_type,
        p.host,
        p.port,
        p.username.as_deref().unwrap_or("-"),
        p.password.as_deref().unwrap_or("-")
      ),
      other => panic!("{line:?}: {other:?}"),
    }
  }

  fn refused(line: &str) -> String {
    match only(line) {
      ProxyParseResult::Invalid { reason, .. } => reason,
      other => panic!("{line:?}: {other:?}"),
    }
  }

  #[test]
  fn the_formats_providers_hand_out_are_read() {
    for (line, expected) in [
      ("http://u:p@h.com:8080/", "http h.com 8080 u p"),
      ("http://u:p@h.com:8080/?a=b#Berlin", "http h.com 8080 u p"),
      ("http://h.com:8080/", "http h.com 8080 - -"),
      ("HTTP://u:p@h.com:8080", "http h.com 8080 u p"),
      ("Socks5H://u:p@h.com:1080", "socks5 h.com 1080 u p"),
      ("socks4a://h.com:1080", "socks4 h.com 1080 - -"),
      ("1.2.3.4:8080@user:pa@ss", "http 1.2.3.4 8080 user pa@ss"),
      (
        "socks5://1.2.3.4:1080@user:pass",
        "socks5 1.2.3.4 1080 user pass",
      ),
      (
        "\u{feff}1.2.3.4:8080:user:pass",
        "http 1.2.3.4 8080 user pass",
      ),
      ("1.2.3.4\t8080\tuser\tpass", "http 1.2.3.4 8080 user pass"),
      ("1.2.3.4;8080;user;pa:ss", "http 1.2.3.4 8080 user pa:ss"),
      ("1.2.3.4, 8080, user, pass", "http 1.2.3.4 8080 user pass"),
      ("1.2.3.4/8080/user/pass", "http 1.2.3.4 8080 user pass"),
      ("1.2.3.4:8080;user;pass", "http 1.2.3.4 8080 user pass"),
      ("1.2.3.4:8080 user:pass", "http 1.2.3.4 8080 user pass"),
      ("1.2.3.4 8080", "http 1.2.3.4 8080 - -"),
    ] {
      assert_eq!(read(line), expected, "{line:?}");
    }
  }

  #[test]
  fn an_ip_address_before_the_at_is_the_host() {
    for (line, expected) in [
      ("203.0.113.1:8080@user:12345", "203.0.113.1 8080 user 12345"),
      (
        "203.0.113.1:8080@john.doe:12345",
        "203.0.113.1 8080 john.doe 12345",
      ),
      (
        "203.0.113.1:8080@user:pa@ss:12345",
        "203.0.113.1 8080 user pa@ss:12345",
      ),
      (
        "203.0.113.1:8080@user:pa:1234",
        "203.0.113.1 8080 user pa:1234",
      ),
      (
        "[2001:db8::1]:8080@user:12345",
        "[2001:db8::1] 8080 user 12345",
      ),
      // Two addresses: the usual order.
      (
        "203.0.113.1:8080@203.0.113.2:9090",
        "203.0.113.2 9090 203.0.113.1 8080",
      ),
    ] {
      assert_eq!(read(line), format!("http {expected}"), "{line:?}");
      let url = format!("socks5://{line}");
      assert_eq!(read(&url), format!("socks5 {expected}"), "{url:?}");
    }
  }

  #[test]
  fn behind_a_scheme_a_name_before_the_at_is_the_login() {
    for (line, expected) in [
      ("http://user:12345@proxy:8080", "http proxy 8080 user 12345"),
      (
        "http://john.doe:12345@proxy:8080",
        "http proxy 8080 john.doe 12345",
      ),
      (
        "http://john.doe:12345@localhost:8080",
        "http localhost 8080 john.doe 12345",
      ),
      (
        "http://john.doe:12345@gate.example.com:7777",
        "http gate.example.com 7777 john.doe 12345",
      ),
    ] {
      assert_eq!(read(line), expected, "{line:?}");
    }
  }

  #[test]
  fn a_word_in_the_place_of_the_type_is_not_a_login() {
    for word in [
      "мобильный",
      "4G",
      "HTTP/SOCKS5",
      "http,socks5",
      "Residential",
    ] {
      for rest in [
        "user:pass@1.2.3.4:8080",
        "1.2.3.4:8080:user:pass",
        "user:h.com:80",
        "1.2.3.4:8080",
      ] {
        let line = format!("{word}://{rest}");
        assert_eq!(refused(&line), UNKNOWN_TYPE, "{line:?}");
      }
    }
  }

  #[test]
  fn shadowsocks_links_are_read_in_each_of_their_forms() {
    let encode = |text: &str| URL_SAFE_NO_PAD.encode(text);
    let expected = "ss h.com 8388 aes-256-gcm p@ss:word";
    let login = encode("aes-256-gcm:p@ss:word");
    assert_eq!(read(&format!("ss://{login}@h.com:8388#Berlin")), expected);
    assert_eq!(read(&format!("ss://{login}@h.com:8388/")), expected);
    let whole = encode("aes-256-gcm:p@ss:word@h.com:8388");
    assert_eq!(read(&format!("ss://{whole}#Berlin")), expected);
    assert_eq!(read("ss://aes-256-gcm:p%40ss%3Aword@h.com:8388"), expected);
    assert_eq!(
      refused(&format!("ss://{login}@h.com:8388/?plugin=obfs-local")),
      "Shadowsocks plugins are not supported"
    );
    assert_eq!(
      refused("ss://not-a-login@h.com:8388"),
      "The Shadowsocks login cannot be read"
    );
  }

  #[test]
  fn a_password_is_kept_as_it_is_or_the_line_is_refused() {
    for (line, password) in [
      ("1.2.3.4:8080:user:p;a,s/s", "p;a,s/s"),
      ("1.2.3.4:8080:user:pa#ss", "pa#ss"),
      ("1.2.3.4:8080:user:p%41ss", "p%41ss"),
      ("1.2.3.4:8080:user:p@ss", "p@ss"),
      ("1.2.3.4:8080:user:pass/", "pass/"),
      ("user:p://x@1.2.3.4:8080", "p://x"),
      ("1.2.3.4;8080;user;p://x", "p://x"),
      ("user:p:ss@1.2.3.4:8080", "p:ss"),
      ("http://user:p%25ss+@1.2.3.4:8080", "p%ss+"),
      ("http://user:100%sure@1.2.3.4:8080", "100%sure"),
      ("1.2.3.4:8080:user:pass # Berlin", "pass"),
      ("http://user:pass@1.2.3.4:8080\t#Berlin", "pass"),
    ] {
      assert!(read(line).ends_with(&format!(" user {password}")), "{line}");
    }
    assert_eq!(refused("http://user:p%FFss@1.2.3.4:8080"), BAD_ENCODING);
    assert_eq!(refused("1.2.3.4:8080:user:pass Berlin"), SPACE_INSIDE);
    assert_eq!(refused("http://user:pa ss@1.2.3.4:8080"), SPACE_INSIDE);
  }

  #[test]
  fn what_is_no_proxy_is_refused() {
    assert_eq!(refused("tuic://a@h.com:1"), UNKNOWN_TYPE);
    for line in ["1.2.3.4:0", "1.2.3.4:+80", "1.2.3.4:70000", "h:x"] {
      assert_eq!(refused(line), BAD_PORT, "{line}");
    }
    assert_eq!(refused("http://user:pass@:80"), BAD_HOST);
    assert_eq!(refused("1.2.3.4;8080;user;pa;ss"), NO_FORMAT);
  }

  #[test]
  fn a_line_that_reads_in_two_ways_is_left_to_the_person() {
    let formats = |line: &str| match only(line) {
      ProxyParseResult::Ambiguous {
        line,
        possible_formats,
      } => (line, possible_formats),
      other => panic!("{line:?}: {other:?}"),
    };
    assert_eq!(
      formats("gate.example.com:1080@user:1234"),
      (
        "gate.example.com:1080@user:1234".into(),
        vec![HOST_BEFORE_AT.into(), LOGIN_BEFORE_AT.into()]
      )
    );
    // The note is gone and the separator is the one the choice is read with.
    assert_eq!(
      formats("1234;5678;9012;3456 # Berlin"),
      (
        "1234:5678:9012:3456".into(),
        vec![HOST_FIRST.into(), LOGIN_FIRST.into()]
      )
    );
    // A dotted user name before a full host name is the usual order.
    assert_eq!(
      read("john.doe:12345@gate.example.com:7777"),
      "http gate.example.com 7777 john.doe 12345"
    );
  }

  #[test]
  fn an_import_names_every_line_it_leaves_out_without_its_text() {
    let (proxies, problems) = usable("# list\n1.2.3.4:80\n\nu:secret@h.com:0\n1:2:3:4\n");
    assert_eq!(proxies.len(), 1);
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(problems[0].starts_with("Line 4: "), "{problems:?}");
    assert!(problems[1].starts_with("Line 5: could be "), "{problems:?}");
    assert!(!problems.concat().contains("secret"), "{problems:?}");
  }
}
