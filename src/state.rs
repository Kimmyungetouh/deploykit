use crate::{
    config::Settings,
    process::{git, run},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, OpenOptionsExt, symlink},
    },
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Release {
    pub id: String,
    pub commit: String,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Attempt {
    pub target: Release,
    pub phase: String,
}
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct State {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<Release>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<Release>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt: Option<Attempt>,
}

pub struct Project {
    pub root: PathBuf,
    pub env: String,
    pub name: String,
    pub dir: PathBuf,
}

pub fn private_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

pub fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let dir = path.parent().context("dossier de l’état absent")?;
    let mut f = NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(f.as_file_mut(), value)?;
    f.write_all(b"\n")?;
    f.as_file().sync_all()?;
    f.persist(path)
        .with_context(|| format!("écriture de {}", path.display()))?;
    Ok(())
}
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let f = File::open(path).with_context(|| format!("lecture de {}", path.display()))?;
    serde_json::from_reader(f).with_context(|| format!("lecture de {}", path.display()))
}

impl Project {
    pub fn new(root: PathBuf, env: String) -> Result<Self> {
        let base = env::var_os("XDG_STATE_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|h| Path::new(&h).join(".local/state")))
            .context("répertoire d’état introuvable")?;
        ensure!(base.is_absolute(), "XDG_STATE_HOME doit être absolu");
        Ok(Self::under(root, env, &base))
    }
    // This exact slug and the first six SHA-256 bytes identify existing Compose
    // projects and their locks, even after upgrading the CLI.
    pub fn under(root: PathBuf, env: String, base: &Path) -> Self {
        let basename = root.file_name().unwrap_or_default().to_string_lossy();
        let lower: String = basename
            .chars()
            .filter_map(|c| c.to_lowercase().next())
            .collect();
        let mut slug = lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        if slug.is_empty() {
            slug.push_str("app");
        }
        slug.truncate(35);
        let hash = Sha256::digest(root.as_os_str().as_bytes());
        let name = format!(
            "{slug}-{env}-{}",
            hash[..6]
                .iter()
                .map(|v| format!("{v:02x}"))
                .collect::<String>()
        );
        let dir = base.join("deploykit").join(&name);
        Self {
            root,
            env,
            name,
            dir,
        }
    }
    pub fn load(&self) -> Result<State> {
        match File::open(self.dir.join("state.json")) {
            Ok(f) => Ok(serde_json::from_reader(f).context("lecture de state.json")?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn save(&self, s: &State) -> Result<()> {
        write_json(&self.dir.join("state.json"), s)
    }
    pub fn lock(&self) -> Result<File> {
        private_dir(&self.dir)?;
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.dir.join("lock"))?;
        f.try_lock()
            .with_context(|| format!("verrou de déploiement indisponible pour {}", self.name))?;
        Ok(f)
    }
    pub fn snapshot(&self, commit: &str, base: &Path, dry_run: bool) -> Result<PathBuf> {
        let src = base.join("src");
        private_dir(&src)?;
        let tmp = tempfile::tempdir_in(base)?;
        let index = tmp.path().join("index");
        let mut options = Vec::new();
        if dry_run {
            for setting in [
                "core.hooksPath=/dev/null",
                "core.fsmonitor=false",
                "core.splitIndex=false",
            ] {
                options.extend(["-c".to_owned(), setting.to_owned()]);
            }
            // Keep the stored blobs for externally filtered files (e.g. Git LFS pointers).
            let filters = git(&self.root, true)
                .args([
                    "config",
                    "--null",
                    "--name-only",
                    "--get-regexp",
                    r"^filter\..*\.(smudge|process)$",
                    ".",
                ])
                .output()?;
            ensure!(
                filters.status.success() || filters.status.code() == Some(1),
                "lecture des filtres Git impossible"
            );
            let names = String::from_utf8(filters.stdout)?;
            let drivers: BTreeSet<_> = names
                .split_terminator('\0')
                .filter_map(|key| key.rsplit_once('.').map(|(driver, _)| driver))
                .collect();
            for driver in drivers {
                for setting in ["process=", "smudge=", "required=false"] {
                    options.extend(["-c".to_owned(), format!("{driver}.{setting}")]);
                }
            }
        }
        let snapshot_git = || {
            let mut cmd = git(&self.root, dry_run);
            cmd.env("GIT_INDEX_FILE", &index).args(&options);
            cmd
        };
        run(snapshot_git().args(["read-tree", commit]))?;
        let mut prefix = OsString::from("--prefix=");
        prefix.push(&src);
        prefix.push("/");
        run(snapshot_git().args(["checkout-index", "--all"]).arg(prefix))?;
        Ok(src)
    }
    pub fn runtime(&self, src: &Path, cfg: &Settings) -> Result<()> {
        for rel in &cfg.runtime_paths {
            self.link(src, rel)?;
        }
        for rel in cfg
            .env_files
            .iter()
            .map(String::as_str)
            .chain(self.root.join(".env").exists().then_some(".env"))
        {
            match fs::symlink_metadata(src.join(rel)) {
                Ok(_) => (),
                Err(e) if e.kind() == io::ErrorKind::NotFound => self.link(src, rel)?,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
    fn link(&self, dest: &Path, rel: &str) -> Result<()> {
        let source = self.root.join(rel);
        fs::metadata(&source).with_context(|| format!("chemin local requis : {rel}"))?;
        let mut parent = dest.to_path_buf();
        let mut parts = rel.split('/').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                break;
            }
            parent.push(part);
            match fs::symlink_metadata(&parent) {
                Ok(info) => ensure!(
                    info.is_dir(),
                    "parent du chemin local incompatible : {}",
                    parent.display()
                ),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    fs::DirBuilder::new().mode(0o700).create(&parent)?
                }
                Err(e) => return Err(e.into()),
            }
        }
        symlink(source, dest.join(rel)).with_context(|| {
            format!("runtime_paths exige un chemin non versionné et distinct : {rel}")
        })
    }
}
