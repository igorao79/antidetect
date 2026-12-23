//! A Fury profile's stored choices and the config its core is launched with.
//!
//! Fury poses as a real machine from its catalogue (a "persona": OS, GPU,
//! screen, fonts, voices) and takes a 64-bit seed for the noise it adds to
//! canvas, audio and geometry. Both are drawn once, when the profile is made,
//! and kept, so a profile is the same device at every launch. Where it is
//! (timezone, languages, coordinates) follows the exit of each launch.

use fury_shared::persona::{seed, Persona, ProfileContext};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, ToSchema)]
pub struct FuryConfig {
  /// The noise seed, sixteen lowercase hex characters.
  #[serde(default)]
  pub seed: Option<String>,
  /// The catalogue id of the machine the profile poses as.
  #[serde(default)]
  pub persona: Option<String>,
  /// The language sites see: unset or `system` is this computer's, `proxy`
  /// the exit country's, a tag such as `ru-RU` stays whatever the exit.
  #[serde(default)]
  pub language: Option<String>,
  /// The browser downloads less for itself (`fury::traffic`).
  #[serde(default)]
  pub save_traffic: Option<bool>,
  /// Load no pictures.
  #[serde(default)]
  pub block_images: Option<bool>,
}

impl FuryConfig {
  /// A new profile's config: its own seed and a machine of this computer's
  /// OS, drawn the way Fury draws them. A machine of another OS is one Fury's
  /// patches do not hide, so none is offered.
  pub fn new_profile() -> Self {
    let seed = rand::random::<u64>();
    let persona = fury_shared::catalogue::pick_weighted_on(seed, fury_shared::catalogue::host_os());
    Self {
      seed: Some(seed::to_hex(seed)),
      persona: Some(persona.id),
      ..Default::default()
    }
  }

  /// Another machine for the same person: what they chose stays.
  pub fn on_a_new_device(&self) -> Self {
    let fresh = Self::new_profile();
    Self {
      seed: fresh.seed,
      persona: fresh.persona,
      ..self.clone()
    }
  }

  /// This device with the language and the switches of `choices`.
  pub fn with_choices_of(&self, choices: &Self) -> Self {
    Self {
      seed: self.seed.clone(),
      persona: self.persona.clone(),
      language: choices
        .language
        .as_deref()
        .map(str::trim)
        .filter(|language| !language.is_empty())
        .map(str::to_string),
      ..choices.clone()
    }
  }

  /// The config with a seed and a machine filled in where it has none.
  pub fn completed(&self) -> Self {
    if self.seed.as_deref().and_then(seed::from_hex).is_some() && self.persona.is_some() {
      return self.clone();
    }
    let fresh = Self::new_profile();
    Self {
      seed: self
        .seed
        .clone()
        .filter(|s| seed::from_hex(s).is_some())
        .or(fresh.seed),
      persona: self.persona.clone().or(fresh.persona),
      ..self.clone()
    }
  }

  fn seed_value(&self) -> Option<u64> {
    self.seed.as_deref().and_then(seed::from_hex)
  }

  /// The machine this profile poses as. A machine no longer in the catalogue
  /// is drawn again from the seed, so the profile still starts.
  fn persona_value(&self, seed: u64) -> Persona {
    let catalogue = fury_shared::catalogue::all();
    let persona = self
      .persona
      .as_deref()
      .and_then(|id| catalogue.iter().find(|p| p.id == id).cloned())
      .unwrap_or_else(|| {
        fury_shared::catalogue::pick_weighted_on(seed, fury_shared::catalogue::host_os())
      });
    name_this_chip(persona)
  }
}

/// A Mac persona whose chip is not this Mac's is flagged (Fury's issue 56), so
/// its renderer string takes this Mac's chip name.
fn name_this_chip(mut persona: Persona) -> Persona {
  #[cfg(target_os = "macos")]
  if let Some(chip) = host_chip() {
    persona.name_the_host_chip(chip);
  }
  persona
}

#[cfg(target_os = "macos")]
fn host_chip() -> Option<&'static str> {
  static CHIP: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
  CHIP
    .get_or_init(|| {
      let output = std::process::Command::new("sysctl")
        .args(["-n", "machdep.cpu.brand_string"])
        .output()
        .ok()?;
      let chip = String::from_utf8(output.stdout).ok()?.trim().to_string();
      (!chip.is_empty()).then_some(chip)
    })
    .as_deref()
}

/// Where a launch comes out. Empty for a direct connection that could not be
/// located: this computer is then where it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExitPlace {
  pub timezone: Option<String>,
  /// The main language of the exit country, e.g. `de-DE`.
  pub locale: Option<String>,
  pub coordinates: Option<(f64, f64)>,
  /// The address sites see.
  pub ip: Option<String>,
}

