use reqwest::Url;

pub const TOKEN_BYTES: usize = 16;
pub const OPEN: &str = "open";
pub const OK: &str = "ok";
pub const ERROR: &str = "error: ";

#[derive(Debug, PartialEq)]
pub struct Request {
    pub port: u16,
    pub token: String,
    pub time_zone: String,
}

impl Request {
    pub fn line(&self) -> String {
        format!("{OPEN} {} {} {}\n", self.port, self.token, self.time_zone)
    }

    pub fn parse(args: &str) -> Result<Request, String> {
        let bad = || format!("not a link handed over by viahost's remote side: {args}");
        let mut parts = args.split(' ');
        let (Some(port), Some(token), Some(time_zone), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return Err(bad()) };
        let port: u16 = port.parse().ok().filter(|&p| p != 0).ok_or_else(bad)?;
        if token.len() != 2 * TOKEN_BYTES || !token.bytes().all(|b| b.is_ascii_hexdigit()) || !valid_time_zone(time_zone) {
            return Err(bad());
        }
        Ok(Request { port, token: token.to_owned(), time_zone: time_zone.to_owned() })
    }

    pub fn gate_url(&self) -> String {
        format!("http://127.0.0.1:{}/{}", self.port, self.token)
    }
}

pub fn valid_time_zone(name: &str) -> bool {
    name.len() <= 64 && name.split('/').all(|part| !part.is_empty() && part != "." && part != "..") && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_+-/".contains(&b))
}

fn loopback(url: &Url) -> bool {
    matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

pub fn check_url(url: &str) -> Result<Url, String> {
    let parsed = Url::parse(url.trim()).map_err(|e| format!("not a URL ({e}): {url}"))?;
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if loopback(&parsed) => Ok(parsed),
        "http" => Err(format!("{url} is plain http, which the machines it passes through can read and change; only https links open, and http only to this machine's own localhost")),
        other => Err(format!("only https links open, not {other}:")),
    }
}

pub fn random<const N: usize>() -> std::io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut bytes)?;
    Ok(bytes)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_opens_and_http_only_to_the_remotes_own_localhost() {
        for good in ["https://claude.ai/oauth/authorize?x=1", "http://localhost:4000/callback", "http://127.0.0.1/cb", "http://[::1]:9/cb"] {
            assert!(check_url(good).is_ok(), "{good}");
        }
        for bad in ["http://example.com/login", "http://localhost.example.com/", "file:///etc/passwd", "javascript:alert(1)", "chrome://settings", "not a url"] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_request_survives_its_own_line() {
        let request = Request { port: 4242, token: "ab".repeat(TOKEN_BYTES), time_zone: "Asia/Singapore".into() };
        let line = request.line();
        assert_eq!(Request::parse(line.trim_end().strip_prefix("open ").unwrap()), Ok(request));
        for bad in ["0 abab UTC", "1 zz UTC", "1 abab ../etc", "1 abab UTC extra"] {
            assert!(Request::parse(bad).is_err(), "{bad}");
        }
    }
}
