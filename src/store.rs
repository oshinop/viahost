use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Store {
    pub app: String,
    pub dir: PathBuf,
    pub setup_command: String,
    pub managed_hint: String,
}

impl Store {
    pub(crate) fn ensure_dir(&self) -> Result<PathBuf, String> {
        let fail = |e: std::io::Error| format!("could not make {}: {e}", self.dir.display());
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.dir).map_err(fail)?;
        self.dir.canonicalize().map_err(fail)
    }
}
