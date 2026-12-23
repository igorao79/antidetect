use super::checks::{Named, Severity, TableRow};
use super::plan::{plan, GroupUse, Known, KnownProxy, Plan, Route};
use super::preview::{preview, PreviewGroup, TablePreview};
use crate::browser::ProxySettings;
use crate::profile::edit::{MAX_NAME_CHARS, MAX_NOTE_CHARS, MAX_TAGS, MAX_TAG_CHARS};
use crate::profile_templates::TemplateSettings;

const PROXY: &str = "socks5://user:secret@192.0.2.1:1080";
const LIVE_COOKIE: &str = r#"{"name":"sid","value":"1","domain":".example.test"}"#;
const EXPIRED_COOKIE: &str =
  r#"{"name":"old","value":"1","domain":".example.test","expirationDate":1000000000}"#;

fn text(value: &str) -> Option<String> {
  Some(value.to_string())
}

fn row(number: u32) -> TableRow {
  TableRow {
    row: number,
    proxy: text(PROXY),
    ..Default::default()
  }
}

fn named(number: u32, name: &str) -> TableRow {
  TableRow {
    name: text(name),
    ..row(number)
  }
}

fn camoufox() -> TemplateSettings {
  TemplateSettings {
    browser: text("camoufox"),
    ..Default::default()
  }
}

fn known_proxy(id: &str, name: &str, host: &str) -> KnownProxy {
  KnownProxy {
    id: id.to_string(),
    name: name.to_string(),
    settings: ProxySettings {
      proxy_type: "socks5".to_string(),
      host: host.to_string(),
      port: 1080,
      username: text("user"),
      password: text("secret"),
      vless_uri: None,
    },
    rotation_url: None,
    own: true,
  }
}

fn shown(rows: Vec<TableRow>, settings: &TemplateSettings, known: &Known) -> TablePreview {
  preview(&plan(rows, settings, known), known)
}

fn names(plan: &Plan) -> Vec<&str> {
  plan.rows.iter().map(|row| row.name.as_str()).collect()
}

/// The issues of one row checked alone: field, code, and whether it is an error.
fn issues_of(row: TableRow) -> Vec<(&'static str, String, bool)> {
  let preview = shown(vec![row], &camoufox(), &Known::default());
  preview.rows[0]
    .issues
    .iter()
    .map(|issue| {
      (
        issue.field,
        issue.code.clone(),
        issue.severity == Severity::Error,
      )
    })
    .collect()
}

#[test]
fn a_row_without_problems_has_no_issues() {
  let full = TableRow {
    rotation_url: text("https://rotate.example.test/?key=1"),
    cookies: Some(format!("[{LIVE_COOKIE}]")),
    note: text("first account"),
    tags: Some(vec!["shop".to_string()]),
    group: text("Shops"),
    start_urls: Some(vec!["example.test".to_string()]),
    totp: text("jbsw y3dp ehpk 3pxp"),
    language: text("ru-RU"),
    ..named(2, "Shop")
  };
  assert_eq!(issues_of(full), []);
  for blank in ["", "  ", "[]", "{}", " null "] {
    let without_cookies = TableRow {
      cookies: text(blank),
      ..row(2)
    };
    assert_eq!(issues_of(without_cookies), [], "{blank:?}");
  }
}

