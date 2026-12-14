use crate::{
    config::Settings,
    lang::{msg, tr},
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
    /// Unix time of the deployment, absent for releases of earlier CLIs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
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
    /// Healthy releases that can still be reactivated, most recent first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<Release>,
    /// Set by `down` until a release is started again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
}

impl State {
    // A state written by an earlier CLI only names these two releases.
    fn adopt_known_releases(&mut self) {
        for known in [self.previous.clone(), self.active.clone()]
            .into_iter()
            .flatten()
        {
            if self.history.iter().all(|r| r.id != known.id) {
                self.history.insert(0, known);
            }
        }
    }
    pub fn is_active(&self, r: &Release) -> bool {
        self.active.as_ref().is_some_and(|a| a.id == r.id)
    }
    pub fn is_previous(&self, r: &Release) -> bool {
        self.previous.as_ref().is_some_and(|p| p.id == r.id)
    }
    /// Resolves a release identifier or a commit prefix from the history.
    pub fn find(&self, wanted: &str) -> Result<&Release> {
        let by_id = self.history.iter().find(|r| r.id == wanted);
        let prefix = wanted.to_ascii_lowercase();
        let by_commit = || {
            (prefix.len() >= 4 && prefix.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| self.history.iter().find(|r| r.commit.starts_with(&prefix)))
                .flatten()
        };
        by_id.or_else(by_commit).with_context(|| {
            msg!(
                "unknown release: {wanted} (see depkit releases)",
                "version inconnue : {wanted} (consulter depkit releases)"
            )
        })
    }
}

/// Formats a Unix time as a UTC date and time.
pub fn utc(seconds: u64) -> String {
    let (days, rest) = (seconds / 86400, seconds % 86400);
    // Civil date from a day count, with years starting in March.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rest / 3600,
        rest % 3600 / 60
    )
}

pub struct Project {
    pub root: PathBuf,
    pub env: String,
    /// Name of the Compose project.
    pub name: String,
    pub dir: PathBuf,
    /// File that records which clone owns a Compose project chosen with `depkit env`.
    claim: Option<PathBuf>,
}

/// Settings of a clone, kept in its local Git configuration by `depkit env`.
pub const ENV_KEY: &str = "deploykit.env";
pub const PROJECT_KEY: &str = "deploykit.project";

pub fn setting(root: &Path, key: &str, dry_run: bool) -> Option<String> {
    let out = git(root, dry_run)
        .args(["config", "--local", "--get", key])
        .output()
        .ok()?;
    let value = String::from_utf8(out.stdout).ok()?;
    let value = value.trim_end_matches(['\n', '\r']);
    (out.status.success() && !value.is_empty()).then(|| value.to_owned())
}

/// Records a setting of the clone, or removes it when `value` is absent.
pub fn remember(root: &Path, key: &str, value: Option<&str>) -> Result<()> {
    let mut cmd = git(root, false);
    cmd.args(["config", "--local"]);
    match value {
        Some(value) => cmd.args([key, value]),
        None if setting(root, key, false).is_none() => return Ok(()),
        None => cmd.args(["--unset", key]),
    };
    run(cmd.stdout(std::process::Stdio::null())).context(tr(
        "the environment of a clone is kept in its Git configuration",
        "l’environnement d’un clone est conservé dans sa configuration Git",
    ))
}

pub fn env_name(name: &str) -> bool {
    name.len() <= 32
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The names that Docker Compose accepts for a project.
pub fn project_name(name: &str) -> bool {
    name.len() <= 63
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

pub fn private_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

pub fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let dir = path.parent().context(tr(
        "the state directory is missing",
        "dossier de l’état absent",
    ))?;
    let mut f = NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(f.as_file_mut(), value)?;
    f.write_all(b"\n")?;
    f.as_file().sync_all()?;
    f.persist(path)
        .with_context(|| msg!("writing {}", "écriture de {}", path.display()))?;
    Ok(())
}
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let reading = || msg!("reading {}", "lecture de {}", path.display());
    let f = File::open(path).with_context(reading)?;
    serde_json::from_reader(f).with_context(reading)
}

