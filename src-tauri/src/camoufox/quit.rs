//! Stopping a Camoufox the way a person quitting it would (fork).
//!
//! `quit.js` runs in the browser's parent process from the build's
//! camoufox.cfg and answers one request on the port the browser listens on for
//! automation: quit. The browser then writes its session, cookies and storage
//! and exits, which a SIGTERM leaves it no time for. It works while an
//! automation client holds the one WebDriver BiDi session Firefox allows, and
//! needs no system access for the port (`--remote-allow-system-access`), so an
//! automation client is never given the browser's own rights.
//!
//! BiDi's `browser.close` is not a quit: it closes the tabs one by one, which
//! the session then records, and on macOS the browser stays running.

use std::path::Path;
use std::time::Duration;

const HOOK: &str = include_str!("quit.js");
const BEGIN: &str = "// Owl: quits when Owl asks (begin)";
const END: &str = "// Owl: quits when Owl asks (end)";

/// How long the browser gets to answer that it will quit.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

/// camoufox.cfg with the hook in place of any earlier copy of it.
fn with_hook(cfg: &str) -> String {
  super::hook::upsert_block(cfg, BEGIN, END, HOOK)
}

/// Make the build at `executable` quit when Owl asks.
pub fn ensure_quit_on_request(executable: &Path) {
  let installed = super::hook::install(executable, with_hook);
  match installed {
    Ok(true) => log::info!("Camoufox now quits when Owl asks"),
    Ok(false) => {}
    // Every stop of this build falls back to ending the process.
    Err(e) => log::warn!("Camoufox quit hook not installed err=\"{e}\""),
  }
}

/// Ask the Camoufox listening on `port` to quit. False when it did not take
/// the request, so the caller has to end the process.
pub async fn request_quit(port: u16) -> bool {
  let client = match reqwest::Client::builder()
    .no_proxy()
    .timeout(ANSWER_TIMEOUT)
    .build()
  {
    Ok(client) => client,
    Err(e) => {
      log::warn!("Camoufox not asked to quit port={port} err=\"{e}\"");
      return false;
    }
  };
  match client
    .post(format!("http://127.0.0.1:{port}/owl/quit"))
    .header("X-Owl-Quit", "1")
    .send()
    .await
  {
    Ok(answer) if answer.status().is_success() => true,
    Ok(answer) => {
      log::warn!(
        "Camoufox did not take the quit port={port} status={}",
        answer.status().as_u16()
      );
      false
    }
    Err(e) => {
      log::warn!("Camoufox did not answer the quit port={port} err=\"{e}\"");
      false
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use tokio::io::{AsyncReadExt, AsyncWriteExt};

  #[test]
  fn adds_the_hook_once_and_replaces_an_older_one() {
    let once = with_hook("// camoufox\ndefaultPref(\"a\", 1);\n");
    assert_eq!(once.matches(BEGIN).count(), 1);
    assert_eq!(with_hook(&once), once);
    let older = once.replace("eForceQuit", "eAttemptQuit");
    assert_eq!(with_hook(&older), once);
  }

  #[test]
  fn writes_the_hook_and_the_autoconfig_pref_into_the_build() {
    let root = tempfile::tempdir().unwrap();
    let (executable, resources) = super::super::test_build(root.path());
    std::fs::write(resources.join("camoufox.cfg"), "// camoufox\n").unwrap();

    ensure_quit_on_request(&executable);
    ensure_quit_on_request(&executable);

    let cfg = std::fs::read_to_string(resources.join("camoufox.cfg")).unwrap();
    assert_eq!(cfg.matches(BEGIN).count(), 1);
    let prefs = std::fs::read_to_string(resources.join("defaults/pref/owl.js")).unwrap();
    assert!(prefs.contains("general.config.sandbox_enabled\", false"));
  }

  /// A listener that answers one request with `status` and hands it back.
  async fn answering(status: &'static str) -> (u16, tokio::task::JoinHandle<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = tokio::spawn(async move {
      let (mut socket, _) = listener.accept().await.unwrap();
      let mut request = vec![0; 2048];
      let n = socket.read(&mut request).await.unwrap();
      let answer = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
      socket.write_all(answer.as_bytes()).await.unwrap();
      String::from_utf8_lossy(&request[..n]).into_owned()
    });
    (port, served)
  }

  #[tokio::test]
  async fn asks_with_the_header_the_browser_requires() {
    let (port, served) = answering("202 Accepted").await;
    assert!(request_quit(port).await);
    let request = served.await.unwrap().to_ascii_lowercase();
    assert!(request.starts_with("post /owl/quit http/1.1"), "{request}");
    assert!(request.contains("x-owl-quit: 1"), "{request}");
  }

  #[tokio::test]
  async fn a_browser_that_refuses_or_is_gone_was_not_asked() {
    let (port, served) = answering("404 Not Found").await;
    assert!(!request_quit(port).await);
    served.await.unwrap();
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    assert!(!request_quit(port).await);
  }
}
