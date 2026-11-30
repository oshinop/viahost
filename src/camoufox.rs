use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use sha2::{Digest, Sha256};

pub const RELEASE: &str = "159.0-beta.43";
const DOWNLOADS: &str = "https://github.com/daijro/camoufox/releases/download";
const DOWNLOAD_WAIT: Duration = Duration::from_secs(3600);
const RETIRED: [&str; 2] = ["Firefox.app", "firefox"];
const TAIL: u64 = 1 << 16;
const MERGE_GAP: u64 = 1 << 20;

pub const BUILDS: [Build; 4] = [
    Build { os: "macos", arch: "aarch64", asset: "mac.arm64", digest: "a99debdc269d799daa115d14685f11f59a0b25957ccf7556d326420eecdbff27" },
    Build { os: "macos", arch: "x86_64", asset: "mac.x86_64", digest: "5320ea0021cb1c4c9fb3ddaac54bf2edb474e69fadd4a52c5f18c09dee433b0f" },
    Build { os: "linux", arch: "aarch64", asset: "lin.arm64", digest: "c8850802179184896d932f842a750828426dde24d19adf3a8202a7bcead142c4" },
    Build { os: "linux", arch: "x86_64", asset: "lin.x86_64", digest: "b8d7a315ff55f4458df4275c22d4bad247ed08281532e49f6364281874670e9d" },
];

pub struct Build {
    pub os: &'static str,
    pub arch: &'static str,
    pub asset: &'static str,
    pub digest: &'static str,
}

impl Build {
    pub fn url(&self, release: &str) -> String {
        format!("{DOWNLOADS}/v{release}/camoufox-{release}-{}.zip", self.asset)
    }

    fn wanted(&self, name: &str) -> bool {
        match self.os {
            "macos" => !name.starts_with("Camoufox.app/Contents/Resources/fonts/"),
            _ => match name.strip_prefix("fonts/").and_then(|rest| rest.split_once('/')) {
                Some((group, _)) => group.contains('L'),
                None => true,
            },
        }
    }
}

pub enum Step {
    Downloading { done: u64, total: Option<u64> },
    Checking,
}

pub struct Camoufox {
    pub app: PathBuf,
    pub program: PathBuf,
}

impl Camoufox {
    pub fn version(&self) -> Option<String> {
        let ini = if cfg!(target_os = "macos") { self.app.join("Contents/Resources/application.ini") } else { self.app.join("application.ini") };
        std::fs::read_to_string(ini).ok()?.lines().find_map(|line| line.strip_prefix("Version=")).map(str::to_owned)
    }

    pub fn engine(&self) -> Option<String> {
        self.version()?.split('-').next().map(str::to_owned)
    }
}

fn app(root: &Path) -> PathBuf {
    root.join(if cfg!(target_os = "macos") { "Camoufox.app" } else { "camoufox" })
}

pub fn find(root: &Path) -> Option<Camoufox> {
    let app = app(root);
    let program = if cfg!(target_os = "macos") { app.join("Contents/MacOS/camoufox") } else { app.join("camoufox-bin") };
    let found = Camoufox { app, program };
    (found.program.is_file() && found.version().as_deref() == Some(RELEASE)).then_some(found)
}

fn this_build() -> Result<&'static Build, String> {
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    BUILDS.iter().find(|b| b.os == os && b.arch == arch).ok_or_else(|| format!("Camoufox has no build for {os} on {arch}"))
}

pub async fn download(root: &Path, progress: &mut dyn FnMut(Step)) -> Result<Camoufox, String> {
    match tokio::time::timeout(DOWNLOAD_WAIT, fetch(root, progress)).await {
        Ok(result) => result.map_err(|e| format!("could not download the managed browser: {e}")),
        Err(_) => Err(format!("the managed browser did not finish downloading within {} minutes", DOWNLOAD_WAIT.as_secs() / 60)),
    }
}

