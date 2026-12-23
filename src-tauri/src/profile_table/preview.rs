//! A plan as the dialog shows it. No login, password or link leaves here.

use super::checks::Issue;
use super::plan::{address, GroupUse, Known, Plan, PlannedRow, Route};
use crate::browser::ProxySettings;
use serde::Serialize;
use std::collections::HashSet;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TablePreview {
  pub rows: Vec<PreviewRow>,
  /// Rows without errors.
  pub creatable: usize,
  pub new_proxies: usize,
  pub new_groups: usize,
}

#[derive(Debug, Serialize)]
pub struct PreviewRow {
  pub row: u32,
  pub name: String,
  pub proxy: Option<PreviewProxy>,
  pub cookies: Option<PreviewCookies>,
  pub group: Option<PreviewGroup>,
  pub issues: Vec<Issue>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewProxy {
  pub existing_id: Option<String>,
  pub name: String,
  pub address: String,
  pub proxy_type: String,
  pub has_login: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct PreviewCookies {
  pub count: usize,
  pub expired: usize,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewGroup {
  pub name: String,
  pub is_new: bool,
}

pub fn preview(plan: &Plan, known: &Known) -> TablePreview {
  let made: Vec<&PlannedRow> = plan
    .rows
    .iter()
    .filter(|row| row.checked.is_creatable())
    .collect();
  let new_proxies: HashSet<usize> = made
    .iter()
    .filter_map(|row| match row.route {
      Route::New(index) => Some(index),
      _ => None,
    })
    .collect();
  let new_groups: HashSet<usize> = made
    .iter()
    .filter_map(|row| match row.group {
      GroupUse::New(index) => Some(index),
      _ => None,
    })
    .collect();
  TablePreview {
    creatable: made.len(),
    new_proxies: new_proxies.len(),
    new_groups: new_groups.len(),
    rows: plan
      .rows
      .iter()
      .map(|row| preview_row(row, plan, known))
      .collect(),
  }
}

fn preview_row(row: &PlannedRow, plan: &Plan, known: &Known) -> PreviewRow {
  PreviewRow {
    row: row.checked.row,
    name: row.name.clone(),
    proxy: preview_proxy(&row.route, plan, known),
    cookies: row.checked.cookies.as_ref().map(|cookies| PreviewCookies {
      count: cookies.count,
      expired: cookies.expired,
    }),
    group: preview_group(&row.group, plan, known),
    issues: row.checked.issues.clone(),
  }
}

fn preview_proxy(route: &Route, plan: &Plan, known: &Known) -> Option<PreviewProxy> {
  let shown = |existing_id: Option<String>, name: &str, settings: &ProxySettings| PreviewProxy {
    existing_id,
    name: name.to_string(),
    address: address(settings),
    proxy_type: settings.proxy_type.clone(),
    has_login: [&settings.username, &settings.password]
      .into_iter()
      .flatten()
      .any(|part| !part.is_empty()),
  };
  match route {
    Route::None | Route::Vpn(_) => None,
    Route::New(index) => {
      let proxy = &plan.proxies[*index];
      Some(shown(None, &proxy.name, &proxy.settings))
    }
    Route::Stored(id) => known
      .proxies
      .iter()
      .find(|proxy| proxy.id == *id)
      .map(|proxy| shown(Some(id.clone()), &proxy.name, &proxy.settings)),
  }
}

fn preview_group(group: &GroupUse, plan: &Plan, known: &Known) -> Option<PreviewGroup> {
  match group {
    GroupUse::None => None,
    GroupUse::New(index) => Some(PreviewGroup {
      name: plan.groups[*index].clone(),
      is_new: true,
    }),
    GroupUse::Stored(id) => known
      .groups
      .iter()
      .find(|known| known.id == *id)
      .map(|known| PreviewGroup {
        name: known.name.clone(),
        is_new: false,
      }),
  }
}