/// `navigator.languages` for a profile speaking `tag`, most preferred first,
/// as a browser installed in that language lists them.
pub fn languages_for(tag: &str) -> Vec<String> {
  let tag = tag.trim().replace('_', "-");
  let primary = tag.split('-').next().unwrap_or(&tag).to_ascii_lowercase();
  if let Some(country) = tag.split('-').nth(1).filter(|r| r.len() == 2) {
    if let Some(row) = fury_shared::locale::for_country(country) {
      if row.languages.first() == Some(&tag.as_str()) {
        return row.languages.iter().map(|l| l.to_string()).collect();
      }
    }
  }
  let mut out: Vec<String> = Vec::new();
  for language in [tag.as_str(), primary.as_str(), "en-US", "en"] {
    if !out.iter().any(|known| known == language) {
      out.push(language.to_string());
    }
  }
  out
}

/// The language tag this launch speaks: the profile's choice, the exit
/// country's for `proxy`, and this computer's when neither gives one.
fn launch_language(config: &FuryConfig, place: &ExitPlace) -> String {
  crate::interface_language::resolve_profile_language(config.language.as_deref())
    .or_else(|| place.locale.clone())
    .or_else(|| crate::interface_language::resolve_profile_language(None))
    .unwrap_or_else(|| "en-US".to_string())
}

fn system_timezone() -> String {
  iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_string())
}

/// What WebRTC says of this launch: the exit's address and, as Chrome names a
/// local one, a random `.local` name that is new at every launch. The core
/// announces them without opening a socket (Fury's `add_webrtc_exit`), where a
/// browser that names no address at all stands out. An exit without an IPv4
/// address keeps announcing none.
fn announce_exit(core: &mut serde_json::Value, exit_ip: Option<&str>) {
  let Some(ip) = exit_ip.filter(|ip| ip.parse::<std::net::Ipv4Addr>().is_ok()) else {
    return;
  };
  if let Some(webrtc) = core.get_mut("webrtc").and_then(|v| v.as_object_mut()) {
    let name = format!("{}.local", uuid::Uuid::new_v4());
    webrtc.insert("publicIp".to_string(), ip.into());
    webrtc.insert("hostName".to_string(), name.into());
  }
}

/// The Chromium version of the core, e.g. `158.0.8127.89`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreVersion {
  pub major: u32,
  pub full: String,
}

impl CoreVersion {
  pub fn parse(text: &str) -> Option<Self> {
    let parts: Vec<&str> = text.split('.').collect();
    if parts.len() != 4 || parts.iter().any(|p| p.parse::<u32>().is_err()) {
      return None;
    }
    Some(Self {
      major: parts[0].parse().ok()?,
      full: text.to_string(),
    })
  }
}

/// What a launch hands the core: its config and the matching `--lang`.
#[derive(Debug, Clone)]
pub struct LaunchConfig {
  pub core: serde_json::Value,
  pub ui_locale: String,
}