#[test]
fn every_value_that_cannot_be_used_is_an_error_of_its_field() {
  let cases = [
    (
      TableRow {
        name: Some("n".repeat(MAX_NAME_CHARS + 1)),
        ..row(1)
      },
      ("name", "NAME_TOO_LONG"),
    ),
    (
      TableRow {
        proxy: text("not a proxy"),
        ..row(1)
      },
      ("proxy", "PROXY_UNREADABLE"),
    ),
    (
      TableRow {
        proxy: text("192.0.2.1:8000\n192.0.2.2:8000"),
        ..row(1)
      },
      ("proxy", "PROXY_UNREADABLE"),
    ),
    (
      TableRow {
        proxy: text("192.0.2.1:8000:192.0.2.2:9000"),
        ..row(1)
      },
      ("proxy", "PROXY_AMBIGUOUS"),
    ),
    (
      TableRow {
        rotation_url: text("rotate me"),
        ..row(1)
      },
      ("rotationUrl", "ROTATION_URL_INVALID"),
    ),
    (
      TableRow {
        cookies: text("no cookies here"),
        ..row(1)
      },
      ("cookies", "COOKIES_UNREADABLE"),
    ),
    (
      TableRow {
        totp: text("not a key!"),
        ..row(1)
      },
      ("totp", "TOTP_INVALID"),
    ),
    (
      TableRow {
        start_urls: Some(vec!["javascript:alert(1)".to_string()]),
        ..row(1)
      },
      ("startUrls", "START_URL_INVALID"),
    ),
    (
      TableRow {
        start_urls: Some(vec!["https://example.test".to_string(); 21]),
        ..row(1)
      },
      ("startUrls", "START_URLS_TOO_MANY"),
    ),
    (
      TableRow {
        language: text("not a language"),
        ..row(1)
      },
      ("language", "LANGUAGE_INVALID"),
    ),
    (
      TableRow {
        note: Some("n".repeat(MAX_NOTE_CHARS + 1)),
        ..row(1)
      },
      ("note", "NOTE_TOO_LONG"),
    ),
    (
      TableRow {
        group: Some("g".repeat(1_000)),
        ..row(1)
      },
      ("group", "GROUP_NAME_INVALID"),
    ),
    (
      TableRow {
        tags: Some(vec!["t".repeat(MAX_TAG_CHARS + 1)]),
        ..row(1)
      },
      ("tags", "TAG_TOO_LONG"),
    ),
    (
      TableRow {
        tags: Some((0..=MAX_TAGS).map(|tag| tag.to_string()).collect()),
        ..row(1)
      },
      ("tags", "TAGS_TOO_MANY"),
    ),
  ];
  for (row, (field, code)) in cases {
    let errors: Vec<_> = issues_of(row)
      .into_iter()
      .filter(|(_, _, is_error)| *is_error)
      .collect();
    assert_eq!(errors, [(field, code.to_string(), true)]);
  }
}

#[test]
fn what_a_profile_can_do_without_is_a_warning() {
  let warning = |field, code: &str| vec![(field, code.to_string(), false)];
  let expired = TableRow {
    cookies: Some(format!("[{EXPIRED_COOKIE}]")),
    ..row(1)
  };
  assert_eq!(
    issues_of(expired),
    warning("cookies", "COOKIES_ALL_EXPIRED")
  );
  let no_proxy = TableRow {
    proxy: None,
    ..row(1)
  };
  assert_eq!(issues_of(no_proxy), warning("proxy", "PROXY_MISSING"));
  let unknown_status = TableRow {
    status: text("Banned"),
    ..row(1)
  };
  assert_eq!(
    issues_of(unknown_status),
    warning("status", "STATUS_UNKNOWN")
  );
}

#[test]
fn a_proxy_that_cannot_be_read_is_not_replaced_by_one_of_the_settings() {
  let settings = TemplateSettings {
    proxy_ids: vec!["p1".to_string(), "p2".to_string()],
    ..camoufox()
  };
  let known = Known {
    proxies: vec![
      known_proxy("p1", "One", "192.0.2.8"),
      known_proxy("p2", "Two", "192.0.2.9"),
    ],
    ..Default::default()
  };
  let broken = TableRow {
    proxy: text("not a proxy"),
    rotation_url: text("https://rotate.example.test/"),
    ..row(1)
  };
  for settings in [&settings, &camoufox()] {
    let preview = shown(vec![broken.clone()], settings, &known);
    let row = &preview.rows[0];
    assert!(row.proxy.is_none());
    let codes: Vec<_> = row.issues.iter().map(|issue| issue.code.as_str()).collect();
    assert_eq!(codes, ["PROXY_UNREADABLE"]);
  }
}

#[test]
fn a_word_that_is_no_proxy_type_is_an_error_and_not_a_login() {
  for kind in ["мобильный", "4G", "HTTP/SOCKS5", "Residential"] {
    let typed = TableRow {
      proxy: Some(format!("{kind}://user:secret@192.0.2.1:8080")),
      ..row(1)
    };
    let error = ("proxy", "PROXY_UNREADABLE".to_string(), true);
    assert_eq!(issues_of(typed), [error], "{kind}");
  }
}

/// The route of one row with this proxy cell, or the code of its error.
fn route_of(cell: &str, known: &Known) -> Result<Route, String> {
  let source = TableRow {
    proxy: text(cell),
    ..row(1)
  };
  let mut plan = plan(vec![source], &camoufox(), known);
  let planned = plan.rows.remove(0);
  match planned.checked.error() {
    Some(issue) => Err(issue.code.clone()),
    None => Ok(planned.route),
  }
}

