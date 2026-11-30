use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use viahost::camoufox::{RELEASE, Step};
use viahost::protocol::{ERROR, OK, OPEN};
use viahost::{Opener, Remote, Store, Window};

const MB: u64 = 1_000_000;

fn show(step: Step, shown: &mut Option<String>) {
    let line = match step {
        Step::Downloading { done, total: Some(total) } => format!("Downloading the managed browser (Camoufox {RELEASE}): {} of {} MB", done / MB, total.div_ceil(MB)),
        Step::Downloading { done, total: None } => format!("Downloading the managed browser (Camoufox {RELEASE}): {} MB", done / MB),
        Step::Checking => "Checking and unpacking the download".to_owned(),
    };
    if shown.as_ref() == Some(&line) {
        return;
    }
    let mut err = std::io::stderr();
    let _ = write!(err, "\r\x1b[K{line}");
    let _ = err.flush();
    *shown = Some(line);
}

const USAGE: &str = "viahost: open a remote machine's links in a local browser window that goes online through that machine.

On this machine:
  viahost setup                                  download the managed browser (Camoufox, about {size})
  viahost serve --host HOST --socket PATH        open the links HOST sends over PATH, which you
                                                 forward to HOST (ssh -R)
                [--ssh 'ssh -F config']          the ssh command that reaches HOST (default: ssh)
                [--installed-browser]            open them in a separate profile of your default browser

On the remote machine:
  viahost remote-open [--socket PATH] [URL]      hand URL to this machine's viahost serve, or open a start page
  (or install it as xdg-open or viahost-open, with VIAHOST_SOCKET set, and point BROWSER at it)

Options: --dir DIR keeps the managed browser and the profiles in DIR.";

const SOCKET_ENV: &str = "VIAHOST_SOCKET";
const REQUEST_LIMIT: u64 = 64 * 1024;

const DOWNLOAD_SIZE: &str = if cfg!(target_os = "macos") { "160 MB" } else { "540 MB" };

fn store(dir: Option<PathBuf>) -> Store {
    Store {
        app: "viahost".into(),
        dir: dir.unwrap_or_else(viahost::default_dir),
        setup_command: "viahost setup".into(),
        managed_hint: "serve without --installed-browser to use the managed browser".into(),
    }
}

struct Args {
    dir: Option<PathBuf>,
    host: Option<String>,
    socket: Option<PathBuf>,
    ssh: Option<String>,
    installed_browser: bool,
    rest: Vec<String>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut parsed = Args { dir: None, host: None, socket: None, ssh: None, installed_browser: false, rest: Vec::new() };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().cloned().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--dir" => parsed.dir = Some(value("--dir")?.into()),
            "--host" => parsed.host = Some(value("--host")?),
            "--socket" => parsed.socket = Some(value("--socket")?.into()),
            "--ssh" => parsed.ssh = Some(value("--ssh")?),
            "--installed-browser" => parsed.installed_browser = true,
            _ => parsed.rest.push(arg.clone()),
        }
    }
    Ok(parsed)
}

async fn serve(args: Args) -> Result<i32, String> {
    let host = args.host.ok_or("serve needs --host")?;
    let socket = args.socket.ok_or("serve needs --socket")?;
    let ssh: Vec<String> = args.ssh.as_deref().unwrap_or("ssh").split_whitespace().map(str::to_owned).collect();
    let store = store(args.dir);
    let window = if args.installed_browser { Window::Installed } else { Window::Managed };
    if window == Window::Managed && viahost::camoufox::find(&store.dir).is_none() {
        return Err("viahost's managed browser isn't downloaded or is out of date; run `viahost setup`, or serve with --installed-browser".into());
    }
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).map_err(|e| format!("could not listen on {}: {e}", socket.display()))?;
    let opener = Arc::new(Opener::new(store, Remote { host: host.clone(), ssh }, window));
    eprintln!("viahost: opening {host}'s links; forward {} to {host} and keep this running", socket.display());
    let stop = tokio::signal::ctrl_c();
    tokio::pin!(stop);
    loop {
        tokio::select! {
            _ = &mut stop => break,
            accepted = listener.accept() => {
                let Ok((conn, _)) = accepted else { continue };
                let opener = opener.clone();
                tokio::spawn(async move {
                    let (read, mut write) = conn.into_split();
                    let mut read = BufReader::new(read);
                    let mut line = String::new();
                    if (&mut read).take(REQUEST_LIMIT).read_line(&mut line).await.is_err() {
                        return;
                    }
                    let reply = match line.trim_end_matches('\n').split_once(' ') {
                        Some((OPEN, args)) => opener.serve(args).await,
                        _ => Err(format!("unknown request: {}", line.trim_end())),
                    };
                    let reply = match reply {
                        Ok(()) => format!("{OK}\n").into_bytes(),
                        Err(e) => {
                            eprintln!("viahost: {e}");
                            format!("{ERROR}{e}\n").into_bytes()
                        }
                    };
                    let _ = write.write_all(&reply).await;
                    let _ = write.shutdown().await;
                });
            }
        }
    }
    let _ = std::fs::remove_file(&socket);
    viahost::release();
    Ok(0)
}

async fn run(argv: Vec<String>) -> Result<i32, String> {
    let invoked = std::path::Path::new(&argv[0]).file_name().and_then(|n| n.to_str()).unwrap_or("viahost").to_owned();
    let (command, rest) = if matches!(invoked.as_str(), "viahost-open" | "xdg-open") { ("remote-open".to_owned(), &argv[1..]) } else { (argv.get(1).cloned().unwrap_or_default(), argv.get(2..).unwrap_or_default()) };
    let args = parse(rest)?;
    match command.as_str() {
        "setup" => {
            let store = store(args.dir);
            let mut shown = None;
            let found = viahost::camoufox::download(&store.dir, &mut |step| show(step, &mut shown)).await;
            eprint!("\r\x1b[K");
            let found = found?;
            println!("The managed browser (Camoufox {}) is ready.", found.version().unwrap_or_default());
            Ok(0)
        }
        "serve" => serve(args).await,
        "remote-open" => {
            let socket = args.socket.or_else(|| std::env::var_os(SOCKET_ENV).map(PathBuf::from)).ok_or(format!("remote-open needs --socket or {SOCKET_ENV}"))?;
            let url = match args.rest.as_slice() {
                [] => None,
                [url] => Some(url.as_str()),
                _ => return Err("remote-open takes at most one URL".into()),
            };
            Ok(viahost::gate::open(&socket, url, "viahost").await)
        }
        "" | "help" | "--help" | "-h" => {
            println!("{}", USAGE.replace("{size}", DOWNLOAD_SIZE));
            Ok(0)
        }
        other => Err(format!("unknown command {other}; see viahost help")),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let code = match run(std::env::args().collect()).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("viahost: {e}");
            2
        }
    };
    std::process::exit(code);
}
