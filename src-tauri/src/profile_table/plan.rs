//! What a table makes, decided before anything is written. The preview shows
//! this plan and creation carries it out, so both give a row the same name,
//! proxy and group.

use super::checks::{check_row, CheckedRow, Issue, Named, RowProxy, Rules, TableRow};
use super::names::Names;
use crate::browser::ProxySettings;
use crate::group_manager::same_group_name;
use crate::profile_templates::TemplateSettings;
use std::collections::{HashMap, HashSet};

const DEFAULT_NAME: &str = "Profile";

/// What Owl holds already.
#[derive(Debug, Default)]
pub struct Known {
  pub profile_names: Vec<String>,
  pub proxies: Vec<KnownProxy>,
  pub groups: Vec<Named>,
  pub statuses: Vec<Named>,
}

#[derive(Debug, Clone)]
pub struct KnownProxy {
  pub id: String,
  pub name: String,
  pub settings: ProxySettings,
  pub rotation_url: Option<String>,
  /// Not a cloud proxy, whose settings change by themselves.
  pub own: bool,
}

#[derive(Debug)]
pub struct NewProxy {
  pub name: String,
  pub settings: ProxySettings,
}

/// How a profile reaches the network.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Route {
  None,
  Vpn(String),
  Stored(String),
  /// Index in `Plan::proxies`.
  New(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupUse {
  None,
  Stored(String),
  /// Index in `Plan::groups`.
  New(usize),
}

#[derive(Debug)]
pub struct PlannedRow {
  /// Free in Owl and in the table.
  pub name: String,
  pub route: Route,
  pub group: GroupUse,
  pub checked: CheckedRow,
}

#[derive(Debug)]
pub struct Plan {
  pub rows: Vec<PlannedRow>,
  pub proxies: Vec<NewProxy>,
  pub groups: Vec<String>,
}

pub fn plan(rows: Vec<TableRow>, settings: &TemplateSettings, known: &Known) -> Plan {
  let rules = Rules {
    engine: settings.engine(),
    tags: &settings.tags,
    statuses: &known.statuses,
    proxies: &known.proxies,
    cookies_lost: cookies_lost(settings),
  };
  let mut rows: Vec<CheckedRow> = rows.into_iter().map(|row| check_row(row, &rules)).collect();
  // The rows that will be made come first wherever something is handed out, so
  // a row with an error changes nothing for them.
  let (made, refused): (Vec<usize>, Vec<usize>) =
    (0..rows.len()).partition(|index| rows[*index].is_creatable());

  let names = final_names(&mut rows, [&made, &refused], settings, known);
  let order: Vec<usize> = made.iter().chain(&refused).copied().collect();
  let (group_uses, groups) = plan_groups(&rows, &order, settings, known);
  let (routes, proxies) = plan_routes(&mut rows, &order, settings, known);
  let proxies = named_proxies(proxies, &rows, &made, &routes, &names, known);

  let rows = rows
    .into_iter()
    .zip(names)
    .zip(routes.into_iter().zip(group_uses))
    .map(|((checked, name), (route, group))| PlannedRow {
      name,
      route,
      group,
      checked,
    })
    .collect();
  Plan {
    rows,
    proxies,
    groups,
  }
}

/// A temporary profile gets no cookies, and one that clears its data on close
/// has them until then.
fn cookies_lost(settings: &TemplateSettings) -> Option<&'static str> {
  if settings.ephemeral {
    Some("COOKIES_NOT_KEPT")
  } else if settings.clear_on_close {
    Some("COOKIES_ONE_LAUNCH")
  } else {
    None
  }
}

fn final_names(
  rows: &mut [CheckedRow],
  passes: [&[usize]; 2],
  settings: &TemplateSettings,
  known: &Known,
) -> Vec<String> {
  let base = settings.name_prefix.as_deref().unwrap_or(DEFAULT_NAME);
  let stored = Names::new(known.profile_names.iter().map(String::as_str));
  let mut names = Names::new(known.profile_names.iter().map(String::as_str));
  let mut seen: HashSet<String> = HashSet::new();
  let mut chosen: Vec<String> = vec![String::new(); rows.len()];
  for pass in passes {
    let (named, unnamed): (Vec<usize>, Vec<usize>) = pass
      .iter()
      .copied()
      .partition(|index| rows[*index].name.is_some());
    names.reserve(
      named
        .iter()
        .filter_map(|index| rows[*index].name.as_deref()),
    );
    for index in named {
      let wanted = rows[index].name.clone().unwrap_or_default();
      let problem = if stored.is_taken(&wanted) {
        Some("NAME_EXISTS")
      } else if !seen.insert(wanted.to_lowercase()) {
        Some("NAME_DUPLICATE_IN_TABLE")
      } else {
        None
      };
      chosen[index] = match problem {
        Some(code) => {
          rows[index].issues.push(Issue::warning("name", code));
          names.take(&wanted)
        }
        None => wanted,
      };
    }
    let series = names.take_series(base, unnamed.len());
    for (index, name) in unnamed.into_iter().zip(series) {
      chosen[index] = name;
    }
  }
  chosen
}

