//! Firefox owns places.sqlite. Import a validated list after browser startup.
use std::path::Path;

pub fn install(executable: &Path) {
  let with_hook = |cfg: &str| {
    super::hook::upsert_block(
      cfg,
      "// Owl bookmarks begin",
      "// Owl bookmarks end",
      include_str!("bookmarks.js"),
    )
  };
  if let Err(e) = super::hook::install(executable, with_hook) {
    log::warn!("Camoufox bookmarks hook not installed err=\"{e}\"");
  }
}

pub fn prepare(profile: &crate::profile::BrowserProfile, path: &Path) -> Result<(), String> {
  let file = path.join("owl-bookmarks.json");
  let Some(items) = crate::group_bookmarks::bookmarks_for(profile) else {
    if file.exists() {
      std::fs::remove_file(file).map_err(|e| e.to_string())?;
    }
    return Ok(());
  };
  let items = crate::group_bookmarks::validate(items)?;
  let digest = blake3::hash(&serde_json::to_vec(&items).map_err(|e| e.to_string())?)
    .to_hex()
    .to_string();
  let data = serde_json::json!({"items":items,"digest":digest});
  super::write_if_changed(&file, &data.to_string()).map_err(|e| e.to_string())?;
  Ok(())
}
