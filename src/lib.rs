pub mod camoufox;
pub mod gate;
mod installed;
mod launch;
mod opener;
mod persona;
mod profile;
pub mod protocol;
mod store;

pub use opener::{Opener, Remote, Window};
pub use store::Store;

pub fn default_browser() -> Result<String, String> {
    installed::default().map(|browser| browser.name)
}

pub fn release() {
    profile::release();
}

pub fn default_dir() -> std::path::PathBuf {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_else(|| "/".into());
    if cfg!(target_os = "macos") {
        return home.join("Library/Application Support/viahost");
    }
    std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()).map(std::path::PathBuf::from).unwrap_or_else(|| home.join(".local/share")).join("viahost")
}
