//! Fury, the anti-detect Chromium engine (fork): github.com/furyteamtop/
//! fury-antidetect-browser, AGPL-3.0-or-later. Owl downloads its core
//! (`api_client/fury.rs`), builds the config with Fury's own `fury-shared`
//! crate and launches it through the profile's local proxy worker.

pub mod browser;
pub mod config;
#[cfg(test)]
mod live_test;
mod lookups;
pub mod old_cache;
pub mod process;
pub mod settings;
mod traffic;

pub use config::FuryConfig;
