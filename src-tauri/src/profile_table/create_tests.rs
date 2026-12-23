use super::*;
use crate::profile_table::plan::{plan, Known};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// Keeps what it is told to make in lists, and refuses what a test names.
#[derive(Default)]
struct Bench {
  proxies: Mutex<Vec<String>>,
  groups: Mutex<Vec<String>>,
  profiles: Mutex<Vec<BenchProfile>>,
  cookies: Mutex<Vec<String>>,
  totp: Mutex<Vec<String>>,
  rotation: Mutex<Vec<(String, String)>>,
  progress: Mutex<Vec<(usize, usize)>>,
  made_proxies: AtomicUsize,
  refuse_profile: Option<&'static str>,
  refuse_group: bool,
  refuse_extras: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BenchProfile {
  name: String,
  proxy: Option<String>,
  group: Option<String>,
}

fn refused(what: &str) -> Result<(), String> {
  Err(crate::backend_error(what))
}

#[async_trait]
impl Workshop for Bench {
  fn make_proxy(&self, proxy: &NewProxy) -> Result<String, String> {
    self.made_proxies.fetch_add(1, Ordering::SeqCst);
    self.proxies.lock().unwrap().push(proxy.name.clone());
    Ok(proxy.name.clone())
  }

  fn drop_proxy(&self, id: &str) {
    self.proxies.lock().unwrap().retain(|proxy| proxy != id);
  }

  fn make_group(&self, name: &str) -> Result<String, String> {
    if self.refuse_group {
      return Err(crate::backend_error("GROUP_SAVE_FAILED"));
    }
    self.groups.lock().unwrap().push(name.to_string());
    Ok(name.to_string())
  }

  fn drop_group(&self, id: &str) {
    self.groups.lock().unwrap().retain(|group| group != id);
  }

  async fn make_profile(&self, new: NewProfile<'_>) -> Result<String, String> {
    if self.refuse_profile == Some(new.row.name.as_str()) {
      return Err(crate::backend_error("INTERNAL_ERROR"));
    }
    self.profiles.lock().unwrap().push(BenchProfile {
      name: new.row.name.clone(),
      proxy: new.proxy_id,
      group: new.group_id,
    });
    Ok(format!("id of {}", new.row.name))
  }

  async fn add_cookies(&self, profile_id: &str, _text: &str) -> Result<(), String> {
    if self.refuse_extras {
      return refused("COOKIE_IMPORT_FAILED");
    }
    self.cookies.lock().unwrap().push(profile_id.to_string());
    Ok(())
  }

  fn add_totp(&self, profile_id: &str, _key: &str) -> Result<(), String> {
    if self.refuse_extras {
      return refused("TOTP_LIMIT_REACHED");
    }
    self.totp.lock().unwrap().push(profile_id.to_string());
    Ok(())
  }

  fn set_rotation_url(&self, proxy_id: &str, url: &str) -> Result<(), String> {
    self
      .rotation
      .lock()
      .unwrap()
      .push((proxy_id.to_string(), url.to_string()));
    Ok(())
  }

