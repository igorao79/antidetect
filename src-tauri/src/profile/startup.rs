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

/// What a launch opens. A link or an automation call says which page, never
/// what becomes of the session: that is the profile's own choice, so a link
/// joins the tabs the person left.
pub fn resolve(
  profile: &BrowserProfile,
  url: Option<String>,
  kind: LaunchKind,
) -> Result<Startup, String> {
  let automation = kind == LaunchKind::Automation;
  let mode = mode_of(profile);
  let urls = match (url, mode) {
    (Some(url), _) => vec![url],
    (None, _) if automation => Vec::new(),
    (None, Mode::Blank) => vec!["about:blank".to_owned()],
    (None, Mode::Pages) => checked_start_urls(profile.start_urls.clone())?,
    (None, Mode::Session) => Vec::new(),
  };
  // An automation run is no choice about the tabs: they are the person's.
  let resumes = automation || mode == Mode::Session;
  Ok(Startup {
    urls,
    restore: resumes && !profile.ephemeral,
  })
}

/// The stored choice. A profile without one may still carry start pages from
/// before the choice existed, when these engines ignored them and reopened the
/// session: it keeps doing that, or its tabs would be gone after an update. An
/// ephemeral profile has no session to lose.
fn mode_of(profile: &BrowserProfile) -> Mode {
  let pages_only = profile.ephemeral && !profile.start_urls.is_empty();
  profile.startup_mode.unwrap_or(if pages_only {
    Mode::Pages
  } else {
    Mode::Session
  })
}

/// The mode to store when someone sets start pages without naming one (a bulk
/// edit, the local API): setting pages is choosing them, removing them is not.
pub fn mode_for_pages(start_urls: &[String]) -> Option<Mode> {
  (!start_urls.is_empty()).then_some(Mode::Pages)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn profile(mode: Option<Mode>) -> BrowserProfile {
    BrowserProfile {
      browser: "camoufox".into(),
      start_urls: vec!["one.example".into(), "two.example".into()],
      startup_mode: mode,
      ..Default::default()
    }
  }

  fn launch(profile: &BrowserProfile, url: Option<&str>) -> Startup {
    resolve(profile, url.map(str::to_owned), LaunchKind::Interactive).unwrap()
  }

  #[test]
  fn each_mode_opens_what_it_names() {
    let pages = launch(&profile(Some(Mode::Pages)), None);
    assert_eq!(pages.urls, ["https://one.example/", "https://two.example/"]);
    assert!(!pages.restore);

    let blank = launch(&profile(Some(Mode::Blank)), None);
    assert_eq!(blank.urls, ["about:blank"]);
    assert!(!blank.restore);

    let session = launch(&profile(Some(Mode::Session)), None);
    assert!(session.urls.is_empty());
    assert!(session.restore);
  }

  #[test]
  fn a_link_joins_the_session_instead_of_replacing_it() {
    for mode in [None, Some(Mode::Session)] {
      let opened = launch(&profile(mode), Some("https://explicit.example"));
      assert_eq!(opened.urls, ["https://explicit.example"]);
      assert!(opened.restore, "{mode:?}");
    }
    let opened = launch(
      &profile(Some(Mode::Pages)),
      Some("https://explicit.example"),
    );
    assert_eq!(opened.urls, ["https://explicit.example"]);
    assert!(!opened.restore);
  }

  /// Until the mode existed the start pages of these engines did nothing.
  #[test]
  fn start_pages_stored_before_the_choice_existed_do_not_cost_the_session() {
    let old = launch(&profile(None), None);
    assert!(old.restore);
    assert!(old.urls.is_empty());

    let ephemeral = launch(
      &BrowserProfile {
        ephemeral: true,
        ..profile(None)
      },
      None,
    );
    assert_eq!(ephemeral.urls.len(), 2);
    assert!(!ephemeral.restore);
  }

  #[test]
  fn automation_opens_no_page_of_its_own_and_leaves_the_tabs() {
    for browser in ["camoufox", "fury"] {
      for mode in [Mode::Pages, Mode::Blank, Mode::Session] {
        let profile = BrowserProfile {
          browser: browser.into(),
          ..profile(Some(mode))
        };
        let started = resolve(&profile, None, LaunchKind::Automation).unwrap();
        assert!(started.urls.is_empty());
        assert!(started.restore, "{browser} {mode:?}");
      }
    }
  }

  #[test]
  fn setting_start_pages_chooses_them() {
    assert_eq!(
      mode_for_pages(&["https://one.example/".to_owned()]),
      Some(Mode::Pages)
    );
    assert_eq!(mode_for_pages(&[]), None);
  }
}
