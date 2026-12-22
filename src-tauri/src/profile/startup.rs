use super::{manager::checked_start_urls, BrowserProfile};
use crate::wayfern_manager::LaunchKind;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
  Session,
  Blank,
  Pages,
}

pub struct Startup {
  pub urls: Vec<String>,
  pub restore: bool,
}

pub fn resolve(
  profile: &BrowserProfile,
  url: Option<String>,
  kind: LaunchKind,
) -> Result<Startup, String> {
  if url.is_some() || kind == LaunchKind::Automation {
    return Ok(Startup {
      urls: url.into_iter().collect(),
      restore: kind == LaunchKind::Automation && profile.browser == "camoufox",
    });
  }
  let mode = profile
    .startup_mode
    .unwrap_or(if profile.start_urls.is_empty() {
      Mode::Session
    } else {
      Mode::Pages
    });
  let urls = match mode {
    Mode::Blank => vec!["about:blank".to_owned()],
    Mode::Pages => checked_start_urls(profile.start_urls.clone())?,
    Mode::Session => Vec::new(),
  };
  Ok(Startup {
    urls,
    restore: mode == Mode::Session && !profile.ephemeral,
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  #[test]
  fn modes_and_explicit_override() {
    let mut p = BrowserProfile {
      start_urls: vec!["one.example".into(), "two.example".into()],
      ..Default::default()
    };
    let launch = |p: &BrowserProfile| resolve(p, None, LaunchKind::Interactive).unwrap();
    assert_eq!(
      launch(&p).urls,
      ["https://one.example/", "https://two.example/"]
    );
    p.startup_mode = Some(Mode::Blank);
    assert_eq!(launch(&p).urls, ["about:blank"]);
    p.startup_mode = Some(Mode::Session);
    assert!(launch(&p).restore);
    assert!(launch(&p).urls.is_empty());
    assert_eq!(
      resolve(
        &p,
        Some("https://explicit.example".into()),
        LaunchKind::Interactive
      )
      .unwrap()
      .urls,
      ["https://explicit.example"]
    );
    p.startup_mode = Some(Mode::Pages);
    assert!(resolve(&p, None, LaunchKind::Automation)
      .unwrap()
      .urls
      .is_empty());
  }
}