  fn report_progress(&self, done: usize, total: usize) {
    self.progress.lock().unwrap().push((done, total));
  }
}

fn text(value: &str) -> Option<String> {
  Some(value.to_string())
}

fn row(number: u32, name: &str, host: &str) -> TableRow {
  TableRow {
    row: number,
    name: text(name),
    proxy: Some(format!("socks5://{host}:1080")),
    ..Default::default()
  }
}

fn settings() -> TemplateSettings {
  TemplateSettings {
    browser: text("camoufox"),
    ..Default::default()
  }
}

fn planned(rows: Vec<TableRow>) -> Plan {
  plan(rows, &settings(), &Known::default())
}

async fn run(bench: &Bench, plan: &Plan) -> TableCreateResult {
  carry_out(bench, plan, &|| false).await
}

#[tokio::test]
async fn every_good_row_is_made_and_a_bad_one_is_reported() {
  let bench = Bench::default();
  let bad = TableRow {
    totp: text("not a key!"),
    ..row(3, "Bad", "192.0.2.3")
  };
  let plan = planned(vec![
    row(2, "Shop", "192.0.2.1"),
    bad,
    row(4, "Mail", "192.0.2.1"),
  ]);
  let result = run(&bench, &plan).await;

  let created: Vec<_> = result
    .created
    .iter()
    .map(|row| (row.row, row.name.as_str(), row.id.as_str()))
    .collect();
  assert_eq!(
    created,
    [(2, "Shop", "id of Shop"), (4, "Mail", "id of Mail")]
  );
  assert_eq!(result.failed.len(), 1);
  assert_eq!(result.failed[0].row, 3);
  assert!(result.failed[0].error.contains("\"TOTP_INVALID\""));
  assert!(!result.cancelled);
  assert_eq!(bench.made_proxies.load(Ordering::SeqCst), 1);
  assert_eq!(*bench.proxies.lock().unwrap(), ["192.0.2.1:1080"]);
  assert_eq!(*bench.progress.lock().unwrap(), [(1, 2), (2, 2)]);
}

#[tokio::test]
async fn a_failed_row_leaves_nothing_behind_and_the_next_one_makes_it_again() {
  let bench = Bench {
    refuse_profile: Some("Shop"),
    ..Default::default()
  };
  let in_group = |row: TableRow| TableRow {
    group: text("Shops"),
    ..row
  };
  let alone = planned(vec![in_group(row(1, "Shop", "192.0.2.1"))]);
  let result = run(&bench, &alone).await;
  assert_eq!(result.failed.len(), 1);
  assert!(bench.proxies.lock().unwrap().is_empty());
  assert!(bench.groups.lock().unwrap().is_empty());

  let shared = planned(vec![
    in_group(row(1, "Shop", "192.0.2.1")),
    in_group(row(2, "Mail", "192.0.2.1")),
  ]);
  let result = run(&bench, &shared).await;
  assert_eq!((result.created.len(), result.failed.len()), (1, 1));
  assert_eq!(
    *bench.profiles.lock().unwrap(),
    [BenchProfile {
      name: "Mail".to_string(),
      proxy: text("192.0.2.1:1080"),
      group: text("Shops"),
    }]
  );
  assert_eq!(bench.proxies.lock().unwrap().len(), 1);
  assert_eq!(bench.groups.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_failed_row_keeps_what_an_earlier_row_uses() {
  let bench = Bench {
    refuse_profile: Some("Mail"),
    ..Default::default()
  };
  let plan = planned(vec![
    row(1, "Shop", "192.0.2.1"),
    row(2, "Mail", "192.0.2.1"),
  ]);
  let result = run(&bench, &plan).await;
  assert_eq!((result.created.len(), result.failed.len()), (1, 1));
  assert_eq!(bench.proxies.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_group_that_cannot_be_made_takes_its_rows_proxy_back() {
  let bench = Bench {
    refuse_group: true,
    ..Default::default()
  };
  let in_group = TableRow {
    group: text("Shops"),
    ..row(1, "Shop", "192.0.2.1")
  };
  let result = run(&bench, &planned(vec![in_group])).await;
  assert!(result.failed[0].error.contains("GROUP_SAVE_FAILED"));
  assert!(bench.proxies.lock().unwrap().is_empty());
  assert!(bench.profiles.lock().unwrap().is_empty());
}

fn with_extras(cookies: &str) -> TableRow {
  TableRow {
    cookies: text(cookies),
    totp: text("JBSWY3DPEHPK3PXP"),
    rotation_url: text("https://rotate.example.test/"),
    ..row(1, "Shop", "192.0.2.1")
  }
}

#[tokio::test]
async fn cookies_keys_and_links_follow_the_profile() {
  let bench = Bench::default();
  let cookies = r#"[{"name":"sid","value":"1","domain":".example.test"}]"#;
  let result = run(&bench, &planned(vec![with_extras(cookies)])).await;
  assert!(result.created[0].warnings.is_empty());
  assert_eq!(*bench.cookies.lock().unwrap(), ["id of Shop"]);
  assert_eq!(*bench.totp.lock().unwrap(), ["id of Shop"]);
  let links = bench.rotation.lock().unwrap();
  assert_eq!(links.len(), 1);
  assert_eq!(links[0].0, "Shop");
  assert!(links[0].1.starts_with("https://rotate.example.test"));
}

#[tokio::test]
async fn a_profile_stays_when_its_cookies_or_key_cannot_be_written() {
  let bench = Bench {
    refuse_extras: true,
    ..Default::default()
  };
  let cookies = r#"[{"name":"sid","value":"1","domain":".example.test"}]"#;
  let result = run(&bench, &planned(vec![with_extras(cookies)])).await;
  assert!(result.failed.is_empty());
  assert_eq!(
    codes(result.created[0].warnings.iter()),
    BTreeSet::from(["COOKIE_IMPORT_FAILED", "TOTP_LIMIT_REACHED"].map(str::to_string))
  );
}

#[tokio::test]
async fn cookies_that_have_all_expired_are_not_written() {
  let bench = Bench::default();
  let expired =
    r#"[{"name":"sid","value":"1","domain":".example.test","expirationDate":1000000000}]"#;
  let result = run(&bench, &planned(vec![with_extras(expired)])).await;
  assert!(result.created[0].warnings.is_empty());
  assert!(bench.cookies.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_cancelled_run_keeps_what_it_made() {
  let bench = Bench::default();
  let plan = planned(vec![
    row(1, "Shop", "192.0.2.1"),
    row(2, "Mail", "192.0.2.2"),
  ]);
  let is_cancelled = || !bench.profiles.lock().unwrap().is_empty();
  let result = carry_out(&bench, &plan, &is_cancelled).await;
  assert!(result.cancelled);
  assert_eq!(result.created.len(), 1);
  assert!(result.failed.is_empty());
}

#[test]
fn a_camoufox_profile_is_written_with_its_own_location_setting() {
  let asked = |geoip: Option<bool>| TemplateSettings {
    camoufox_config: Some(CamoufoxConfig {
      geoip: geoip.map(serde_json::Value::Bool),
      language: text("proxy"),
      ..Default::default()
    }),
    ..settings()
  };
  for geoip in [None, Some(true), Some(false)] {
    let config = camoufox_config_for(&asked(geoip), &CheckedRow::default());
    assert_eq!(config.geoip, geoip.map(serde_json::Value::Bool));
    assert_eq!(config.language, text("proxy"));
    assert_eq!(
      unplaced(&config).geoip,
      Some(serde_json::Value::Bool(false))
    );
  }

  let own = CheckedRow {
    language: text("ru-RU"),
    ..Default::default()
  };
  let config = camoufox_config_for(&settings(), &own);
  assert_eq!(config.geoip, Some(serde_json::Value::Bool(true)));
  assert_eq!(config.language, text("ru-RU"));
}

#[test]
fn a_templates_language_and_switches_reach_the_profiles_of_its_engine() {
  let own_language = CheckedRow {
    language: text("ru-RU"),
    ..Default::default()
  };
  let device = FuryConfig::new_profile();
  let template = TemplateSettings {
    browser: text("fury"),
    fury_config: Some(FuryConfig {
      language: text("de-DE"),
      save_traffic: Some(true),
      block_images: Some(true),
      ..Default::default()
    }),
    ..Default::default()
  };
  let made = |settings: &TemplateSettings, row: &CheckedRow| {
    let profile = BrowserProfile {
      browser: "fury".to_string(),
      fury_config: Some(device.clone()),
      ..Default::default()
    };
    finished(profile, &settings.after_creation(), settings, row)
      .fury_config
      .unwrap()
  };
  let from_template = FuryConfig {
    language: text("de-DE"),
    save_traffic: Some(true),
    block_images: Some(true),
    ..device.clone()
  };
  assert_eq!(made(&template, &CheckedRow::default()), from_template);
  assert_eq!(
    made(&template, &own_language),
    FuryConfig {
      language: text("ru-RU"),
      ..from_template
    }
  );
  let plain = TemplateSettings {
    browser: text("fury"),
    ..Default::default()
  };
  assert_eq!(made(&plain, &CheckedRow::default()), device);

  let template = TemplateSettings {
    camoufox_config: Some(CamoufoxConfig {
      language: text("de-DE"),
      save_traffic: Some(true),
      block_images: Some(true),
      ..Default::default()
    }),
    ..settings()
  };
  for (row, language) in [(CheckedRow::default(), "de-DE"), (own_language, "ru-RU")] {
    let config = camoufox_config_for(&template, &row);
    assert_eq!(config.language.as_deref(), Some(language));
    assert_eq!(config.save_traffic, Some(true));
    assert_eq!(config.block_images, Some(true));
  }
}

#[test]
fn a_row_says_more_than_the_settings() {
  let settings = TemplateSettings {
    note: text("common"),
    status_id: text("s1"),
    start_urls: vec!["https://common.example.test".to_string()],
    startup_mode: Some(crate::profile::startup::Mode::Blank),
    ..settings()
  };
  let patched = |row: CheckedRow| {
    let mut profile = BrowserProfile {
      browser: "camoufox".to_string(),
      ..Default::default()
    };
    patch_for(&settings.after_creation(), &row).apply_to(&mut profile);
    profile
  };

  let common = patched(CheckedRow::default());
  assert_eq!(common.note, text("common"));
  assert_eq!(common.status_id, text("s1"));
  assert_eq!(
    common.startup_mode,
    Some(crate::profile::startup::Mode::Blank)
  );

  let own = patched(CheckedRow {
    note: text("own"),
    status: Some(None),
    start_urls: vec!["https://own.example.test".to_string()],
    tags: vec!["shop".to_string()],
    ..Default::default()
  });
  assert_eq!(own.note, text("own"));
  assert_eq!(own.status_id, None);
  assert_eq!(own.start_urls, ["https://own.example.test"]);
  assert_eq!(own.startup_mode, Some(crate::profile::startup::Mode::Pages));
  assert_eq!(own.tags, ["shop"]);
}

#[test]
fn the_result_has_the_contract_shape() {
  let result = TableCreateResult {
    created: vec![CreatedRow {
      row: 1,
      id: "p1".to_string(),
      name: "Shop".to_string(),
      warnings: Vec::new(),
    }],
    failed: vec![FailedRow {
      row: 2,
      name: "Mail".to_string(),
      error: "{}".to_string(),
    }],
    cancelled: false,
  };
  assert_eq!(
    serde_json::to_value(result).unwrap(),
    serde_json::json!({
      "created": [{ "row": 1, "id": "p1", "name": "Shop", "warnings": [] }],
      "failed": [{ "row": 2, "name": "Mail", "error": "{}" }],
      "cancelled": false
    })
  );
}

#[test]
fn the_log_names_codes_and_nothing_else() {
  let errors = [
    r#"{"code":"PROFILE_NAME_EXISTS","params":{"name":"Shop"}}"#.to_string(),
    "could not reach user:secret".to_string(),
  ];
  assert_eq!(
    codes(errors.iter()),
    BTreeSet::from(["PROFILE_NAME_EXISTS", "UNCODED"].map(str::to_string))
  );
}
