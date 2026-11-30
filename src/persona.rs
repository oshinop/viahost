use std::collections::BTreeSet;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

const CAMOUCORE: &str = include_str!("../data/camoucore.json");
const TERRITORIES: &str = include_str!("../data/territory-languages.json");
const FILE: &str = "viahost-persona.json";
const EXIT_LOOKUP: &str = "https://ipinfo.io/json";
const EXIT_WAIT: Duration = Duration::from_secs(15);
const CHROME_HEIGHT: u32 = 85;
const MIN_LANGUAGE_SHARE: f64 = 0.3;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Os {
    #[serde(rename = "mac")]
    Mac,
    #[serde(rename = "lin")]
    Linux,
}

impl Os {
    fn key(self) -> &'static str {
        match self {
            Os::Mac => "mac",
            Os::Linux => "lin",
        }
    }
}

pub struct Host {
    pub os: Os,
    pub arch: &'static str,
    pub amd: bool,
    pub screen: Option<(u32, u32)>,
}

impl Host {
    pub fn detect() -> Host {
        let os = if cfg!(target_os = "macos") { Os::Mac } else { Os::Linux };
        let amd = std::fs::read_to_string("/proc/cpuinfo").is_ok_and(|info| info.contains("AuthenticAMD"));
        Host { os, arch: std::env::consts::ARCH, amd, screen: real_screen() }
    }
}

#[cfg(target_os = "macos")]
fn real_screen() -> Option<(u32, u32)> {
    const SCRIPT: &str = r#"ObjC.import("AppKit"); const f = $.NSScreen.mainScreen.frame; f.size.width + "x" + f.size.height"#;
    let out = std::process::Command::new("osascript").args(["-l", "JavaScript", "-e", SCRIPT]).output().ok()?;
    parse_size(String::from_utf8_lossy(&out.stdout).trim())
}

#[cfg(not(target_os = "macos"))]
fn real_screen() -> Option<(u32, u32)> {
    let run = |program: &str, args: &[&str]| std::process::Command::new(program).args(args).output().ok().map(|out| String::from_utf8_lossy(&out.stdout).into_owned());
    let from_xrandr = run("xrandr", &["--current"]).and_then(|text| text.lines().next()?.split(", ").find_map(|part| part.strip_prefix("current ")).and_then(|size| parse_size(&size.replace(' ', ""))));
    from_xrandr.or_else(|| run("xdpyinfo", &[]).and_then(|text| text.lines().find_map(|line| line.trim().strip_prefix("dimensions:")).and_then(|rest| parse_size(rest.split_whitespace().next()?))))
}

fn parse_size(text: &str) -> Option<(u32, u32)> {
    let (w, h) = text.split_once('x')?;
    Some((w.trim().parse::<f64>().ok()? as u32, h.trim().parse::<f64>().ok()? as u32))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Exit {
    pub ip: String,
    pub country: String,
    pub time_zone: String,
    pub latitude: f64,
    pub longitude: f64,
}

pub async fn locate(proxy_port: u16) -> Result<Exit, String> {
    let fail = |e: String| format!("could not look up where the remote machine's connection comes out ({EXIT_LOOKUP}): {e}");
    let proxy = reqwest::Proxy::all(format!("socks5h://127.0.0.1:{proxy_port}")).map_err(|e| fail(e.to_string()))?;
    let client = reqwest::Client::builder().proxy(proxy).timeout(EXIT_WAIT).build().map_err(|e| fail(e.to_string()))?;
    let body: Value = client.get(EXIT_LOOKUP).send().await.and_then(reqwest::Response::error_for_status).map_err(|e| fail(e.to_string()))?.json().await.map_err(|e| fail(e.to_string()))?;
    let field = |name: &str| body[name].as_str().filter(|s| !s.is_empty()).map(str::to_owned).ok_or_else(|| fail(format!("the answer has no {name}")));
    let (latitude, longitude) = field("loc")?.split_once(',').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))).ok_or_else(|| fail("its location doesn't parse".into()))?;
    let time_zone = field("timezone")?;
    if !crate::protocol::valid_time_zone(&time_zone) {
        return Err(fail(format!("{time_zone} isn't a time zone")));
    }
    Ok(Exit { ip: field("ip")?, country: field("country")?.to_ascii_uppercase(), time_zone, latitude, longitude })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Persona {
    seed: u64,
    os: Os,
    engine: String,
    device: Map<String, Value>,
    dark: bool,
    exit: Option<Exit>,
    place: Map<String, Value>,
    languages: String,
    time_zone: String,
}

