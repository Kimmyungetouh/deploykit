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
                .map(|s| format!(" à l’octet {}", s.start))
                .unwrap_or_default();
            return anyhow::anyhow!("{NAME} : TOML invalide{offset}");
        }
        if let Some(json) = error.downcast_ref::<serde_json::Error>()
            && !json.is_io()
        {
            let context = error
                .chain()
                .nth(1)
                .map_or_else(|| "données JSON".into(), |_| error.to_string());
            return anyhow::anyhow!(
                "{context} : JSON invalide (ligne {}, colonne {})",
                json.line(),
                json.column()
            );
        }
    }
    error
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub version: u32,
    pub compose_files: Vec<String>,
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
}

fn wait_default() -> u32 {
    180
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 1,
            compose_files: Vec::new(),
            env_files: Vec::new(),
            runtime_paths: Vec::new(),
            services: Vec::new(),
            prepare: Vec::new(),
            backup: Vec::new(),
            migrate: Vec::new(),
            wait_seconds: wait_default(),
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
            "version de configuration inconnue : {}",
            self.version
        );
        ensure!(
            !self.compose_files.is_empty(),
            "compose_files doit contenir au moins un fichier"
        );
        for p in self
            .compose_files
            .iter()
            .chain(&self.env_files)
            .chain(&self.runtime_paths)
        {
            ensure!(local_path(p), "chemin relatif au dépôt attendu : {p:?}");
        }
        for n in self
            .services
            .iter()
            .chain(&self.prepare)
            .chain(self.backup.first())
            .chain(self.migrate.first())
        {
            ensure!(service_name(n), "nom de service invalide : {n:?}");
        }
        ensure!(
            (1..=86400).contains(&self.wait_seconds),
            "wait_seconds doit être compris entre 1 et 86400"
        );
        Ok(())
    }
    pub fn load(dir: &Path) -> Result<Self> {
        let raw = fs::read_to_string(dir.join(NAME)).with_context(|| {
            format!("lecture de {NAME} (versionner la configuration avant le déploiement)")
        })?;
        let cfg: Self = toml::from_str(&raw).context(NAME)?;
        cfg.validate()?;
        Ok(cfg)
    }
}
