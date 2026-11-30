use std::os::unix::process::CommandExt;
use std::process::Stdio;
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::camoufox;
use crate::installed;
use crate::launch::{self, Family, Launch};
use crate::persona::{self, Host, Persona};
use crate::profile;
use crate::protocol::Request;
use crate::store::Store;

const LOCK_WAIT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct Remote {
    pub host: String,
    pub ssh: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Window {
    Managed,
    Installed,
}

pub struct Opener {
    store: Store,
    remote: Remote,
    window: Window,
}

struct Browser {
    name: String,
    profile: String,
    command: Vec<String>,
    family: Family,
    managed: Option<(std::path::PathBuf, String)>,
}

fn home() -> std::path::PathBuf {
    std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_else(|| "/".into())
}

impl Opener {
    pub fn new(store: Store, remote: Remote, window: Window) -> Opener {
        Opener { store, remote, window }
    }

    pub async fn serve(&self, args: &str) -> Result<(), String> {
        let request = Request::parse(args)?;
        let browser = match self.window {
            Window::Managed => {
                let found = camoufox::find(&self.store.dir).ok_or_else(|| format!("{}'s managed browser isn't downloaded or is out of date; download it with `{}`", self.store.app, self.store.setup_command))?;
                let engine = found.engine().ok_or_else(|| format!("the managed browser doesn't report its version; download it again with `{}`", self.store.setup_command))?;
                Browser { name: "managed browser".into(), profile: "managed".into(), command: vec![found.program.display().to_string()], family: Family::Firefox, managed: Some((found.app, engine)) }
            }
            Window::Installed => {
                let app = installed::default().map_err(|e| format!("{e}; {}", self.store.managed_hint))?;
                Browser { name: app.name, profile: installed_profile(&app.path), command: app.command, family: app.family, managed: None }
            }
        };
        self.launch(&browser, &request).await
    }

    pub fn window_open(&self) -> Result<bool, String> {
        let (family, name) = match self.window {
            Window::Managed => (Family::Firefox, "managed".to_owned()),
            Window::Installed => {
                let app = installed::default()?;
                (app.family, installed_profile(&app.path))
            }
        };
        let profile = profile::dir(&self.store.ensure_dir()?, &name, &self.remote.host)?;
        profile::running(&launch::marker(family, &profile))
    }
}

fn installed_profile(app: &std::path::Path) -> String {
    let id: String = Sha256::digest(app.as_os_str().as_encoded_bytes()).iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("browser-{id}")
}

impl Opener {
    async fn launch(&self, browser: &Browser, request: &Request) -> Result<(), String> {
        let host = &self.remote.host;
        let root = self.store.ensure_dir()?;
        let profile = profile::dir(&root, &browser.profile, host)?;
        let _lock = profile::lock(&profile, LOCK_WAIT).await?;
        profile::join(&profile, host)?;
        let running = profile::running(&launch::marker(browser.family, &profile))?;
        let port = profile::proxy(&profile, &self.remote.ssh, host, running).await?;
        let launch = match (self.window, &browser.managed) {
            (Window::Managed, Some((app, engine))) => Launch::managed(app, &profile, port, &self.persona(&profile, port, running, engine, &request.time_zone).await?, &home())
                .map_err(|e| format!("{e}; download it again with `{}`", self.store.setup_command))?,
            _ => Launch::installed(browser.family, &profile, port),
        };
        let stamp = launch.stamp();
        if running {
            if std::fs::read_to_string(profile.join(profile::LAUNCH)).ok().as_deref() != Some(stamp.as_str()) {
                return Err(format!("the {} window open for {host} was started with other settings: quit it, then open the link again", browser.name));
            }
        } else {
            launch.prepare(&profile)?;
            std::fs::write(profile.join(profile::LAUNCH), &stamp).map_err(|e| format!("could not save the browser's settings: {e}"))?;
        }
        let mut child = std::process::Command::new(&browser.command[0])
            .args(&browser.command[1..])
            .args(&launch.args)
            .args(["--new-window", request.gate_url().as_str()])
            .envs(launch.env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|e| format!("could not start {}: {e}", browser.command[0]))?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }

    async fn persona(&self, profile: &std::path::Path, port: u16, running: bool, engine: &str, time_zone: &str) -> Result<Persona, String> {
        let host = Host::detect();
        let stored = Persona::load(profile).filter(|p| p.fits(&host));
        if running && let Some(persona) = stored {
            return Ok(persona);
        }
        let mut persona = match stored {
            Some(persona) => persona,
            None => Persona::create(&host, engine)?,
        };
        if persona.engine() != engine {
            persona.set_engine(&host, engine);
        }
        match persona::locate(port).await {
            Ok(exit) => {
                let moved = persona.exit().is_none_or(|known| known.ip != exit.ip || known.country != exit.country || known.time_zone != exit.time_zone);
                if moved {
                    persona.place_at(Some(exit), time_zone);
                }
            }
            Err(_) if persona.exit().is_some() => {}
            Err(_) => persona.place_at(None, time_zone),
        }
        persona.save(profile)?;
        Ok(persona)
    }
}
