use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use viahost::camoufox::{BUILDS, RELEASE};

#[tokio::main]
async fn main() -> Result<(), String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let release = std::env::args().nth(1).unwrap_or_else(|| RELEASE.to_owned());
    let client = reqwest::Client::builder().user_agent("viahost-pin").build().map_err(|e| e.to_string())?;
    let api = format!("https://api.github.com/repos/daijro/camoufox/releases/tags/v{release}");
    let listing: serde_json::Value = client.get(&api).send().await.map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
    let dir = std::env::temp_dir().join(format!("viahost-pin-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for build in &BUILDS {
        let url = build.url(&release);
        let name = url.rsplit('/').next().expect("a file name");
        let published = listing["assets"].as_array().into_iter().flatten().find(|a| a["name"] == name).and_then(|a| a["digest"].as_str()).and_then(|d| d.strip_prefix("sha256:")).ok_or_else(|| format!("GitHub publishes no digest for {name}"))?;
        let path = dir.join(name);
        let mut out = tokio::fs::File::create(&path).await.map_err(|e| e.to_string())?;
        let mut hasher = Sha256::new();
        let mut stream = client.get(&url).send().await.and_then(reqwest::Response::error_for_status).map_err(|e| e.to_string())?.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| e.to_string())?;
            hasher.update(&chunk);
            out.write_all(&chunk).await.map_err(|e| e.to_string())?;
        }
        out.flush().await.map_err(|e| e.to_string())?;
        let whole = viahost::protocol::hex(&hasher.finalize());
        if whole != published {
            return Err(format!("{name} is {whole}, but GitHub publishes {published}"));
        }
        let wanted = viahost::camoufox::wanted_digest(&path, build).await?;
        let _ = std::fs::remove_file(&path);
        println!("    Build {{ os: \"{}\", arch: \"{}\", asset: \"{}\", digest: \"{wanted}\" }},", build.os, build.arch, build.asset);
    }
    let _ = std::fs::remove_dir(&dir);
    Ok(())
}
