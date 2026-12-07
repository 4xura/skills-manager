use anyhow::{Context, Result, bail, ensure};
use directories::{BaseDirs, ProjectDirs};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Roots {
    pub agents: PathBuf,
    pub claude: PathBuf,
    pub codex: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opencode: Option<PathBuf>,
}

impl Default for Roots {
    fn default() -> Self {
        let home = BaseDirs::new()
            .expect("A user home directory is required")
            .home_dir()
            .to_owned();
        Self {
            agents: anchor(home.join(".agents")),
            opencode: None,
            claude: std::env::var_os("CLAUDE_CONFIG_DIR")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".claude")),
            codex: std::env::var_os("CODEX_HOME")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".codex")),
        }
    }
}

impl Roots {
    pub fn resolved(mut self) -> Self {
        self.agents = anchor(self.agents);
        self.claude = anchor(self.claude);
        self.codex = anchor(self.codex);
        self.opencode = self.opencode.map(anchor);
        self
    }
    pub fn get(&self, key: &str) -> Result<&Path> {
        match key {
            "agents" => Ok(&self.agents),
            "claude" => Ok(&self.claude),
            "codex" => Ok(&self.codex),
            "opencode" => self
                .opencode
                .as_deref()
                .context("Missing recorded OpenCode directory"),
            _ => bail!("Unknown installation root {key}"),
        }
    }
    pub fn validate(&self) -> Result<()> {
        let paths: Vec<_> = [&self.agents, &self.claude, &self.codex]
            .into_iter()
            .chain(self.opencode.iter())
            .collect();
        for (i, path) in paths.iter().enumerate() {
            ensure!(
                path.is_absolute()
                    && path.parent().is_some()
                    && !path.components().any(|p| p == Component::ParentDir),
                "Choose an absolute profile directory: {}",
                path.display()
            );
            regular_chain(path)?;
            for other in &paths[..i] {
                disjoint(path, other)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Client {
    #[default]
    All,
    Codex,
    Claude,
    OpenCode,
}

impl Client {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All clients",
            Self::Codex => "Codex",
            Self::Claude => "Claude",
            Self::OpenCode => "OpenCode",
        }
    }
    pub fn uses_claude(self) -> bool {
        matches!(self, Self::All | Self::Claude)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Source {
    pub path: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub collections: Vec<PathBuf>,
    pub categories: crate::categories::Categories,
    pub opencode_config: PathBuf,
    pub sources: Vec<Source>,
    pub roots: Roots,
    pub client: Client,
    pub light: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let mut starts = Vec::new();
        if let Ok(p) = std::env::current_exe() {
            starts.push(p);
        }
        if let Ok(p) = std::env::current_dir() {
            starts.push(p);
        }
        let collection = starts
            .iter()
            .flat_map(|p| p.ancestors())
            .flat_map(|p| [p.to_path_buf(), p.join("skills")])
            .find(|p| p.join(".installer/manage.py").is_file());
        Self {
            collections: collection.into_iter().collect(),
            categories: Default::default(),
            opencode_config: default_opencode_config(),
            sources: Vec::new(),
            roots: Roots::default(),
            client: Client::All,
            light: false,
        }
    }
}

pub fn data_dir() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("SKILLS_MANAGER_HOME") {
        return Ok(std::path::absolute(p)?);
    }
    Ok(ProjectDirs::from("", "", "SkillsManager")
        .context("Cannot locate the app data directory")?
        .data_local_dir()
        .to_owned())
}

impl Settings {
    pub fn provider_roots(&self) -> Roots {
        let mut roots = self.roots.clone();
        roots.opencode = self.opencode_config.parent().map(|p| anchor(p.to_owned()));
        roots
    }
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join("settings.json");
        match fs::read(&path) {
            Ok(bytes) => {
                let mut raw: serde_json::Value = serde_json::from_slice(&bytes)
                    .with_context(|| format!("Cannot read {}", path.display()))?;
                if let Some(o) = raw.as_object_mut()
                    && !o.contains_key("collections")
                    && let Some(old) = o.remove("collection")
                {
                    o.insert(
                        "collections".into(),
                        serde_json::Value::Array(if old.is_null() { vec![] } else { vec![old] }),
                    );
                }
                let mut cfg: Self = serde_json::from_value(raw)?;
                cfg.normalize_collections();
                Ok(cfg)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn save(&self, dir: &Path) -> Result<()> {
        save_json(&dir.join("settings.json"), self)
    }
    pub fn normalize_collections(&mut self) {
        let mut seen = std::collections::BTreeSet::new();
        self.collections = self
            .collections
            .drain(..)
            .map(anchor)
            .filter(|p| seen.insert(comparison_path(p)))
            .collect();
    }
}

fn default_opencode_config() -> PathBuf {
    if let Some(file) = std::env::var_os("OPENCODE_CONFIG").filter(|p| !p.is_empty()) {
        return file.into();
    }
    let base = std::env::var_os("OPENCODE_CONFIG_DIR")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("XDG_CONFIG_HOME")
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| BaseDirs::new().unwrap().home_dir().join(".config"))
                .join("opencode")
        });
    let json = base.join("opencode.json");
    let jsonc = base.join("opencode.jsonc");
    if jsonc.is_file() || !json.is_file() {
        jsonc
    } else {
        json
    }
}

pub fn save_json(path: &Path, value: &impl Serialize) -> Result<()> {
    use std::io::Write;
    let dir = path.parent().context("Missing parent directory")?;
    regular_chain(dir)?;
    ensure!(!is_link(path)?, "Linked metadata at {}", path.display());
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut tmp, value)?;
    tmp.write_all(b"\n")?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

pub struct Lock(fs::File);

impl Lock {
    pub fn acquire(path: &Path, busy: &str) -> Result<Self> {
        ensure!(!is_link(path)?, "Linked lock file: {}", path.display());
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)?;
        fs2::FileExt::try_lock_exclusive(&file).context(busy.to_owned())?;
        Ok(Self(file))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        // Release the open-file-description lock before close, even if a
        // concurrently spawned child is still between fork and exec on Unix.
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

pub fn is_link(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                Ok(meta.file_attributes() & 0x400 != 0)
            }
            #[cfg(not(windows))]
            {
                Ok(meta.file_type().is_symlink())
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub fn regular_chain(path: &Path) -> Result<()> {
    for p in path.ancestors() {
        ensure!(
            !is_link(p)? && (!p.exists() || p.is_dir()),
            "Expected a regular directory at {}",
            p.display()
        );
    }
    Ok(())
}

pub fn disjoint(a: &Path, b: &Path) -> Result<()> {
    let a = comparison_path(a);
    let b = comparison_path(b);
    ensure!(
        !a.starts_with(&b) && !b.starts_with(&a),
        "Overlapping directories: {} and {}",
        a.display(),
        b.display()
    );
    Ok(())
}

// Resolve the explicitly selected root once. Descendants must still be regular
// directories, so a later link inside skills/ cannot redirect an operation.
pub fn anchor(path: PathBuf) -> PathBuf {
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return path;
    }
    for ancestor in path.ancestors() {
        if let Ok(existing) = dunce::canonicalize(ancestor) {
            let tail = path.strip_prefix(ancestor).unwrap();
            return if tail.as_os_str().is_empty() {
                existing
            } else {
                existing.join(tail)
            };
        }
    }
    path
}

fn comparison_path(path: &Path) -> PathBuf {
    let path = anchor(path.to_owned());
    #[cfg(windows)]
    return path.to_string_lossy().to_lowercase().into();
    #[cfg(not(windows))]
    path
}

pub fn relative(s: &str) -> Result<PathBuf> {
    let p = Path::new(s);
    ensure!(
        !s.is_empty()
            && !s.contains(['\\', ':', '<', '>', '"', '|'])
            && !s.chars().any(char::is_control)
            && s.split('/')
                .all(|c| !c.is_empty() && !c.ends_with(['.', ' ']) && !device_name(c))
            && p.components().all(|v| matches!(v, Component::Normal(_))),
        "Unsafe relative path: {s}"
    );
    Ok(p.into())
}

fn device_name(component: &str) -> bool {
    let name = component
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(name.as_str(), "con" | "nul" | "aux" | "prn")
        || (name.len() == 4
            && (name.starts_with("com") || name.starts_with("lpt"))
            && name.as_bytes()[3].is_ascii_digit())
}

pub fn slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && !matches!(
            s,
            "last-report" | "collection-last-report" | "skills-manager-provider-rules"
        )
        && !device_name(s)
}