impl Persona {
    pub fn load(profile: &Path) -> Option<Persona> {
        serde_json::from_slice(&std::fs::read(profile.join(FILE)).ok()?).ok()
    }

    pub fn save(&self, profile: &Path) -> Result<(), String> {
        let text = serde_json::to_vec_pretty(self).expect("a persona serializes");
        std::fs::write(profile.join(FILE), text).map_err(|e| format!("could not save the managed browser's identity: {e}"))
    }

    pub fn create(host: &Host, engine: &str) -> Result<Persona, String> {
        let seed = u64::from_le_bytes(crate::protocol::random::<8>().map_err(|e| format!("no randomness for the managed browser's identity: {e}"))?);
        Ok(Persona::from_seed(seed, host, engine))
    }

    fn from_seed(seed: u64, host: &Host, engine: &str) -> Persona {
        let mut rng = Rng(seed);
        let device = match host.os {
            Os::Mac => mac_device(&mut rng, host),
            Os::Linux => linux_device(&mut rng, host),
        };
        let dark = rng.chance(0.5);
        let mut persona = Persona { seed, os: host.os, engine: String::new(), device, dark, exit: None, place: Map::new(), languages: String::new(), time_zone: String::new() };
        persona.set_engine(host, engine);
        persona
    }

    pub fn fits(&self, host: &Host) -> bool {
        self.os == host.os
    }

    pub fn set_engine(&mut self, host: &Host, engine: &str) {
        let ua = user_agent(host, engine);
        self.device.insert("navigator.userAgent".into(), json!(ua));
        self.device.insert("headers.User-Agent".into(), json!(ua));
        self.engine = engine.to_owned();
    }

    pub fn engine(&self) -> &str {
        &self.engine
    }

    pub fn exit(&self) -> Option<&Exit> {
        self.exit.as_ref()
    }

    pub fn place_at(&mut self, exit: Option<Exit>, fallback_time_zone: &str) {
        let country = exit.as_ref().map_or("US", |e| e.country.as_str()).to_owned();
        let mut rng = Rng(self.seed ^ fnv(country.as_bytes()));
        let (language, script) = pick_language(&mut rng, &country);
        let tag = format!("{language}-{country}");
        let mut place = Map::new();
        place.insert("navigator.language".into(), json!(tag));
        place.insert("locale:language".into(), json!(language));
        place.insert("locale:region".into(), json!(country));
        if let Some(script) = script {
            place.insert("locale:script".into(), json!(script));
        }
        self.time_zone = exit.as_ref().map_or_else(|| fallback_time_zone.to_owned(), |e| e.time_zone.clone());
        place.insert("timezone".into(), json!(self.time_zone));
        if let Some(exit) = &exit {
            let (dy, dx) = ((rng.unit() - 0.5) * 0.05, (rng.unit() - 0.5) * 0.05);
            place.insert("geolocation:latitude".into(), json!(exit.latitude + dy));
            place.insert("geolocation:longitude".into(), json!(exit.longitude + dx));
            place.insert("geolocation:accuracy".into(), json!(rng.between(25, 150)));
            if exit.ip.parse::<std::net::Ipv4Addr>().is_ok() {
                place.insert("webrtc:ipv4".into(), json!(exit.ip));
            }
        }
        self.languages = if language == "en" { format!("{tag}, en") } else { format!("{tag}, {language}, en-US, en") };
        place.insert("locale:all".into(), json!(self.languages));
        place.insert("headers.Accept-Language".into(), json!(accept_language(&self.languages)));
        self.place = place;
        self.exit = exit;
    }

    pub fn config(&self) -> Map<String, Value> {
        let mut config = self.device.clone();
        config.extend(self.place.clone());
        config
    }

    pub fn languages(&self) -> &str {
        &self.languages
    }

    pub fn dark(&self) -> bool {
        self.dark
    }

