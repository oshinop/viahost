use std::fs::File;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use nix::errno::Errno;
use nix::fcntl::{Flock, FlockArg};
use nix::sys::signal::{Signal, kill, killpg};
use nix::unistd::Pid;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::launch::{self, Family};

const PROXY_START: Duration = Duration::from_secs(15);
const PROXY_CHECK: Duration = Duration::from_secs(1);
const PORT_TRIES: usize = 16;
const PROXY_PORT: &str = "viahost-proxy-port";
const PROXY_PID: &str = "viahost-proxy-pid";
const SESSIONS: &str = "viahost-sessions";
const LOCK: &str = "viahost-lock";
pub const LAUNCH: &str = "viahost-launch";

static JOINED: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());

pub fn dir(root: &Path, product_id: &str, host: &str) -> Result<PathBuf, String> {
    let host: String = Sha256::digest(host.as_bytes()).iter().take(6).map(|b| format!("{b:02x}")).collect();
    let dir = root.join(format!("{product_id}-{host}"));
    let fail = |e: std::io::Error| format!("could not make {}: {e}", dir.display());
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).map_err(fail)?;
    dir.canonicalize().map_err(fail)
}

fn lock_file(dir: &Path) -> std::io::Result<File> {
    File::options().create(true).truncate(false).write(true).open(dir.join(LOCK))
}

pub async fn lock(dir: &Path, wait: Duration) -> Result<Flock<File>, String> {
    let fail = |e: std::io::Error| format!("could not lock {}: {e}", dir.display());
    let mut file = lock_file(dir).map_err(fail)?;
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            Ok(lock) => return Ok(lock),
            Err((back, Errno::EWOULDBLOCK)) if tokio::time::Instant::now() < deadline => {
                file = back;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err((_, Errno::EWOULDBLOCK)) => return Err(format!("another session held {} for over {}s", dir.display(), wait.as_secs())),
            Err((_, e)) => return Err(fail(e.into())),
        }
    }
}

pub fn join(profile: &Path, host: &str) -> Result<(), String> {
    let mut joined = JOINED.lock().unwrap();
    if joined.iter().any(|(p, _)| p == profile) {
        return Ok(());
    }
    let fail = |e: std::io::Error| format!("could not record this session in {}: {e}", profile.display());
    let dir = profile.join(SESSIONS);
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).map_err(fail)?;
    std::fs::write(dir.join(std::process::id().to_string()), "").map_err(fail)?;
    joined.push((profile.to_owned(), host.to_owned()));
    Ok(())
}

fn alive(pid: i32) -> bool {
    matches!(kill(Pid::from_raw(pid), None), Ok(()) | Err(Errno::EPERM))
}

pub fn release() {
    for (profile, host) in JOINED.lock().unwrap().drain(..) {
        let Ok(_lock) = lock_file(&profile).and_then(|f| Flock::lock(f, FlockArg::LockExclusive).map_err(|(_, e)| e.into())) else { continue };
        let dir = profile.join(SESSIONS);
        let _ = std::fs::remove_file(dir.join(std::process::id().to_string()));
        let mut others = false;
        for pid in std::fs::read_dir(&dir).into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok()) {
            if alive(pid) {
                others = true;
            } else {
                let _ = std::fs::remove_file(dir.join(pid.to_string()));
            }
        }
        if !others {
            quit_browser(&profile);
            let pid = proxy_pid(&profile, &host);
            let _ = std::fs::remove_file(profile.join(PROXY_PID));
            if let Some(pid) = pid {
                let _ = killpg(Pid::from_raw(pid), Signal::SIGTERM);
            }
        }
    }
}

fn quit_browser(profile: &Path) {
    let markers = [launch::marker(Family::Firefox, profile), launch::marker(Family::Chromium, profile)];
    let Ok(out) = std::process::Command::new("ps").args(["-ax", "-ww", "-o", "pid=,command="]).output() else { return };
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Some((pid, command)) = line.trim_start().split_once(' ') else { continue };
        if markers.iter().any(|marker| command.contains(marker.as_str()))
            && let Ok(pid) = pid.parse::<i32>()
        {
            let _ = kill(Pid::from_raw(pid), Signal::SIGTERM);
        }
    }
}