fn plan_groups(
  rows: &[CheckedRow],
  order: &[usize],
  settings: &TemplateSettings,
  known: &Known,
) -> (Vec<GroupUse>, Vec<String>) {
  let default = match &settings.group_id {
    Some(id) => GroupUse::Stored(id.clone()),
    None => GroupUse::None,
  };
  let mut uses = vec![default; rows.len()];
  let mut new: Vec<String> = Vec::new();
  for &index in order {
    let Some(name) = &rows[index].group else {
      continue;
    };
    let stored = known
      .groups
      .iter()
      .find(|group| same_group_name(&group.name, name));
    uses[index] = match stored {
      Some(group) => GroupUse::Stored(group.id.clone()),
      None => GroupUse::New(
        new
          .iter()
          .position(|group| same_group_name(group, name))
          .unwrap_or_else(|| {
            new.push(name.clone());
            new.len() - 1
          }),
      ),
    };
  }
  (uses, new)
}

fn plan_routes(
  rows: &mut [CheckedRow],
  order: &[usize],
  settings: &TemplateSettings,
  known: &Known,
) -> (Vec<Route>, Vec<ProxySettings>) {
  let mut routes = vec![Route::None; rows.len()];
  let mut new: Vec<ProxySettings> = Vec::new();
  let mut places: HashMap<ProxyKey, Route> = HashMap::new();
  let mut links: HashMap<Route, String> = HashMap::new();
  for proxy in known.proxies.iter().filter(|proxy| proxy.own) {
    let route = Route::Stored(proxy.id.clone());
    if let Some(url) = &proxy.rotation_url {
      links.insert(route.clone(), url.clone());
    }
    places.entry(ProxyKey::of(&proxy.settings)).or_insert(route);
  }
  let mut common = common_routes(settings).into_iter().cycle();
  for &index in order {
    let row = &mut rows[index];
    // The row is not made: a proxy of the settings would hide why.
    if row.has_error_in("proxy") {
      continue;
    }
    let route = match &row.proxy {
      Some(RowProxy::Stored(id)) => Route::Stored(id.clone()),
      Some(RowProxy::Written(proxy)) => places
        .entry(ProxyKey::of(proxy))
        .or_insert_with(|| {
          new.push(proxy.clone());
          Route::New(new.len() - 1)
        })
        .clone(),
      None => common.next().unwrap_or(Route::None),
    };
    if route == Route::None {
      row.issues.push(Issue::warning("proxy", "PROXY_MISSING"));
    }
    keep_link(row, &route, &mut links);
    routes[index] = route;
  }
  (routes, new)
}

/// A proxy has one change-IP link: the one it is stored with, else the first
/// the table gives it. A row without a proxy of its own has nothing to put a
/// link on, since the settings' proxies serve other rows too.
fn keep_link(row: &mut CheckedRow, route: &Route, links: &mut HashMap<Route, String>) {
  let Some(url) = row.rotation_url.take() else {
    return;
  };
  let is_used =
    row.proxy.is_some() && *links.entry(route.clone()).or_insert_with(|| url.clone()) == url;
  if is_used {
    row.rotation_url = Some(url);
  } else {
    row
      .issues
      .push(Issue::warning("rotationUrl", "CHANGE_IP_LINK_UNUSED"));
  }
}

/// What the settings give the rows without a proxy of their own, in turn.
fn common_routes(settings: &TemplateSettings) -> Vec<Route> {
  if let Some(id) = &settings.vpn_id {
    return vec![Route::Vpn(id.clone())];
  }
  let pool = if settings.proxy_ids.is_empty() {
    settings.proxy_id.as_slice()
  } else {
    settings.proxy_ids.as_slice()
  };
  pool.iter().cloned().map(Route::Stored).collect()
}

/// What makes two proxies the same one.
#[derive(Debug, PartialEq, Eq, Hash)]
struct ProxyKey {
  proxy_type: String,
  host: String,
  port: u16,
  username: String,
  password: String,
  /// The configuration of a share link, without the name it carries.
  link: Option<String>,
}

impl ProxyKey {
  fn of(settings: &ProxySettings) -> Self {
    let link = settings.vless_uri.as_deref().map(|uri| {
      crate::xray::parse_share_link(uri)
        .and_then(|parsed| crate::xray::export_share_link(&parsed.config, None))
        .unwrap_or_else(|_| uri.to_string())
    });
    Self {
      proxy_type: settings.proxy_type.to_lowercase(),
      host: settings.host.to_lowercase(),
      port: settings.port,
      username: settings.username.clone().unwrap_or_default(),
      password: settings.password.clone().unwrap_or_default(),
      link,
    }
  }
}

/// A new proxy is called what the table calls it, else as its only profile,
/// else by its address.
fn named_proxies(
  proxies: Vec<ProxySettings>,
  rows: &[CheckedRow],
  made: &[usize],
  routes: &[Route],
  profile_names: &[String],
  known: &Known,
) -> Vec<NewProxy> {
  let mut names = Names::new(known.proxies.iter().map(|proxy| proxy.name.as_str()));
  proxies
    .into_iter()
    .enumerate()
    .map(|(number, settings)| {
      let users: Vec<usize> = made
        .iter()
        .copied()
        .filter(|index| routes[*index] == Route::New(number))
        .collect();
      let called = users
        .iter()
        .find_map(|index| rows[*index].proxy_name.clone());
      let wanted = match (called, users.as_slice()) {
        (Some(name), _) => name,
        (None, [only]) => profile_names[*only].clone(),
        (None, _) => address(&settings),
      };
      NewProxy {
        name: names.take(&wanted),
        settings,
      }
    })
    .collect()
}

pub fn address(settings: &ProxySettings) -> String {
  if settings.host.contains(':') && !settings.host.starts_with('[') {
    format!("[{}]:{}", settings.host, settings.port)
  } else {
    format!("{}:{}", settings.host, settings.port)
  }
}