/// Build the core's config for one launch. Fails, rather than launching a
/// profile the core would read differently, when the config is incomplete.
pub fn launch_config(
  config: &FuryConfig,
  place: &ExitPlace,
  version: &CoreVersion,
) -> Result<LaunchConfig, String> {
  let seed = config
    .seed_value()
    .ok_or_else(|| crate::backend_error("FURY_CONFIG_INVALID"))?;
  let persona = config.persona_value(seed);
  let language = launch_language(config, place);
  let ui_locale = fury_shared::locale::ui_locale_for(Some(&language));
  let context = ProfileContext {
    timezone: place.timezone.clone().unwrap_or_else(system_timezone),
    languages: languages_for(&language),
    ui_locale: ui_locale.clone(),
    geolocation: place.coordinates,
    chrome_major: version.major,
    chrome_full_version: version.full.clone(),
  };
  let mut core = persona.derive_core_config(seed, &context);
  announce_exit(&mut core, place.ip.as_deref());
  if let Err(missing) = fury_shared::fingerprint::check_core_config(&core) {
    log::error!(
      "Fury config incomplete persona={} missing=\"{}\"",
      persona.id,
      missing.join("; ")
    );
    return Err(crate::backend_error("FURY_CONFIG_INVALID"));
  }
  Ok(LaunchConfig { core, ui_locale })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_new_profile_gets_its_own_seed_and_a_machine_of_this_os() {
    let a = FuryConfig::new_profile();
    let b = FuryConfig::new_profile();
    assert_ne!(a.seed, b.seed);
    let id = a.persona.clone().expect("a persona");
    let persona = fury_shared::catalogue::all()
      .into_iter()
      .find(|p| p.id == id)
      .expect("in the catalogue");
    if let Some(os) = fury_shared::catalogue::host_os() {
      assert_eq!(persona.os.name, os);
    }
  }

  #[test]
  fn completing_keeps_what_the_profile_has() {
    let stored = FuryConfig {
      seed: Some("00000000000004d2".into()),
      persona: None,
      language: Some("ru-RU".into()),
      save_traffic: Some(true),
      block_images: Some(false),
    };
    let done = stored.completed();
    assert_eq!(done.seed, stored.seed);
    assert!(done.persona.is_some());
    assert_eq!(done.language, stored.language);
    assert_eq!(done.save_traffic, stored.save_traffic);
    assert_eq!(done.block_images, stored.block_images);
    assert_eq!(done.completed(), done);
  }

  #[test]
  fn a_person_changes_their_choices_and_never_the_device() {
    let device = FuryConfig {
      language: Some("de-DE".into()),
      ..FuryConfig::new_profile()
    };
    let asked = FuryConfig {
      seed: Some("ffffffffffffffff".into()),
      persona: Some("someone-elses".into()),
      language: Some("  ".into()),
      save_traffic: Some(true),
      block_images: None,
    };
    let saved = device.with_choices_of(&asked);
    assert_eq!(saved.seed, device.seed);
    assert_eq!(saved.persona, device.persona);
    assert_eq!(saved.language, None, "blank is this computer's language");
    assert_eq!(saved.save_traffic, Some(true));

    let other = saved.on_a_new_device();
    assert_ne!(other.seed, saved.seed);
    assert_eq!(other.save_traffic, Some(true));
  }

  #[test]
  fn languages_read_like_a_browser_installed_in_that_language() {
    assert_eq!(languages_for("en-US"), ["en-US", "en"]);
    assert_eq!(languages_for("ru-RU")[..2], ["ru-RU", "ru"]);
    assert!(languages_for("ru-RU").contains(&"en".to_string()));
    assert_eq!(languages_for("fr")[0], "fr");
  }

  #[test]
  fn a_core_version_is_four_numbers() {
    let v = CoreVersion::parse("158.0.8127.89").expect("parses");
    assert_eq!(v.major, 158);
    assert_eq!(CoreVersion::parse("158.0.8127"), None);
    assert_eq!(CoreVersion::parse("Current"), None);
  }

  #[test]
  fn a_launch_config_carries_the_exit_and_passes_the_core_check() {
    let config = FuryConfig {
      language: Some("proxy".into()),
      ..FuryConfig::new_profile()
    };
    let place = ExitPlace {
      timezone: Some("Europe/Berlin".into()),
      locale: Some("de-DE".into()),
      coordinates: Some((52.52, 13.405)),
      ip: Some("203.0.113.7".into()),
    };
    let version = CoreVersion::parse("158.0.8127.89").unwrap();
    let launch = launch_config(&config, &place, &version).expect("a config");
    assert_eq!(launch.ui_locale, "de");
    assert_eq!(launch.core["schema_version"], 1);
    let text = launch.core.to_string();
    assert!(text.contains("Europe/Berlin"), "{text}");
    assert!(text.contains("de-DE"), "{text}");
    assert!(text.contains("158.0.8127.89"), "{text}");
  }

  #[test]
  fn webrtc_names_the_exit_and_still_opens_no_way_past_the_proxy() {
    let config = FuryConfig::new_profile();
    let version = CoreVersion::parse("158.0.8127.89").unwrap();
    let webrtc = |ip: Option<&str>| {
      let place = ExitPlace {
        timezone: Some("Europe/Berlin".into()),
        ip: ip.map(str::to_string),
        ..Default::default()
      };
      launch_config(&config, &place, &version).unwrap().core["webrtc"].clone()
    };

    let first = webrtc(Some("203.0.113.7"));
    assert_eq!(first["publicIp"], "203.0.113.7");
    assert_eq!(first["ipHandlingPolicy"], "disable_non_proxied_udp");
    let name = first["hostName"].as_str().unwrap();
    assert!(uuid::Uuid::parse_str(name.strip_suffix(".local").unwrap()).is_ok());
    assert_ne!(
      webrtc(Some("203.0.113.7"))["hostName"],
      first["hostName"],
      "a new name at every launch"
    );

    for unannounced in [None, Some("2001:db8::7")] {
      let webrtc = webrtc(unannounced);
      assert_eq!(webrtc.get("publicIp"), None);
      assert_eq!(webrtc.get("hostName"), None);
      assert_eq!(webrtc["ipHandlingPolicy"], "disable_non_proxied_udp");
    }
  }

  #[test]
  fn a_config_without_a_seed_is_refused() {
    let version = CoreVersion::parse("158.0.8127.89").unwrap();
    let err =
      launch_config(&FuryConfig::default(), &ExitPlace::default(), &version).expect_err("no seed");
    assert!(err.contains("FURY_CONFIG_INVALID"));
  }
}