    pub fn time_zone(&self) -> &str {
        &self.time_zone
    }
}

fn accept_language(languages: &str) -> String {
    let tags: Vec<&str> = languages.split(',').map(str::trim).filter(|t| !t.is_empty()).collect();
    let step = 1.0 / tags.len() as f64;
    tags.iter()
        .enumerate()
        .map(|(i, tag)| match i {
            0 => (*tag).to_owned(),
            _ => format!("{tag};q=0.{}", ((1.0 - step * i as f64) * 10.0 + 0.5) as u32),
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn user_agent(host: &Host, engine: &str) -> String {
    match host.os {
        Os::Mac => format!("Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:{engine}) Gecko/20100101 Firefox/{engine}"),
        Os::Linux => format!("Mozilla/5.0 (X11; Linux {}; rv:{engine}) Gecko/20100101 Firefox/{engine}", linux_arch(host)),
    }
}

fn linux_arch(host: &Host) -> &'static str {
    if host.arch == "aarch64" { "aarch64" } else { "x86_64" }
}

fn data() -> &'static Value {
    static DATA: OnceLock<Value> = OnceLock::new();
    DATA.get_or_init(|| serde_json::from_str(CAMOUCORE).expect("the bundled identity data parses"))
}

fn territories() -> &'static Value {
    static DATA: OnceLock<Value> = OnceLock::new();
    DATA.get_or_init(|| serde_json::from_str(TERRITORIES).expect("the bundled language data parses"))
}

