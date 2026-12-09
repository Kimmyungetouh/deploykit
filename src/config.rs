use crate::lang::{msg, tr};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

pub const NAME: &str = "deploykit.toml";

// TOML and JSON deserializers can include the supplied value in type errors.
// The outer context identifies the input file without quoting its contents.
pub fn deployment_error(error: anyhow::Error, dry_run: bool) -> anyhow::Error {
    if dry_run {
        if let Some(toml) = error.downcast_ref::<toml::de::Error>() {
            let offset = toml
                .span()
                .map(|s| msg!(" at byte {}", " à l’octet {}", s.start))
                .unwrap_or_default();
            return anyhow::anyhow!(msg!(
                "{NAME}: invalid TOML{offset}",
                "{NAME} : TOML invalide{offset}"
            ));
        }
        if let Some(json) = error.downcast_ref::<serde_json::Error>()
            && !json.is_io()
        {
            let context = error.chain().nth(1).map_or_else(
                || tr("JSON data", "données JSON").into(),
                |_| error.to_string(),
            );
            return anyhow::anyhow!(msg!(
                "{context}: invalid JSON (line {}, column {})",
                "{context} : JSON invalide (ligne {}, colonne {})",
                json.line(),
                json.column()
            ));
        }
    }
    error
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub version: u32,
    pub compose_files: Vec<String>,
    /// Files added after `compose_files` on a Linux host, for example a
    /// host network that Docker Desktop does not provide.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compose_files_linux: Vec<String>,
    /// Files added after `compose_files` on a macOS host.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compose_files_macos: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runtime_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prepare: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub backup: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub migrate: Vec<String>,
    #[serde(default = "wait_default")]
    pub wait_seconds: u32,
    /// Maximum duration of each one-off task. Unlimited when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_timeout_seconds: Option<u32>,
}

fn wait_default() -> u32 {
    180
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 1,
            compose_files: Vec::new(),
            compose_files_linux: Vec::new(),
            compose_files_macos: Vec::new(),
            env_files: Vec::new(),
            runtime_paths: Vec::new(),
            services: Vec::new(),
            prepare: Vec::new(),
            backup: Vec::new(),
            migrate: Vec::new(),
            wait_seconds: wait_default(),
            task_timeout_seconds: None,
        }
    }
}

pub fn local_path(path: &str) -> bool {
    !path.contains(['\0', '\n', '\r'])
        && path.split('/').next() != Some(".git")
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

pub fn service_name(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

impl Settings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.version == 1,
            msg!(
                "unknown configuration version: {}",
                "version de configuration inconnue : {}",
                self.version
            )
        );
        ensure!(
            !self.compose_files.is_empty(),
            tr(
                "compose_files must contain at least one file",
                "compose_files doit contenir au moins un fichier"
            )
        );
        for p in self
            .compose_files
            .iter()
            .chain(&self.compose_files_linux)
            .chain(&self.compose_files_macos)
            .chain(&self.env_files)
            .chain(&self.runtime_paths)
        {
            ensure!(
                local_path(p),
                msg!(
                    "expected a path relative to the repository: {p:?}",
                    "chemin relatif au dépôt attendu : {p:?}"
                )
            );
        }
        for n in self
            .services
            .iter()
            .chain(&self.prepare)
            .chain(self.backup.first())
            .chain(self.migrate.first())
        {
            ensure!(
                service_name(n),
                msg!(
                    "invalid service name: {n:?}",
                    "nom de service invalide : {n:?}"
                )
            );
        }
        ensure!(
            (1..=86400).contains(&self.wait_seconds),
            tr(
                "wait_seconds must be between 1 and 86400",
                "wait_seconds doit être compris entre 1 et 86400"
            )
        );
        ensure!(
            self.task_timeout_seconds
                .is_none_or(|limit| (1..=86400).contains(&limit)),
            tr(
                "task_timeout_seconds must be between 1 and 86400",
                "task_timeout_seconds doit être compris entre 1 et 86400"
            )
        );
        Ok(())
    }
    /// The Compose files of this host, in merge order.
    pub fn compose(&self) -> impl Iterator<Item = &String> {
        let host = match std::env::consts::OS {
            "linux" => self.compose_files_linux.as_slice(),
            "macos" => self.compose_files_macos.as_slice(),
            _ => &[],
        };
        self.compose_files.iter().chain(host)
    }
    pub fn load(dir: &Path) -> Result<Self> {
        let raw = fs::read_to_string(dir.join(NAME)).with_context(|| {
            msg!(
                "reading {NAME} (run depkit init to create the configuration)",
                "lecture de {NAME} (lancer depkit init pour créer la configuration)"
            )
        })?;
        let cfg: Self = toml::from_str(&raw).context(NAME)?;
        cfg.validate()?;
        Ok(cfg)
    }
}
