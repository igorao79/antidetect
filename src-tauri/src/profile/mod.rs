pub mod activity;
pub(crate) mod after_exit;
mod camoufox;
pub mod clear_on_close;
pub mod clone_copies;
pub mod encryption;
pub mod fury;
pub mod manager;
pub mod origin;
pub mod password;
pub mod patch;
pub mod portable;
pub mod quick;
pub mod startup;
pub mod trash;
pub mod types;

pub use manager::ProfileManager;
pub use types::BrowserProfile;