async fn fetch(root: &Path, progress: &mut dyn FnMut(Step)) -> Result<Camoufox, String> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(root).map_err(|e| e.to_string())?;
    let _lock = crate::profile::lock(root, DOWNLOAD_WAIT).await?;
    if let Some(found) = find(root) {
        return Ok(found);
    }
    let build = this_build()?;
    let partial = root.join(".camoufox-partial");
    let _ = std::fs::remove_dir_all(&partial);
    let into = if cfg!(target_os = "macos") { partial.clone() } else { partial.join("camoufox") };
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&into).map_err(|e| e.to_string())?;
    let source = Source::Http { client: reqwest::Client::new(), url: build.url(RELEASE) };
    let fetched = unpack(&source, build, Some(&into), progress).await;
    progress(Step::Checking);
    let placed = match fetched {
        Ok(digest) if digest == build.digest => {
            let from = partial.join(app(root).file_name().expect("a file name"));
            let _ = std::fs::remove_dir_all(app(root));
            std::fs::rename(&from, app(root)).map_err(|e| format!("could not move the managed browser into {}: {e}", app(root).display()))
        }
        Ok(_) => Err(format!("the files fetched from Camoufox {RELEASE} ({}) don't match the checksum viahost carries for them", build.asset)),
        Err(e) => Err(e),
    };
    let _ = std::fs::remove_dir_all(&partial);
    placed?;
    for retired in RETIRED {
        let _ = std::fs::remove_dir_all(root.join(retired));
    }
    find(root).ok_or_else(|| "the unpacked managed browser has no program to start".into())
}

pub async fn wanted_digest(archive: &Path, build: &Build) -> Result<String, String> {
    unpack(&Source::File(archive.to_owned()), build, None, &mut |_| {}).await
}

enum Source {
    Http { client: reqwest::Client, url: String },
    File(PathBuf),
}

impl Source {
    async fn len(&self) -> Result<u64, String> {
        match self {
            Source::Http { client, url } => {
                let response = client.get(url).header("Range", "bytes=0-0").send().await.map_err(|e| e.to_string())?;
                if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
                    return Err(format!("the download server didn't answer a partial request ({})", response.status()));
                }
                let range = response.headers().get("content-range").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
                range.rsplit('/').next().and_then(|n| n.parse().ok()).ok_or_else(|| format!("the download server sent no archive size ({range})"))
            }
            Source::File(path) => std::fs::metadata(path).map(|m| m.len()).map_err(|e| e.to_string()),
        }
    }

    async fn stream(&self, start: u64, len: u64) -> Result<Chunks, String> {
        match self {
            Source::Http { client, url } => {
                let response = client.get(url).header("Range", format!("bytes={start}-{}", start + len - 1)).send().await.map_err(|e| e.to_string())?;
                if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
                    return Err(format!("the download server didn't answer a partial request ({})", response.status()));
                }
                Ok(Chunks { stream: Box::pin(response.bytes_stream()), buf: Vec::new(), at: 0 })
            }
            Source::File(path) => {
                let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
                std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(start)).map_err(|e| e.to_string())?;
                let mut buf = vec![0u8; len as usize];
                file.read_exact(&mut buf).map_err(|e| e.to_string())?;
                Ok(Chunks { stream: Box::pin(futures_util::stream::empty()), buf, at: 0 })
            }
        }
    }

    async fn read(&self, start: u64, len: u64) -> Result<Vec<u8>, String> {
        self.stream(start, len).await?.take(len as usize, &mut |_| {}).await
    }
}

type ByteStream = std::pin::Pin<Box<dyn futures_util::Stream<Item = reqwest::Result<bytes::Bytes>> + Send>>;

struct Chunks {
    stream: ByteStream,
    buf: Vec<u8>,
    at: usize,
}

impl Chunks {
    async fn take(&mut self, n: usize, progress: &mut dyn FnMut(u64)) -> Result<Vec<u8>, String> {
        while self.buf.len() - self.at < n {
            let chunk = self.stream.next().await.ok_or("the download ended early")?.map_err(|e| e.to_string())?;
            progress(chunk.len() as u64);
            self.buf.drain(..self.at);
            self.at = 0;
            self.buf.extend_from_slice(&chunk);
        }
        let out = self.buf[self.at..self.at + n].to_vec();
        self.at += n;
        Ok(out)
    }
}

struct Entry {
    name: String,
    method: u16,
    packed: u64,
    size: u64,
    offset: u64,
    mode: u32,
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("4 bytes"))
}