fn list<'a>(value: &'a Value) -> &'a [Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }

    fn between(&mut self, low: u32, high: u32) -> u32 {
        low + (self.next() % u64::from(high - low + 1)) as u32
    }

    fn weighted<'a, T>(&mut self, items: &'a [T], weight: impl Fn(&T) -> f64) -> &'a T {
        let total: f64 = items.iter().map(&weight).sum();
        let mut roll = self.unit() * total;
        for item in items {
            roll -= weight(item);
            if roll <= 0.0 {
                return item;
            }
        }
        items.last().expect("a non-empty choice")
    }

    fn sample<T: Clone>(&mut self, items: &[T], count: usize) -> Vec<T> {
        let mut pool = items.to_vec();
        let mut out = Vec::new();
        while !pool.is_empty() && out.len() < count {
            let index = (self.next() % pool.len() as u64) as usize;
            out.push(pool.swap_remove(index));
        }
        out
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &b| (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

fn pick_language(rng: &mut Rng, country: &str) -> (String, Option<String>) {
    let spoken: Vec<(String, f64)> = list(&territories()[country])
        .iter()
        .filter_map(|entry| Some((entry[0].as_str()?.to_owned(), entry[1].as_f64()?)))
        .filter(|(tag, share)| *share >= MIN_LANGUAGE_SHARE && tag.split('-').next().is_some_and(|lang| lang.len() == 2))
        .collect();
    if spoken.is_empty() {
        return ("en".into(), None);
    }
    let (tag, _) = rng.weighted(&spoken, |(_, share)| *share);
    let mut parts = tag.split('-');
    let language = parts.next().unwrap_or("en").to_owned();
    let script = parts.next().filter(|s| s.len() == 4).map(str::to_owned);
    (language, script)
}

fn screen(config: &mut Map<String, Value>, width: u32, height: u32, avail_width: u32, avail_height: u32, depth: u32, ratio: f64) {
    for (key, value) in [("screen.width", width), ("screen.height", height), ("screen.availWidth", avail_width), ("screen.availHeight", avail_height), ("screen.availLeft", 0), ("screen.availTop", 0), ("screen.colorDepth", depth), ("screen.pixelDepth", depth)] {
        config.insert(key.into(), json!(value));
    }
    config.insert("window.devicePixelRatio".into(), json!(ratio));
}

fn window(rng: &mut Rng, config: &mut Map<String, Value>, host: &Host, avail_width: u32, avail_height: u32) {
    let (mut width, mut height) = if rng.chance(0.55) {
        (avail_width, avail_height.saturating_sub(CHROME_HEIGHT))
    } else {
        let width = rng.between((avail_width * 6 / 10).max(1024.min(avail_width)), avail_width);
        let top = avail_height.saturating_sub(CHROME_HEIGHT);
        (width, rng.between((top * 7 / 10).max(640.min(top)), top))
    };
    if let Some((real_width, real_height)) = host.screen {
        width = width.min(real_width);
        height = height.min(real_height.saturating_sub(CHROME_HEIGHT + 40));
    }
    config.insert("window.innerWidth".into(), json!(width));
    config.insert("window.innerHeight".into(), json!(height));
}

fn not_the_host(host: &Host, width: u32, height: u32) -> bool {
    host.screen != Some((width, height))
}

fn mac_device(rng: &mut Rng, host: &Host) -> Map<String, Value> {
    let d = data();
    let mut config = Map::new();
    let cards = list(&d["mediaDevices"]["mac"]["cards"]);
    let card = rng.weighted(cards, |c| c["w"].as_f64().unwrap_or(0.0)).clone();
    let model = text(&card["model"]).to_owned();
    let panels = &d["appleSiliconPanels"];
    let panel = match model.as_str() {
        "MacBook Air" => Some(if rng.chance(0.7) { "MacBook Air 13.6\"" } else { "MacBook Air 15.3\"" }),
        "MacBook Pro" => Some(if rng.chance(0.6) { "MacBook Pro 14\"" } else { "MacBook Pro 16\"" }),
        "iMac" => Some("iMac 24\""),
        _ => None,
    };
    let taskbar = d["macTaskbarHeight"].as_u64().unwrap_or(76) as u32;
    let size_of = |s: &Value| (s[0].as_u64().unwrap_or(0) as u32, s[1].as_u64().unwrap_or(0) as u32);
    let (width, height, ratio) = match panel {
        Some(panel) => {
            let all: Vec<(u32, u32)> = list(&panels[panel]).iter().map(size_of).collect();
            let others: Vec<(u32, u32)> = all.iter().copied().filter(|&(w, h)| not_the_host(host, w, h)).collect();
            let sizes = if others.is_empty() { all } else { others };
            let default = sizes.len().saturating_sub(2);
            let indexed: Vec<(usize, (u32, u32))> = sizes.into_iter().enumerate().collect();
            let &(_, (w, h)) = rng.weighted(&indexed, |(i, _)| if *i == default { 3.0 } else { 1.0 });
            (w, h, 2.0)
        }
        None => {
            let built_in: BTreeSet<(u32, u32)> = panels.as_object().into_iter().flat_map(|p| p.values()).flat_map(list).map(size_of).collect();
            let sample_size = |s: &Value| (s["width"].as_u64().unwrap_or(0) as u32, s["height"].as_u64().unwrap_or(0) as u32);
            let external: Vec<&Value> = list(&d["appleSiliconSamples"]).iter().filter(|s| !built_in.contains(&sample_size(s)) && not_the_host(host, sample_size(s).0, sample_size(s).1)).collect();
            let sample = rng.weighted(&external, |_| 1.0);
            let (w, h) = sample_size(sample);
            (w, h, sample["devicePixelRatio"].as_f64().unwrap_or(2.0))
        }
    };
    screen(&mut config, width, height, width, height.saturating_sub(taskbar), 30, ratio);
    window(rng, &mut config, host, width, height.saturating_sub(taskbar));
    let cores: &[(u32, f64)] = match panel {
        Some("MacBook Air 13.6\"") | Some("MacBook Air 15.3\"") => &[(8, 6.0), (10, 4.0)],
        Some("MacBook Pro 14\"") => &[(8, 2.0), (10, 3.0), (11, 2.0), (12, 3.0), (14, 2.0)],
        Some("MacBook Pro 16\"") => &[(12, 3.0), (14, 2.0), (16, 2.0)],
        Some(_) => &[(8, 3.0), (10, 2.0)],
        None if model == "Mac Studio" => &[(10, 1.0), (12, 2.0), (14, 1.0), (16, 1.0), (20, 1.0), (24, 1.0), (28, 1.0), (32, 1.0)],
        None => &[(8, 2.0), (10, 3.0), (12, 2.0), (14, 1.0)],
    };
    config.insert("navigator.hardwareConcurrency".into(), json!(rng.weighted(cores, |(_, w)| *w).0));
    config.insert("navigator.platform".into(), json!("MacIntel"));
    config.insert("navigator.oscpu".into(), json!("Intel Mac OS X 10.15"));
    config.insert("navigator.appVersion".into(), json!("5.0 (Macintosh)"));
    config.insert("navigator.maxTouchPoints".into(), json!(0));
    config.insert("fonts".into(), json!(native_fonts(Os::Mac)));
    config.insert("voices".into(), json!(mac_voices(rng)));
    config.extend(media_devices(rng, Os::Mac, Some(card)));
    config
}

fn linux_device(rng: &mut Rng, host: &Host) -> Map<String, Value> {
    let d = data();
    let mut config = Map::new();
    let bases = list(&d["fontBases"]["lin"]);
    let release = rng.weighted(bases, |b| b["weight"].as_f64().unwrap_or(0.0)).clone();
    let samples: Vec<&Value> = list(&d["linuxSamples"]).iter().filter(|s| not_the_host(host, s["width"].as_u64().unwrap_or(0) as u32, s["height"].as_u64().unwrap_or(0) as u32)).collect();
    let sample = rng.weighted(&samples, |_| 1.0);
    let get = |key: &str| sample[key].as_u64().unwrap_or(0) as u32;
    let (width, height, avail_width, avail_height) = (get("width"), get("height"), get("availWidth"), get("availHeight"));
    screen(&mut config, width, height, avail_width, avail_height, get("colorDepth").max(24), sample["devicePixelRatio"].as_f64().unwrap_or(1.0));
    window(rng, &mut config, host, avail_width, avail_height);
    let mut cores = get("cores").max(2);
    let intel_only: Vec<u32> = list(&d["intelOnlyCoreCounts"]).iter().filter_map(|c| c.as_u64().map(|c| c as u32)).collect();
    if host.amd && intel_only.contains(&cores) {
        cores += 2;
    }
    config.insert("navigator.hardwareConcurrency".into(), json!(cores));
    let platform = format!("Linux {}", linux_arch(host));
    config.insert("navigator.platform".into(), json!(platform));
    config.insert("navigator.oscpu".into(), json!(platform));
    config.insert("navigator.appVersion".into(), json!("5.0 (X11)"));
    config.insert("navigator.maxTouchPoints".into(), json!(0));
    config.insert("fonts".into(), json!(linux_fonts(rng, &release)));
    let grid = &d["voices"]["lin"]["releases"][text(&release["id"])]["speechd"];
    config.insert("voices:speechd".into(), grid.clone());
    config.extend(media_devices(rng, Os::Linux, None));
    config
}

fn names(value: &Value) -> Vec<String> {
    list(value).iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

fn add_markers(fonts: &mut Vec<String>, os: Os) {
    for marker in names(&data()["markerFonts"][os.key()]) {
        if !fonts.contains(&marker) {
            fonts.push(marker);
        }
    }
}

fn native_fonts(os: Os) -> Vec<String> {
    let essential: BTreeSet<String> = names(&data()["essentialFonts"][os.key()]).into_iter().collect();
    let all = names(&data()["fonts"][os.key()]);
    let mut fonts: Vec<String> = all.iter().filter(|f| essential.contains(*f)).cloned().collect();
    let listed: BTreeSet<&String> = all.iter().collect();
    fonts.extend(essential.iter().filter(|f| !listed.contains(f)).cloned());
    add_markers(&mut fonts, os);
    fonts
}

fn linux_fonts(rng: &mut Rng, release: &Value) -> Vec<String> {
    let d = data();
    let mut fonts = names(&release["fonts"]);
    let mut chosen: BTreeSet<String> = fonts.iter().cloned().collect();
    let essential: BTreeSet<String> = names(&d["essentialFonts"]["lin"]).into_iter().collect();
    for font in names(&d["fonts"]["lin"]) {
        if essential.contains(&font) && chosen.insert(font.clone()) {
            fonts.push(font);
        }
    }
    for unit in list(&d["fontGroups"]["lin"]) {
        if unit.get("requiresLocale").is_some_and(|v| !v.is_null()) || !rng.chance(unit["prob"].as_f64().unwrap_or(0.0)) {
            continue;
        }
        let mut members: Vec<String> = names(&unit["fonts"]).into_iter().filter(|f| !chosen.contains(f)).collect();
        if members.is_empty() {
            continue;
        }
        if text(&unit["kind"]) == "alacarte" {
            let sizes = list(&unit["sizes"]);
            let count = if sizes.is_empty() { members.len() } else { rng.weighted(sizes, |s| s["w"].as_f64().unwrap_or(0.0))["n"].as_u64().unwrap_or(1) as usize };
            members = rng.sample(&members, count.clamp(1, members.len()));
        }
        for font in members {
            if chosen.insert(font.clone()) {
                fonts.push(font);
            }
        }
    }
    add_markers(&mut fonts, Os::Linux);
    fonts
}

fn mac_voice_uri(name: &str, lang: &str) -> String {
    let d = data();
    if let Some(uri) = d["voiceUris"][format!("{name}|{lang}")].as_str() {
        return uri.to_owned();
    }
    let ascii: String = name.chars().filter(char::is_ascii_alphanumeric).collect();
    if names(&d["macNoveltyVoices"]).iter().any(|v| v == name) {
        return format!("urn:moz-tts:osx:com.apple.speech.synthesis.voice.{ascii}");
    }
    if names(&d["macEloquenceVoices"]).iter().any(|v| v == name) {
        return format!("urn:moz-tts:osx:com.apple.eloquence.{lang}.{ascii}");
    }
    format!("urn:moz-tts:osx:com.apple.voice.compact.{lang}.{ascii}")
}

fn mac_voices(rng: &mut Rng) -> Vec<Value> {
    let manifest = &data()["voices"]["mac"];
    let mut entries = names(&manifest["base"]);
    for addition in list(&manifest["additions"]) {
        if addition.get("deferred").is_some_and(|v| v.as_bool() == Some(true)) || addition.get("requiresLocale").is_some_and(|v| !v.is_null()) {
            continue;
        }
        if !rng.chance(addition["prob"].as_f64().unwrap_or(0.0)) {
            continue;
        }
        let voices = names(&addition["voices"]);
        let picked = match text(&addition["kind"]) {
            "alacarte" => {
                let sizes = list(&addition["sizes"]);
                let count = if sizes.is_empty() { 1 } else { rng.weighted(sizes, |s| s["w"].as_f64().unwrap_or(0.0))["n"].as_u64().unwrap_or(1) as usize };
                rng.sample(&voices, count)
            }
            _ => voices,
        };
        for entry in picked {
            if !entries.contains(&entry) {
                let at = entries.iter().position(|e| e.to_lowercase() > entry.to_lowercase()).unwrap_or(entries.len());
                entries.insert(at, entry);
            }
        }
    }
    let default = text(&manifest["systemVoice"]["default"]);
    let mut marked = false;
    entries
        .iter()
        .filter_map(|entry| {
            let mut parts = entry.rsplitn(3, ':');
            let (kind, lang, name) = (parts.next()?, parts.next()?, parts.next()?);
            let is_default = !marked && name == default;
            marked |= is_default;
            Some(json!({ "name": name, "lang": lang, "voiceUri": mac_voice_uri(name, lang), "isDefault": is_default, "isLocalService": kind == "local" }))
        })
        .collect()
}

fn media_devices(rng: &mut Rng, os: Os, card: Option<Value>) -> Map<String, Value> {
    let catalog = &data()["mediaDevices"][os.key()];
    let weight = |v: &Value| v["w"].as_f64().unwrap_or(0.0);
    let (mut mics, mut outs, mut cams): (Vec<(String, String)>, Vec<(String, String)>, Vec<(String, String)>) = (vec![], vec![], vec![]);
    let mut groups = 0;
    let mut group = || {
        groups += 1;
        format!("hw-{groups}")
    };
    let mut add = |item: &Value, group: String, cams: &mut Vec<(String, String)>, camera_group: String| {
        mics.extend(names(&item["mics"]).into_iter().map(|m| (m, group.clone())));
        outs.extend(names(&item["outs"]).into_iter().map(|o| (o, group.clone())));
        if let Some(cam) = item["cam"].as_str() {
            cams.push((cam.to_owned(), camera_group));
        }
    };
    let card = card.unwrap_or_else(|| rng.weighted(list(&catalog["cards"]), weight).clone());
    let no_mic = os == Os::Linux && rng.chance(0.20);
    let (card_group, card_camera) = (group(), group());
    if no_mic {
        let mut silent = card.clone();
        silent["mics"] = json!([]);
        add(&silent, card_group, &mut cams, card_camera);
    } else {
        add(&card, card_group, &mut cams, card_camera);
    }
    if os == Os::Linux && rng.chance(if no_mic { 0.45 * 0.3 } else { 0.45 }) {
        let builtin: Vec<&Value> = list(&catalog["cameras"]).iter().filter(|c| c["mic"].is_null()).collect();
        if !builtin.is_empty() {
            let cam = rng.weighted(&builtin, |c| weight(c));
            cams.push((text(&cam["cam"]).to_owned(), group()));
        }
    }
    if rng.chance(catalog["p_headset"].as_f64().unwrap_or(0.0)) {
        let headset = rng.weighted(list(&catalog["headsets"]), weight).clone();
        let (g, c) = (group(), group());
        add(&headset, g, &mut cams, c);
    }
    if rng.chance(catalog["p_display"].as_f64().unwrap_or(0.0)) {
        let display = rng.weighted(list(&catalog["displays"]), weight).clone();
        let (g, c) = (group(), group());
        add(&display, g, &mut cams, c);
    }
    if rng.chance(catalog["p_extra_camera"].as_f64().unwrap_or(0.0)) {
        let all = list(&catalog["cameras"]);
        let external: Vec<&Value> = all.iter().filter(|c| !c["mic"].is_null()).collect();
        let pool: Vec<&Value> = if external.is_empty() { all.iter().collect() } else { external };
        let cam = rng.weighted(&pool, |c| weight(c));
        let g = group();
        cams.push((text(&cam["cam"]).to_owned(), g.clone()));
        if let Some(mic) = cam["mic"].as_str() {
            mics.push((mic.to_owned(), g));
        }
    }
    if catalog["monitor_sources"].as_bool() == Some(true) {
        let monitors: Vec<(String, String)> = outs.iter().map(|(label, g)| (format!("Monitor of {label}"), g.clone())).collect();
        mics.extend(monitors);
    }
    let split = |items: &[(String, String)]| (items.iter().map(|(l, _)| l.clone()).collect::<Vec<_>>(), items.iter().map(|(_, g)| g.clone()).collect::<Vec<_>>());
    let ((mic_labels, mic_groups), (cam_labels, cam_groups), (out_labels, out_groups)) = (split(&mics), split(&cams), split(&outs));
    let mut config = Map::new();
    config.insert("mediaDevices:enabled".into(), json!(true));
    config.insert("mediaDevices:micros".into(), json!(mic_labels.len()));
    config.insert("mediaDevices:webcams".into(), json!(cam_labels.len()));
    config.insert("mediaDevices:speakers".into(), json!(out_labels.len()));
    config.insert("mediaDevices:microphoneLabels".into(), json!(mic_labels));
    config.insert("mediaDevices:microphoneGroups".into(), json!(mic_groups));
    config.insert("mediaDevices:webcamLabels".into(), json!(cam_labels));
    config.insert("mediaDevices:webcamGroups".into(), json!(cam_groups));
    config.insert("mediaDevices:speakerLabels".into(), json!(out_labels));
    config.insert("mediaDevices:speakerGroups".into(), json!(out_groups));
    config
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_persona_reads_back_to_the_same_browser_settings() {
        for os in [Os::Mac, Os::Linux] {
            let host = Host { os, arch: "aarch64", amd: false, screen: Some((1728, 1117)) };
            for seed in 0..200 {
                let mut persona = Persona::from_seed(seed, &host, "159.0");
                persona.place_at(Some(Exit { ip: "203.0.113.7".into(), country: "SG".into(), time_zone: "Asia/Singapore".into(), latitude: 1.2897, longitude: 103.8501 }), "UTC");
                let back: Persona = serde_json::from_slice(&serde_json::to_vec_pretty(&persona).unwrap()).unwrap();
                assert_eq!(serde_json::to_string(&back.config()).unwrap(), serde_json::to_string(&persona.config()).unwrap(), "{os:?} seed {seed}");
            }
        }
    }
}