impl Project {
    /// `chosen` replaces the Compose project name derived from the clone.
    pub fn new(root: PathBuf, env: String, chosen: Option<String>) -> Result<Self> {
        let base = env::var_os("XDG_STATE_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|h| Path::new(&h).join(".local/state")))
            .context(tr(
                "state directory not found",
                "répertoire d’état introuvable",
            ))?;
        ensure!(
            base.is_absolute(),
            tr(
                "XDG_STATE_HOME must be absolute",
                "XDG_STATE_HOME doit être absolu"
            )
        );
        let mut project = Self::under(root, env, &base);
        if let Some(name) = chosen {
            ensure!(
                project_name(&name),
                msg!(
                    "invalid Compose project name: {name:?}",
                    "nom de projet Compose invalide : {name:?}"
                )
            );
            project.claim = Some(base.join("deploykit").join(".projects").join(&name));
            project.name = name;
            project.claim(false)?;
        }
        Ok(project)
    }
    /// The derived name of a project contains the path of its clone, so two
    /// clones never share it. A chosen name has no such protection: the first
    /// clone that deploys with it owns it while that clone exists.
    pub fn claim(&self, write: bool) -> Result<()> {
        let Some(file) = &self.claim else {
            return Ok(());
        };
        match fs::read(file) {
            Ok(owner) => {
                let owner = Path::new(std::ffi::OsStr::from_bytes(&owner));
                if owner == self.root {
                    return Ok(());
                }
                ensure!(
                    !owner.exists(),
                    msg!(
                        "the Compose project {} belongs to another clone: {}",
                        "le projet Compose {} appartient à un autre clone : {}",
                        self.name,
                        owner.display()
                    )
                );
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        if write {
            private_dir(file.parent().context("claim")?)?;
            fs::write(file, self.root.as_os_str().as_bytes())?;
        }
        Ok(())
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
            claim: None,
        }
    }
    /// Gives up the chosen Compose project name, so that another clone can take it.
    pub fn release(&self) -> Result<()> {
        let Some(file) = &self.claim else {
            return Ok(());
        };
        match fs::read(file) {
            Ok(owner) if owner == self.root.as_os_str().as_bytes() => Ok(fs::remove_file(file)?),
            Ok(_) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn load(&self) -> Result<State> {
        match File::open(self.dir.join("state.json")) {
            Ok(f) => {
                let mut state: State = serde_json::from_reader(f)
                    .context(tr("reading state.json", "lecture de state.json"))?;
                state.adopt_known_releases();
                Ok(state)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn save(&self, s: &State) -> Result<()> {
        write_json(&self.dir.join("state.json"), s)
    }
    /// The error of the last deployment or rollback, when it failed.
    pub fn failure(&self) -> Option<String> {
        fs::read_to_string(self.dir.join("failure.txt"))
            .ok()
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
    }
    /// Keeps the error of a deployment or of a rollback for `diagnose`, and
    /// forgets it after a success. The record is a help: it never fails.
    pub fn record_failure(&self, error: Option<&anyhow::Error>) {
        let file = self.dir.join("failure.txt");
        let _ = match error {
            Some(error) if self.dir.is_dir() => fs::write(file, format!("{error:#}\n")),
            _ => fs::remove_file(file),
        };
    }
    pub fn lock(&self) -> Result<File> {
        self.claim(true)?;
        private_dir(&self.dir)?;
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.dir.join("lock"))?;
        f.try_lock().with_context(|| {
            msg!(
                "the deployment lock of {} is held",
                "verrou de déploiement indisponible pour {}",
                self.name
            )
        })?;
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
                tr(
                    "cannot read the Git filters",
                    "lecture des filtres Git impossible"
                )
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
        fs::metadata(&source)
            .with_context(|| msg!("required local path: {rel}", "chemin local requis : {rel}"))?;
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
                    msg!(
                        "the parent of the local path is not a directory: {}",
                        "parent du chemin local incompatible : {}",
                        parent.display()
                    )
                ),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    fs::DirBuilder::new().mode(0o700).create(&parent)?
                }
                Err(e) => return Err(e.into()),
            }
        }
        symlink(source, dest.join(rel)).with_context(|| {
            msg!(
                "runtime_paths requires a distinct path that is not versioned: {rel}",
                "runtime_paths exige un chemin non versionné et distinct : {rel}"
            )
        })
    }
}
