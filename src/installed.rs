use std::path::{Path, PathBuf};

use crate::launch::Family;

pub struct Installed {
    pub name: String,
    pub path: PathBuf,
    pub command: Vec<String>,
    pub family: Family,
}

fn unsupported(name: &str) -> String {
    format!("your default browser, {name}, can't be started with its own proxy; only browsers built on Chromium or Firefox can")
}

#[cfg(target_os = "macos")]
pub fn default() -> Result<Installed, String> {
    const SCRIPT: &str = r#"ObjC.import("AppKit"); const app = $.NSWorkspace.sharedWorkspace.URLForApplicationToOpenURL($.NSURL.URLWithString("https://example.com")); const bundle = $.NSBundle.bundleWithURL(app); bundle.bundlePath.js + "\n" + bundle.executablePath.js"#;
    let out = std::process::Command::new("osascript").args(["-l", "JavaScript", "-e", SCRIPT]).output().map_err(|e| format!("could not ask macOS for the default browser: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (bundle, program) = text.trim_end().split_once('\n').ok_or("macOS has no default browser for https links")?;
    let bundle = Path::new(bundle);
    let name = bundle.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| bundle.display().to_string());
    let chromium = std::fs::read_dir(bundle.join("Contents/Frameworks")).into_iter().flatten().flatten().any(|e| e.file_name().to_string_lossy().ends_with(" Framework.framework"));
    let family = if bundle.join("Contents/Resources/omni.ja").is_file() {
        Family::Firefox
    } else if chromium {
        Family::Chromium
    } else {
        return Err(unsupported(&name));
    };
    Ok(Installed { name, path: bundle.to_owned(), command: vec![program.to_owned()], family })
}

#[cfg(not(target_os = "macos"))]
pub fn default() -> Result<Installed, String> {
    let out = std::process::Command::new("xdg-settings").args(["get", "default-web-browser"]).output().map_err(|e| format!("could not ask xdg-settings for the default browser: {e}"))?;
    let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if id.is_empty() {
        return Err("this machine has no default browser (xdg-settings get default-web-browser is empty)".into());
    }
    let name = id.trim_end_matches(".desktop").to_owned();
    let entry = data_dirs().into_iter().map(|dir| dir.join("applications").join(&id)).find_map(|path| std::fs::read_to_string(path).ok()).ok_or_else(|| format!("could not find {id}, the default browser's desktop entry"))?;
    let command = exec(&entry).ok_or_else(|| format!("{id}, the default browser's desktop entry, has no command"))?;
    let program = which(&command[0]).ok_or_else(|| format!("could not find {}, the default browser's program", command[0]))?;
    let dir = program.canonicalize().ok().and_then(|p| p.parent().map(Path::to_owned)).ok_or_else(|| unsupported(&name))?;
    let family = if dir.join("omni.ja").is_file() {
        Family::Firefox
    } else if dir.join("icudtl.dat").is_file() {
        Family::Chromium
    } else {
        return Err(unsupported(&name));
    };
    Ok(Installed { name, path: dir, command, family })
}

#[cfg(not(target_os = "macos"))]
fn data_dirs() -> Vec<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let home = var("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(var("HOME").unwrap_or_else(|| "/".into())).join(".local/share"));
    let system = var("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    std::iter::once(home).chain(std::env::split_paths(&system)).collect()
}

#[cfg(not(target_os = "macos"))]
fn exec(entry: &str) -> Option<Vec<String>> {
    let group = entry.split("\n[").find(|g| g.trim_start_matches('[').starts_with("Desktop Entry]"))?;
    let line = group.lines().find_map(|l| l.strip_prefix("Exec="))?;
    let command: Vec<String> = line.split_whitespace().filter(|t| !t.starts_with('%')).map(|t| t.trim_matches('"').to_owned()).collect();
    (!command.is_empty()).then_some(command)
}

#[cfg(not(target_os = "macos"))]
fn which(program: &str) -> Option<PathBuf> {
    if program.contains('/') {
        return Some(PathBuf::from(program));
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|dir| dir.join(program)).find(|p| p.is_file())
}
