use std::path::Path;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UnixStream};

use crate::protocol::{ERROR, OK, Request, TOKEN_BYTES, check_url, hex, random, valid_time_zone};

const WAIT: Duration = Duration::from_secs(30);
const REQUEST_READ: Duration = Duration::from_secs(10);
const HEAD_LIMIT: usize = 16 * 1024;

pub async fn open(socket: &Path, url: Option<&str>, app: &str) -> i32 {
    match hand(socket, url).await {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{app}: {e}");
            1
        }
    }
}

async fn hand(socket: &Path, url: Option<&str>) -> Result<(), String> {
    let page = match url {
        Some(url) => {
            let url = check_url(url)?;
            format!("HTTP/1.1 302 Found\r\nLocation: {url}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        }
        None => start_page(),
    };
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(|e| format!("could not get ready to hand the link over: {e}"))?;
    let port = listener.local_addr().map_err(|e| format!("could not get ready to hand the link over: {e}"))?.port();
    let token = hex(&random::<TOKEN_BYTES>().map_err(|e| format!("could not get ready to hand the link over: {e}"))?);
    let conn = UnixStream::connect(socket).await.map_err(|_| "the link to the local machine is gone".to_owned())?;
    let (read, mut write) = conn.into_split();
    let mut read = BufReader::new(read);
    let mut answer = String::new();
    let request = Request { port, token: token.clone(), time_zone: time_zone() };
    let asked = write.write_all(request.line().as_bytes()).await.is_ok() && read.read_line(&mut answer).await.is_ok();
    match answer.trim_end_matches('\n') {
        OK if asked => {}
        other => return Err(other.strip_prefix(ERROR).unwrap_or("the local machine did not answer").to_owned()),
    }
    match tokio::time::timeout(WAIT, hand_over(listener, &token, &page)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(format!("could not hand the link over: {e}")),
        Err(_) => Err(format!("the browser on the local machine did not come through this machine within {}s, so it was not given the link", WAIT.as_secs())),
    }
}

fn start_page() -> String {
    let host = nix::unistd::gethostname().ok().and_then(|h| h.into_string().ok()).unwrap_or_else(|| "the remote machine".into());
    let host = host.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let body = format!("<!doctype html><meta charset=\"utf-8\"><title>{host}</title><p>This window goes online through {host}.</p>");
    format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

fn time_zone() -> String {
    let set = std::env::var("TZ").ok().map(|tz| tz.trim_start_matches(':').to_owned());
    let linked = std::fs::read_link("/etc/localtime").ok().and_then(|p| Some(p.to_str()?.split_once("zoneinfo/")?.1.to_owned()));
    let written = std::fs::read_to_string("/etc/timezone").ok().map(|s| s.trim().to_owned());
    [set, linked, written].into_iter().flatten().find(|tz| valid_time_zone(tz)).unwrap_or_else(|| "UTC".into())
}

async fn hand_over(listener: TcpListener, token: &str, page: &str) -> std::io::Result<()> {
    let expected = format!("GET /{token} ");
    let (done, mut finished) = tokio::sync::mpsc::channel::<()>(1);
    loop {
        tokio::select! {
            _ = finished.recv() => return Ok(()),
            accepted = listener.accept() => {
                let (conn, _) = accepted?;
                let (expected, page, done) = (expected.clone(), page.to_owned(), done.clone());
                tokio::spawn(async move {
                    if answer(conn, &expected, &page).await {
                        let _ = done.send(()).await;
                    }
                });
            }
        }
    }
}

async fn answer(mut conn: TcpStream, expected: &str, redirect: &str) -> bool {
    let Ok(Ok(head)) = tokio::time::timeout(REQUEST_READ, read_head(&mut conn)).await else { return false };
    let ours = head.starts_with(expected.as_bytes());
    let reply = if ours { redirect } else { "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n" };
    let sent = conn.write_all(reply.as_bytes()).await.is_ok() && conn.shutdown().await.is_ok();
    ours && sent
}

async fn read_head(conn: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut head = Vec::new();
    let mut chunk = [0u8; 4096];
    while head.len() < HEAD_LIMIT && !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = conn.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&chunk[..n]);
    }
    Ok(head)
}