#[test]
fn a_stored_proxy_can_be_named() {
  let known = Known {
    proxies: vec![
      known_proxy("words", "My DE proxy", "192.0.2.5"),
      known_proxy("number", "Profile 1", "192.0.2.6"),
      known_proxy("login", "My DE proxy 1", "192.0.2.9"),
      known_proxy("site", "mail.example 1", "192.0.2.10"),
      known_proxy("address", "192.0.2.7:1080", "192.0.2.7"),
      known_proxy("moved", "192.0.2.50:1080", "192.0.2.8"),
    ],
    ..Default::default()
  };
  for (cell, id) in [
    ("My DE proxy", "words"),
    (" My DE proxy ", "words"),
    ("Profile 1", "number"),
    ("My DE proxy 1", "login"),
    ("mail.example 1", "site"),
    ("192.0.2.7:1080", "address"),
  ] {
    let stored = Route::Stored(id.to_string());
    assert_eq!(route_of(cell, &known), Ok(stored), "{cell:?}");
  }
  // Another address than the proxy called so has by now.
  assert_eq!(route_of("192.0.2.50:1080", &known), Ok(Route::New(0)));
  for unknown in ["my de proxy", "My DE", "Profile 2"] {
    let refused = Err("PROXY_UNREADABLE".to_string());
    assert_eq!(route_of(unknown, &known), refused, "{unknown:?}");
  }
  assert_eq!(route_of("localhost:1080", &known), Ok(Route::New(0)));
}

#[test]
fn a_name_that_several_stored_proxies_have_is_an_error() {
  let known = Known {
    proxies: vec![
      known_proxy("p1", "Twin", "192.0.2.5"),
      known_proxy("p2", "Twin", "192.0.2.6"),
    ],
    ..Default::default()
  };
  assert_eq!(
    route_of("Twin", &known),
    Err("PROXY_NAME_NOT_UNIQUE".to_string())
  );
}

#[test]
fn a_change_ip_link_nothing_can_use_is_a_warning() {
  let first = "https://rotate.example.test/?key=1";
  let second = "https://rotate.example.test/?key=2";
  let linked = |number, host: Option<&str>, url: &str| TableRow {
    row: number,
    proxy: host.map(|host| format!("socks5://user:secret@{host}:1080")),
    rotation_url: text(url),
    ..Default::default()
  };
  let known = Known {
    proxies: vec![
      KnownProxy {
        rotation_url: text(first),
        ..known_proxy("p1", "Linked", "192.0.2.8")
      },
      known_proxy("p2", "Bare", "192.0.2.9"),
    ],
    ..Default::default()
  };
  let settings = TemplateSettings {
    proxy_ids: vec!["p2".to_string()],
    ..camoufox()
  };
  let cases = [
    (linked(1, None, first), false),
    (linked(2, Some("192.0.2.8"), first), true),
    (linked(3, Some("192.0.2.8"), second), false),
    (linked(4, Some("192.0.2.9"), second), true),
    (linked(5, Some("192.0.2.1"), first), true),
    (linked(6, Some("192.0.2.1"), first), true),
    (linked(7, Some("192.0.2.1"), second), false),
  ];
  let rows = cases.iter().map(|(row, _)| row.clone()).collect();
  let plan = plan(rows, &settings, &known);

  for (planned, (row, is_used)) in plan.rows.iter().zip(&cases) {
    let checked = &planned.checked;
    let is_warned = checked.issues.iter().any(|issue| {
      (issue.field, issue.code.as_str()) == ("rotationUrl", "CHANGE_IP_LINK_UNUSED")
        && issue.severity == Severity::Warning
    });
    assert_eq!(is_warned, !is_used, "row {}", row.row);
    assert_eq!(checked.rotation_url.is_some(), *is_used, "row {}", row.row);
    assert!(checked.is_creatable());
  }
}

#[test]
fn cookies_a_profile_will_not_keep_are_a_warning() {
  let codes = |settings: &TemplateSettings, cookie: &str| -> Vec<String> {
    let with_cookies = TableRow {
      cookies: Some(format!("[{cookie}]")),
      ..row(1)
    };
    let preview = shown(vec![with_cookies], settings, &Known::default());
    let issues = &preview.rows[0].issues;
    assert!(issues.iter().all(|issue| issue.field == "cookies"));
    issues.iter().map(|issue| issue.code.clone()).collect()
  };
  let temporary = TemplateSettings {
    ephemeral: true,
    ..camoufox()
  };
  let cleared = TemplateSettings {
    clear_on_close: true,
    ..camoufox()
  };
  assert_eq!(codes(&temporary, LIVE_COOKIE), ["COOKIES_NOT_KEPT"]);
  assert_eq!(codes(&cleared, LIVE_COOKIE), ["COOKIES_ONE_LAUNCH"]);
  assert!(codes(&camoufox(), LIVE_COOKIE).is_empty());
  assert_eq!(codes(&temporary, EXPIRED_COOKIE), ["COOKIES_ALL_EXPIRED"]);

  let without_cookies = shown(vec![row(1)], &temporary, &Known::default());
  assert!(without_cookies.rows[0].issues.is_empty());
}

