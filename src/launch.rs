use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use crate::persona::Persona;

const CONTAINED_HOME: &str = "viahost-home";
const FONTS_CONF: &str = "viahost-fonts.conf";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Family {
    Chromium,
    Firefox,
}

enum Settings {
    UserJs(String),
    Preferences,
}

const WEBRTC_POLICY: &str = "disable_non_proxied_udp";

pub struct Launch {
    pub args: Vec<String>,
    pub env: Vec<(&'static str, String)>,
    settings: Settings,
    contained: bool,
    fonts: Option<String>,
}

fn linux_fonts_conf(app: &Path) -> Result<String, String> {
    let fail = |e: String| format!("the managed browser's fonts are incomplete ({e}); download it again with setup; nothing was opened");
    let fonts = app.join("fonts");
    let groups: serde_json::Value = serde_json::from_slice(&std::fs::read(fonts.join("groups.json")).map_err(|e| fail(e.to_string()))?).map_err(|e| fail(e.to_string()))?;
    let dirs: String = groups["readBy"]["lin"].as_array().into_iter().flatten().filter_map(|g| g.as_str()).map(|g| fonts.join(g)).filter(|d| d.is_dir()).map(|d| format!("<dir>{}</dir>\n\t", d.display())).collect();
    if dirs.is_empty() {
        return Err(fail("no Linux font groups".into()));
    }
    let template = std::fs::read_to_string(app.join("fontconfig/linux/fonts.conf")).map_err(|e| fail(e.to_string()))?;
    let placeholder = "<dir prefix=\"cwd\">fonts</dir>";
    if !template.contains(placeholder) {
        return Err(fail("its fonts.conf has no font folder to fill in".into()));
    }
    Ok(template.replace(placeholder, dirs.trim_end()))
}

fn chromium_preferences(profile: &Path) -> Result<(), String> {
    let fail = |e: String| format!("could not write the browser's WebRTC setting to {}: {e}; nothing was opened", profile.display());
    let dir = profile.join("Default");
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).map_err(|e| fail(e.to_string()))?;
    let file = dir.join("Preferences");
    let mut prefs = match std::fs::read(&file) {
        Ok(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|e| fail(e.to_string()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return Err(fail(e.to_string())),
    };
    let root = prefs.as_object_mut().ok_or_else(|| fail("it isn't a JSON object".into()))?;
    let webrtc = root.entry("webrtc").or_insert_with(|| serde_json::json!({}));
    let webrtc = webrtc.as_object_mut().ok_or_else(|| fail("its webrtc entry isn't a JSON object".into()))?;
    webrtc.insert("ip_handling_policy".into(), WEBRTC_POLICY.into());
    std::fs::write(&file, prefs.to_string()).map_err(|e| fail(e.to_string()))
}

fn proxy_prefs(port: u16) -> [(&'static str, String); 12] {
    [
        ("network.proxy.type", "1".into()),
        ("network.proxy.socks", "\"127.0.0.1\"".into()),
        ("network.proxy.socks_port", port.to_string()),
        ("network.proxy.socks_version", "5".into()),
        ("network.proxy.socks_remote_dns", "true".into()),
        ("network.proxy.socks5_remote_dns", "true".into()),
        ("network.proxy.no_proxies_on", "\"\"".into()),
        ("network.proxy.allow_hijacking_localhost", "true".into()),
        ("network.proxy.failover_direct", "false".into()),
        ("media.peerconnection.ice.proxy_only", "true".into()),
        ("media.peerconnection.ice.default_address_only", "true".into()),
        ("media.peerconnection.ice.no_host", "true".into()),
    ]
}

fn managed_prefs(downloads: &Path, persona: &Persona) -> Vec<(&'static str, String)> {
    let quoted = |s: &str| serde_json::to_string(s).expect("a string serializes");
    vec![
        ("network.proxy.allow_bypass", "false".into()),
        ("network.dns.disabled", "true".into()),
        ("network.trr.mode", "5".into()),
        ("network.http.http3.enable", "false".into()),
        ("network.captive-portal-service.enabled", "false".into()),
        ("network.connectivity-service.enabled", "false".into()),
        ("intl.accept_languages", quoted(persona.languages())),
        ("layout.css.prefers-color-scheme.content-override", if persona.dark() { "0" } else { "1" }.into()),
        ("toolkit.telemetry.enabled", "false".into()),
        ("toolkit.telemetry.shutdownPingSender.enabled", "false".into()),
        ("datareporting.healthreport.uploadEnabled", "false".into()),
        ("datareporting.policy.dataSubmissionEnabled", "false".into()),
        ("browser.ipProtection.enabled", "false".into()),
        ("browser.ipProtection.optedOut", "true".into()),
        ("app.normandy.enabled", "false".into()),
        ("browser.shell.checkDefaultBrowser", "false".into()),
        ("browser.startup.homepage_override.mstone", "\"ignore\"".into()),
        ("browser.aboutwelcome.enabled", "false".into()),
        ("termsofuse.bypassNotification", "true".into()),
        ("browser.download.folderList", "2".into()),
        ("browser.download.dir", quoted(&downloads.display().to_string())),
    ]
}

fn user_js<'a>(prefs: impl Iterator<Item = &'a (&'static str, String)>) -> String {
    prefs.map(|(name, value)| format!("user_pref(\"{name}\", {value});\n")).collect()
}

pub fn marker(family: Family, profile: &Path) -> String {
    match family {
        Family::Firefox => format!("--profile {} ", profile.display()),
        Family::Chromium => format!("--user-data-dir={} ", profile.display()),
    }
}

impl Launch {
    pub fn managed(app: &Path, profile: &Path, port: u16, persona: &Persona, home: &Path) -> Result<Launch, String> {
        let config = serde_json::to_string(&persona.config()).expect("a persona serializes");
        let mut env = vec![("TZ", persona.time_zone().to_owned()), ("MOZ_CRASHREPORTER_DISABLE", "1".into()), ("CAMOU_CONFIG", config)];
        let fonts = if cfg!(target_os = "macos") {
            env.push(("CFFIXED_USER_HOME", profile.join(CONTAINED_HOME).display().to_string()));
            None
        } else {
            env.push(("FONTCONFIG_FILE", profile.join(FONTS_CONF).display().to_string()));
            Some(linux_fonts_conf(app)?)
        };
        let prefs = user_js(proxy_prefs(port).iter().chain(managed_prefs(&home.join("Downloads"), persona).iter()));
        Ok(Launch { args: vec!["--profile".into(), profile.display().to_string()], env, settings: Settings::UserJs(prefs), contained: cfg!(target_os = "macos"), fonts })
    }

    pub fn installed(family: Family, profile: &Path, port: u16) -> Launch {
        let (args, settings) = match family {
            Family::Firefox => (vec!["--profile".into(), profile.display().to_string()], Settings::UserJs(user_js(proxy_prefs(port).iter()))),
            Family::Chromium => (
                vec![
                    format!("--user-data-dir={}", profile.display()),
                    format!("--proxy-server=socks5://127.0.0.1:{port}"),
                    "--proxy-bypass-list=<-loopback>".into(),
                    "--no-first-run".into(),
                    "--no-default-browser-check".into(),
                ],
                Settings::Preferences,
            ),
        };
        Launch { args, env: Vec::new(), settings, contained: false, fonts: None }
    }

    pub fn stamp(&self) -> String {
        let settings = match &self.settings {
            Settings::UserJs(prefs) => prefs.clone(),
            Settings::Preferences => format!("webrtc.ip_handling_policy={WEBRTC_POLICY}"),
        };
        self.args.iter().cloned().chain(self.env.iter().map(|(name, value)| format!("{name}={value}"))).chain([settings]).collect::<Vec<_>>().join("\n")
    }

    pub fn prepare(&self, profile: &Path) -> Result<(), String> {
        let fail = |e: std::io::Error| format!("could not write the browser's settings: {e}; nothing was opened");
        if self.contained {
            for dir in ["Library/Application Support", "Library/Caches", "Documents", "Downloads"] {
                std::fs::DirBuilder::new().recursive(true).mode(0o700).create(profile.join(CONTAINED_HOME).join(dir)).map_err(fail)?;
            }
        }
        if let Some(fonts) = &self.fonts {
            std::fs::write(profile.join(FONTS_CONF), fonts).map_err(fail)?;
        }
        match &self.settings {
            Settings::UserJs(prefs) => std::fs::write(profile.join("user.js"), prefs).map_err(fail),
            Settings::Preferences => chromium_preferences(profile),
        }
    }
}