pub fn running(marker: &str) -> Result<bool, String> {
    let out = std::process::Command::new("ps").args(["-ax", "-ww", "-o", "command="]).output().map_err(|e| format!("could not list this machine's processes: {e}"))?;
    Ok(String::from_utf8_lossy(&out.stdout).lines().any(|line| line.contains(marker)))
}

fn saved<T: std::str::FromStr>(profile: &Path, name: &str) -> Option<T> {
    std::fs::read_to_string(profile.join(name)).ok()?.trim().parse().ok()
}

async fn socks_ready(port: u16) -> bool {
    let attempt = async {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        stream.write_all(&[5, 1, 0]).await.ok()?;
        let mut reply = [0u8; 2];
        stream.read_exact(&mut reply).await.ok()?;
        (reply == [5, 0]).then_some(())
    };
    tokio::time::timeout(PROXY_CHECK, attempt).await.ok().flatten().is_some()
}

fn fresh_port(profile: &Path) -> Result<u16, String> {
    let dirs = profile.parent().and_then(|dir| std::fs::read_dir(dir).ok());
    let others: Vec<u16> = dirs.into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p != profile).filter_map(|p| saved(&p, PROXY_PORT)).collect();
    for _ in 0..PORT_TRIES {
        let port = std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr()).map(|a| a.port()).map_err(|e| format!("no free local port for the browser's proxy: {e}"))?;
        if !others.contains(&port) {
            return Ok(port);
        }
    }
    Err("no free local port for the browser's proxy that no other remote machine's browser uses".into())
}

fn proxy_pid(profile: &Path, host: &str) -> Option<i32> {
    let (pid, port) = (saved::<i32>(profile, PROXY_PID)?, saved::<u16>(profile, PROXY_PORT)?);
    let out = std::process::Command::new("ps").args(["-ww", "-p", &pid.to_string(), "-o", "command="]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).trim_end().ends_with(&format!(" -D 127.0.0.1:{port} {host}")).then_some(pid)
}

pub async fn proxy(profile: &Path, ssh: &[String], host: &str, browser_running: bool) -> Result<u16, String> {
    let saved_port = saved::<u16>(profile, PROXY_PORT);
    if let Some(port) = saved_port
        && proxy_pid(profile, host).is_some()
        && socks_ready(port).await
    {
        return Ok(port);
    }
    let port = match saved_port {
        Some(port) if browser_running => port,
        _ => fresh_port(profile)?,
    };
    std::fs::write(profile.join(PROXY_PORT), port.to_string()).map_err(|e| format!("could not save the proxy port: {e}"))?;
    let mut argv = vec![ssh[0].clone()];
    argv.extend(["-o", "ControlPath=none", "-o", "ExitOnForwardFailure=yes", "-o", "BatchMode=yes", "-N", "-T"].map(str::to_owned));
    argv.extend(ssh[1..].iter().cloned());
    argv.extend(["-D".to_owned(), format!("127.0.0.1:{port}"), host.to_owned()]);
    let mut child = tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("could not start ssh for the browser's proxy: {e}"))?;
    let pid = child.id().unwrap_or(0);
    let deadline = tokio::time::Instant::now() + PROXY_START;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            let mut err = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = stderr.read_to_string(&mut err).await;
            }
            return Err(format!("ssh could not open the browser's proxy to {host} on local port {port} ({status}): {}", err.trim()));
        }
        if socks_ready(port).await {
            std::fs::write(profile.join(PROXY_PID), pid.to_string()).map_err(|e| format!("could not save the proxy's process id: {e}"))?;
            return Ok(port);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let _ = child.kill().await;
    Err(format!("the browser's proxy to {host} did not start within {}s", PROXY_START.as_secs()))
}