async fn entries(source: &Source) -> Result<(Vec<Entry>, u64), String> {
    let bad = |what: &str| format!("the archive's table of contents is damaged ({what})");
    let len = source.len().await?;
    let tail_start = len.saturating_sub(TAIL);
    let tail = source.read(tail_start, len - tail_start).await?;
    let end = (0..tail.len().saturating_sub(21)).rev().find(|&i| u32_at(&tail, i) == 0x0605_4b50).ok_or_else(|| bad("no end record"))?;
    let (count, size, offset) = (u16_at(&tail, end + 10), u32_at(&tail, end + 12), u32_at(&tail, end + 16));
    if count == u16::MAX || size == u32::MAX || offset == u32::MAX {
        return Err("the archive uses ZIP64, which viahost doesn't read".into());
    }
    let dir = source.read(u64::from(offset), u64::from(size)).await?;
    let mut out = Vec::with_capacity(usize::from(count));
    let mut at = 0;
    for _ in 0..count {
        if dir.len() < at + 46 || u32_at(&dir, at) != 0x0201_4b50 {
            return Err(bad("a missing entry"));
        }
        let (flags, method) = (u16_at(&dir, at + 8), u16_at(&dir, at + 10));
        let (name_len, extra_len, comment_len) = (usize::from(u16_at(&dir, at + 28)), usize::from(u16_at(&dir, at + 30)), usize::from(u16_at(&dir, at + 32)));
        let name = String::from_utf8(dir.get(at + 46..at + 46 + name_len).ok_or_else(|| bad("a short name"))?.to_vec()).map_err(|_| bad("a name that isn't UTF-8"))?;
        if flags & 1 != 0 {
            return Err(format!("{name} is encrypted"));
        }
        out.push(Entry { name, method, packed: u64::from(u32_at(&dir, at + 20)), size: u64::from(u32_at(&dir, at + 24)), offset: u64::from(u32_at(&dir, at + 42)), mode: u32_at(&dir, at + 38) >> 16 });
        at += 46 + name_len + extra_len + comment_len;
    }
    out.sort_by_key(|e| e.offset);
    Ok((out, u64::from(offset)))
}

fn safe(name: &str) -> Result<&Path, String> {
    let path = Path::new(name);
    if path.components().all(|c| matches!(c, Component::Normal(_))) { Ok(path) } else { Err(format!("{name} would land outside the browser's folder")) }
}

async fn unpack(source: &Source, build: &Build, into: Option<&Path>, progress: &mut dyn FnMut(Step)) -> Result<String, String> {
    let (all, directory) = entries(source).await?;
    let mut spans: Vec<(u64, u64, Vec<&Entry>)> = Vec::new();
    for (i, entry) in all.iter().enumerate() {
        if entry.name.ends_with('/') || !build.wanted(&entry.name) {
            continue;
        }
        let next = all.get(i + 1).map_or(directory, |e| e.offset);
        match spans.last_mut() {
            Some((_, end, members)) if entry.offset <= *end + MERGE_GAP => {
                *end = next;
                members.push(entry);
            }
            _ => spans.push((entry.offset, next, vec![entry])),
        }
    }
    let total: u64 = spans.iter().map(|(start, end, _)| end - start).sum();
    let mut done = 0u64;
    progress(Step::Downloading { done, total: Some(total) });
    let mut hasher = Sha256::new();
    for (start, end, members) in &spans {
        let mut chunks = source.stream(*start, end - start).await?;
        let mut at = *start;
        let mut tick = |n: u64| {
            done += n;
            progress(Step::Downloading { done, total: Some(total) });
        };
        for entry in members {
            chunks.take((entry.offset - at) as usize, &mut tick).await?;
            let header = chunks.take(30, &mut tick).await?;
            if u32_at(&header, 0) != 0x0403_4b50 {
                return Err(format!("{} has no file header where the table of contents says", entry.name));
            }
            let skip = usize::from(u16_at(&header, 26)) + usize::from(u16_at(&header, 28));
            chunks.take(skip, &mut tick).await?;
            let packed = chunks.take(entry.packed as usize, &mut tick).await?;
            at = entry.offset + 30 + skip as u64 + entry.packed;
            let contents = match entry.method {
                0 => packed,
                8 => {
                    let mut out = Vec::with_capacity(entry.size as usize);
                    flate2::read::DeflateDecoder::new(packed.as_slice()).read_to_end(&mut out).map_err(|e| format!("{} doesn't decompress: {e}", entry.name))?;
                    out
                }
                other => return Err(format!("{} uses compression method {other}, which viahost doesn't read", entry.name)),
            };
            if contents.len() as u64 != entry.size {
                return Err(format!("{} has the wrong size", entry.name));
            }
            if entry.mode & 0o170000 == 0o120000 {
                return Err(format!("{} is a symbolic link", entry.name));
            }
            hasher.update(entry.name.as_bytes());
            hasher.update([0]);
            hasher.update(entry.mode.to_le_bytes());
            hasher.update(entry.size.to_le_bytes());
            hasher.update(&contents);
            if let Some(into) = into {
                let path = into.join(safe(&entry.name)?);
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                std::fs::write(&path, &contents).map_err(|e| format!("could not write {}: {e}", path.display()))?;
                if entry.mode & 0o777 != 0 {
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(entry.mode & 0o755)).map_err(|e| e.to_string())?;
                }
            }
        }
    }
    Ok(crate::protocol::hex(&hasher.finalize()))
}