#[test]
fn the_preview_says_whether_a_proxy_has_a_login() {
  let has_login = |proxy: &str| {
    let row = TableRow {
      proxy: text(proxy),
      ..row(1)
    };
    let preview = shown(vec![row], &camoufox(), &Known::default());
    preview.rows[0].proxy.as_ref().unwrap().has_login
  };
  assert!(has_login(PROXY));
  assert!(!has_login("socks5://192.0.2.1:1080"));
}

#[test]
fn a_tag_with_a_comma_stays_one_tag() {
  let tagged = TableRow {
    tags: Some(vec!["a, b".to_string(), "c".to_string()]),
    ..row(1)
  };
  let plan = plan(vec![tagged], &camoufox(), &Known::default());
  assert_eq!(plan.rows[0].checked.tags, ["a, b", "c"]);
}

#[test]
fn cookies_that_were_left_out_are_counted() {
  let cookies = format!(r#"[{LIVE_COOKIE},{EXPIRED_COOKIE},{{"name":"lost","value":"1"}}]"#);
  let partly = TableRow {
    cookies: Some(cookies),
    ..row(1)
  };
  let preview = shown(vec![partly], &camoufox(), &Known::default());

  let row = &preview.rows[0];
  let cookies = row.cookies.as_ref().unwrap();
  assert_eq!((cookies.count, cookies.expired), (2, 1));
  assert_eq!(row.issues.len(), 1);
  assert_eq!(row.issues[0].code, "COOKIES_PARTLY_READ");
  assert_eq!(row.issues[0].params["skipped"], "1");
}

#[test]
fn a_name_in_use_gets_the_next_free_number_and_a_warning() {
  let known = Known {
    profile_names: vec!["Shop".to_string(), "Shop 2".to_string()],
    ..Default::default()
  };
  let rows = vec![
    named(1, "shop"),
    named(2, "Mail"),
    named(3, " Mail "),
    named(4, "Mail 2"),
  ];
  let plan = plan(rows, &camoufox(), &known);

  assert_eq!(names(&plan), ["shop 3", "Mail", "Mail 3", "Mail 2"]);
  let codes: Vec<Vec<&str>> = plan
    .rows
    .iter()
    .map(|row| {
      row
        .checked
        .issues
        .iter()
        .map(|issue| issue.code.as_str())
        .collect()
    })
    .collect();
  assert_eq!(
    codes,
    [
      vec!["NAME_EXISTS"],
      vec![],
      vec!["NAME_DUPLICATE_IN_TABLE"],
      vec![]
    ]
  );
}

#[test]
fn rows_without_a_name_are_numbered_on() {
  let known = Known {
    profile_names: vec!["Shop 4".to_string()],
    ..Default::default()
  };
  let settings = TemplateSettings {
    name_prefix: text("Shop"),
    ..camoufox()
  };
  let rows = || vec![row(1), named(2, "Shop 7"), named(3, "\u{200b}"), row(4)];
  assert_eq!(
    names(&plan(rows(), &settings, &known)),
    ["Shop 8", "Shop 7", "Shop 9", "Shop 10"]
  );
  assert_eq!(
    names(&plan(rows(), &camoufox(), &known)),
    ["Profile 1", "Shop 7", "Profile 2", "Profile 3"]
  );
}

#[test]
fn a_row_with_an_error_takes_no_name_from_the_others() {
  let broken = |number, name: Option<&str>| TableRow {
    name: name.map(str::to_string),
    totp: text("not a key!"),
    ..row(number)
  };
  let rows = vec![
    broken(1, None),
    broken(2, Some("Shop")),
    row(3),
    named(4, "Shop"),
  ];
  let plan = plan(rows, &camoufox(), &Known::default());

  assert_eq!(names(&plan), ["Profile 2", "Shop 2", "Profile 1", "Shop"]);
}

#[test]
fn the_same_proxy_is_stored_once_and_a_stored_one_is_reused() {
  let known = Known {
    proxies: vec![known_proxy("p1", "Home", "192.0.2.9")],
    ..Default::default()
  };
  let with_proxy = |number, proxy: &str| TableRow {
    proxy: text(proxy),
    ..row(number)
  };
  let rows = vec![
    with_proxy(1, PROXY),
    with_proxy(2, "SOCKS5://user:secret@192.0.2.1:1080"),
    with_proxy(3, "socks5://user:secret@192.0.2.9:1080"),
    with_proxy(4, "socks5://user:other@192.0.2.1:1080"),
  ];
  let plan = plan(rows, &camoufox(), &known);

  let routes: Vec<_> = plan.rows.iter().map(|row| row.route.clone()).collect();
  assert_eq!(
    routes,
    [
      Route::New(0),
      Route::New(0),
      Route::Stored("p1".to_string()),
      Route::New(1)
    ]
  );
  let preview = preview(&plan, &known);
  assert_eq!(preview.new_proxies, 2);
  assert_eq!(
    preview.rows[2].proxy.as_ref().unwrap().existing_id,
    text("p1")
  );
}

#[test]
fn a_cloud_proxy_is_not_taken_for_the_same_one() {
  let cloud = KnownProxy {
    own: false,
    ..known_proxy("cloud", "Cloud", "192.0.2.1")
  };
  let known = Known {
    proxies: vec![cloud],
    ..Default::default()
  };
  let plan = plan(vec![row(1)], &camoufox(), &known);
  assert_eq!(plan.rows[0].route, Route::New(0));
}

#[test]
fn a_share_link_is_the_same_proxy_under_another_name() {
  let link = |name: &str| {
    text(&format!(
      "trojan://secret@proxy.example.test:443?security=tls&sni=proxy.example.test#{name}"
    ))
  };
  let rows = ["First", "Second"].map(|name| TableRow {
    proxy: link(name),
    ..row(1)
  });
  let plan = plan(rows.into(), &camoufox(), &Known::default());
  assert!(plan.rows.iter().all(|row| row.checked.is_creatable()));
  assert_eq!(plan.proxies.len(), 1);
}

#[test]
fn a_new_proxy_is_named_after_the_table_its_profile_or_its_address() {
  let known = Known {
    proxies: vec![known_proxy("p1", "Named", "192.0.2.9")],
    ..Default::default()
  };
  let on = |number, name: &str, host: &str, proxy_name: Option<&str>| TableRow {
    proxy: Some(format!("socks5://{host}:1080")),
    proxy_name: proxy_name.map(str::to_string),
    ..named(number, name)
  };
  let rows = vec![
    on(1, "A", "192.0.2.1", Some("Named")),
    on(2, "B", "192.0.2.2", None),
    on(3, "C", "192.0.2.3", None),
    on(4, "D", "192.0.2.3", None),
  ];
  let plan = plan(rows, &camoufox(), &known);
  let names: Vec<_> = plan
    .proxies
    .iter()
    .map(|proxy| proxy.name.as_str())
    .collect();
  assert_eq!(names, ["Named 2", "B", "192.0.2.3:1080"]);
}

#[test]
fn the_settings_give_what_a_row_leaves_out() {
  let settings = TemplateSettings {
    proxy_ids: vec!["p1".to_string(), "p2".to_string()],
    group_id: text("g1"),
    tags: vec!["common".to_string(), "shop".to_string()],
    ..camoufox()
  };
  let known = Known {
    proxies: vec![
      known_proxy("p1", "One", "192.0.2.8"),
      known_proxy("p2", "Two", "192.0.2.9"),
    ],
    groups: vec![Named {
      id: "g1".to_string(),
      name: "Shops".to_string(),
    }],
    ..Default::default()
  };
  let bare = |number| TableRow {
    row: number,
    ..Default::default()
  };
  let own = TableRow {
    tags: Some(vec!["shop".to_string()]),
    group: text("Mail"),
    ..row(2)
  };
  let plan = plan(vec![bare(1), own, bare(3), bare(4)], &settings, &known);

  let routes: Vec<_> = plan.rows.iter().map(|row| row.route.clone()).collect();
  let stored = |id: &str| Route::Stored(id.to_string());
  assert_eq!(
    routes,
    [stored("p1"), Route::New(0), stored("p2"), stored("p1")]
  );
  assert_eq!(plan.rows[1].checked.tags, ["shop", "common"]);
  assert_eq!(plan.rows[0].group, GroupUse::Stored("g1".to_string()));
  assert_eq!(plan.rows[1].group, GroupUse::New(0));
  assert!(plan.rows.iter().all(|row| row.checked.issues.is_empty()));
}

#[test]
fn a_vpn_in_the_settings_is_a_route() {
  let settings = TemplateSettings {
    vpn_id: text("v1"),
    ..camoufox()
  };
  let bare = TableRow {
    row: 1,
    ..Default::default()
  };
  let plan = plan(vec![bare, row(2)], &settings, &Known::default());
  assert_eq!(plan.rows[0].route, Route::Vpn("v1".to_string()));
  assert_eq!(plan.rows[1].route, Route::New(0));
  assert!(plan.rows[0].checked.issues.is_empty());
}

#[test]
fn a_group_is_found_by_name_or_made_once() {
  let known = Known {
    groups: vec![Named {
      id: "g1".to_string(),
      name: "Shops".to_string(),
    }],
    ..Default::default()
  };
  let in_group = |number, group: &str| TableRow {
    group: text(group),
    ..row(number)
  };
  let preview = shown(
    vec![
      in_group(1, "shops "),
      in_group(2, "Mail"),
      in_group(3, "MAIL"),
    ],
    &camoufox(),
    &known,
  );
  let groups: Vec<_> = preview.rows.into_iter().map(|row| row.group).collect();
  let group = |name: &str, is_new| {
    Some(PreviewGroup {
      name: name.to_string(),
      is_new,
    })
  };
  assert_eq!(
    groups,
    [
      group("Shops", false),
      group("Mail", true),
      group("Mail", true)
    ]
  );
  assert_eq!(preview.new_groups, 1);
}

#[test]
fn a_status_is_found_by_its_name_whatever_the_case() {
  let known = Known {
    statuses: vec![Named {
      id: "s1".to_string(),
      name: "Warm".to_string(),
    }],
    ..Default::default()
  };
  let with_status = |status: Option<&str>| TableRow {
    status: status.map(str::to_string),
    ..row(1)
  };
  let rows = vec![
    with_status(Some(" warm ")),
    with_status(Some("Cold")),
    with_status(None),
  ];
  let plan = plan(rows, &camoufox(), &known);
  let statuses: Vec<_> = plan
    .rows
    .iter()
    .map(|row| row.checked.status.clone())
    .collect();
  assert_eq!(statuses, [Some(text("s1")), Some(None), None]);
}

#[test]
fn only_rows_that_will_be_made_are_counted() {
  let broken = TableRow {
    totp: text("not a key!"),
    group: text("Mail"),
    proxy: text("socks5://192.0.2.7:1080"),
    ..named(1, "Broken")
  };
  let preview = shown(
    vec![broken, named(2, "Shop")],
    &camoufox(),
    &Known::default(),
  );
  assert_eq!(preview.creatable, 1);
  assert_eq!(preview.new_proxies, 1);
  assert_eq!(preview.new_groups, 0);
}

#[test]
fn the_preview_has_the_contract_shape_and_no_credentials() {
  let row = TableRow {
    cookies: Some(format!("[{LIVE_COOKIE}]")),
    group: text("Mail"),
    status: text("Banned"),
    ..named(2, "Shop")
  };
  let preview = shown(vec![row], &camoufox(), &Known::default());
  assert_eq!(
    serde_json::to_value(preview).unwrap(),
    serde_json::json!({
      "rows": [{
        "row": 2,
        "name": "Shop",
        "proxy": {
          "existingId": null,
          "name": "Shop",
          "address": "192.0.2.1:1080",
          "proxyType": "socks5",
          "hasLogin": true
        },
        "cookies": { "count": 1, "expired": 0 },
        "group": { "name": "Mail", "isNew": true },
        "issues": [{ "severity": "warning", "field": "status", "code": "STATUS_UNKNOWN" }]
      }],
      "creatable": 1,
      "newProxies": 1,
      "newGroups": 1
    })
  );
}

#[test]
fn a_row_is_read_from_the_names_the_dialog_sends() {
  let row: TableRow = serde_json::from_value(serde_json::json!({
    "row": 3,
    "name": "Shop",
    "proxyName": "Home",
    "rotationUrl": "https://rotate.example.test",
    "startUrls": ["https://example.test"]
  }))
  .unwrap();
  assert_eq!(row.row, 3);
  assert_eq!(row.proxy_name, text("Home"));
  assert_eq!(row.rotation_url, text("https://rotate.example.test"));
  assert_eq!(row.start_urls.unwrap().len(), 1);
  assert!(row.proxy.is_none());
}
