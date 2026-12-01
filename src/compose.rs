use crate::{
    config::Settings,
    process::{command, output, run, text},
    state::{Project, read_json, write_json},
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Service {
    pub image: String,
    pub build: Option<Value>,
    pub profiles: Vec<String>,
    pub pull_policy: String,
    pub depends_on: Value,
}
impl Service {
    pub fn build_context(&self) -> Option<&str> {
        let spec = self.build.as_ref()?;
        spec.as_str().or_else(|| spec.get("context")?.as_str())
    }
}
#[derive(Deserialize)]
pub struct Model {
    pub services: BTreeMap<String, Service>,
}
pub struct Plan {
    pub start: Vec<String>,
    pub dependencies: BTreeSet<String>,
    groups: Vec<Group>,
}
struct Group {
    source: String,
    builder: Option<String>,
    members: Vec<String>,
    pull: Pull,
}

enum Pull {
    Never,
    Missing,
    Always,
    Compose,
}

impl Plan {
    pub fn preview_images(&self) {
        for g in &self.groups {
            let services = g.members.join(", ");
            if let Some(builder) = &g.builder {
                println!("• Construire l’image avec {builder} pour {services}");
            } else {
                let action = match g.pull {
                    Pull::Never => "Utiliser l’image locale (pull_policy=never)",
                    Pull::Missing => "Récupérer l’image si elle est absente localement",
                    Pull::Always => "Toujours récupérer l’image (pull_policy=always)",
                    Pull::Compose => "Récupérer l’image selon la politique Compose",
                };
                println!("• {action} pour {services}");
            }
        }
    }
}

impl Model {
    pub fn plan(&self, s: &Settings) -> Result<Plan> {
        let start = if s.services.is_empty() {
            self.services
                .iter()
                .filter(|(n, v)| {
                    let is_task = |h: &[String]| h.len() == 1 && h[0].as_str() == n.as_str();
                    v.profiles.is_empty() && !is_task(&s.migrate) && !is_task(&s.backup)
                })
                .map(|(n, _)| n.clone())
                .collect()
        } else {
            s.services.clone()
        };
        ensure!(
            !start.is_empty(),
            "aucun service à démarrer : renseigner services dans deploykit.toml"
        );
        let mut needed = BTreeSet::new();
        let mut dependencies = BTreeSet::new();
        let mut todo: Vec<_> = start.iter().chain(&s.prepare).map(String::as_str).collect();
        while let Some(n) = todo.pop() {
            if !needed.insert(n) {
                continue;
            }
            let v = self
                .services
                .get(n)
                .with_context(|| format!("service absent du Compose : {n}"))?;
            match &v.depends_on {
                Value::Object(deps) => {
                    for (dep, options) in deps {
                        if self.services.contains_key(dep)
                            || options.get("required").and_then(Value::as_bool) != Some(false)
                        {
                            todo.push(dep);
                            dependencies.insert(dep.clone());
                        }
                    }
                }
                Value::Array(deps) => {
                    for dep in deps {
                        let dep = dep.as_str().context("nom de dépendance Compose invalide")?;
                        todo.push(dep);
                        dependencies.insert(dep.to_owned());
                    }
                }
                Value::Null => (),
                _ => bail!("dépendances Compose invalides pour {n}"),
            }
        }
        for n in s.backup.first().into_iter().chain(s.migrate.first()) {
            ensure!(
                self.services.contains_key(n),
                "service ponctuel absent du Compose : {n}"
            );
            needed.insert(n);
        }
        let groups = self.image_groups(needed)?;
        Ok(Plan {
            start,
            dependencies,
            groups,
        })
    }

    // A service without a build can share the image of a different service.
    // Pin the whole group, including a builder outside the selected profile.
    fn image_groups(&self, names: BTreeSet<&str>) -> Result<Vec<Group>> {
        let mut groups: BTreeMap<String, Group> = BTreeMap::new();
        for n in names {
            let v = &self.services[n];
            let key = if v.image.is_empty() {
                ensure!(v.build.is_some(), "{n} : aucune image ni build");
                format!("@{n}")
            } else {
                v.image.clone()
            };
            let group = groups.entry(key).or_insert_with(|| Group {
                source: v.image.clone(),
                builder: None,
                members: vec![],
                pull: match v.pull_policy.as_str() {
                    "never" => Pull::Never,
                    "" | "missing" | "if_not_present" => Pull::Missing,
                    "always" => Pull::Always,
                    _ => Pull::Compose,
                },
            });
            group.members.push(n.to_owned());
            if v.image.is_empty() {
                group.builder = Some(n.to_owned());
            }
        }
        for (n, svc) in &self.services {
            if svc.build.is_none() {
                continue;
            }
            if let Some(group) = groups.get_mut(&svc.image) {
                if let Some(other) = &group.builder {
                    ensure!(
                        svc.build == self.services[other].build,
                        "les builds de {n} et {other} diffèrent pour une même image"
                    );
                } else {
                    group.builder = Some(n.clone());
                }
            }
        }
        Ok(groups.into_values().collect())
    }
}

pub struct Compose<'a> {
    pub dir: &'a Path,
    project: &'a Project,
    cfg: &'a Settings,
    sha: &'a str,
    pub overlay: Option<PathBuf>,
}
impl<'a> Compose<'a> {
    pub fn new(dir: &'a Path, p: &'a Project, cfg: &'a Settings, sha: &'a str) -> Self {
        Self {
            dir,
            project: p,
            cfg,
            sha,
            overlay: None,
        }
    }
    fn cmd(&self, discovery: bool) -> Command {
        let mut c = command(self.dir, "docker");
        c.env("DEPLOYKIT_ENV", &self.project.env)
            .env("DEPLOYKIT_REVISION", self.sha)
            .env("COMPOSE_PROJECT_NAME", &self.project.name);
        c.args(["compose", "-p", &self.project.name, "--profile", "*"]);
        if !discovery {
            for f in &self.cfg.env_files {
                c.arg("--env-file").arg(self.dir.join(f));
            }
        }
        for f in &self.cfg.compose_files {
            c.arg("-f").arg(self.dir.join(f));
        }
        if let Some(path) = &self.overlay {
            c.arg("-f").arg(path);
        }
        c
    }
    pub fn model(&self, discovery: bool, dry_run: bool) -> Result<Model> {
        let mut cmd = self.cmd(discovery);
        cmd.args(["config", "--format", "json"]);
        if discovery {
            cmd.args([
                "--no-interpolate",
                "--no-env-resolution",
                "--no-normalize",
                "--no-consistency",
                "--no-path-resolution",
            ]);
        }
        let m: Model = if dry_run {
            // Compose diagnostics can quote interpolated settings and invalid .env lines.
            let result = cmd.output().context("exécution de docker compose config")?;
            ensure!(
                result.status.success(),
                "docker compose config a échoué ({})",
                result.status
            );
            serde_json::from_slice(&result.stdout)
                .map_err(|_| anyhow::anyhow!("modèle Compose invalide"))?
        } else {
            serde_json::from_slice(&output(&mut cmd)?).context("modèle Compose")?
        };
        ensure!(!m.services.is_empty(), "Compose ne déclare aucun service");
        Ok(m)
    }

    pub fn freeze(&mut self, plan: &Plan, id: &str, dir: &Path) -> Result<()> {
        let mut draft = BTreeMap::new();
        let mut final_images = BTreeMap::new();
        let mut builders = vec![];
        let mut tags = Vec::new();
        for (i, g) in plan.groups.iter().enumerate() {
            let tag = format!("deploykit/{}:{id}-{}", self.project.name, i + 1);
            let spec = json!({"image":tag,"pull_policy":"never"});
            for member in &g.members {
                final_images.insert(member, spec.clone());
                if g.builder.is_some() {
                    draft.insert(member, spec.clone());
                }
            }
            if let Some(builder) = &g.builder {
                draft.insert(builder, spec);
                builders.push(builder);
            }
            tags.push(tag);
        }
        if !builders.is_empty() {
            let file = dir.join("build.compose.json");
            write_json(&file, &json!({"services":draft}))?;
            run(self
                .cmd(false)
                .arg("-f")
                .arg(file)
                .arg("build")
                .args(builders))
            .context("construction")?;
        }
        let mut pins = BTreeMap::new();
        for (g, tag) in plan.groups.iter().zip(tags) {
            let digest = if g.builder.is_some() {
                image_id(self.dir, &tag)?
            } else {
                let name = &g.members[0];
                if !matches!(g.pull, Pull::Never) {
                    let mut pull = self.cmd(false);
                    pull.arg("pull");
                    if matches!(g.pull, Pull::Missing) {
                        pull.args(["--policy", "missing"]);
                    }
                    run(pull.arg(name)).with_context(|| format!("récupération de {}", g.source))?;
                }
                let digest = image_id(self.dir, &g.source)?;
                run(command(self.dir, "docker").args(["image", "tag", &digest, &tag]))?;
                digest
            };
            pins.insert(tag, digest);
        }
        write_json(&dir.join("pins.json"), &pins)?;
        let frozen = dir.join("images.compose.json");
        write_json(&frozen, &json!({"services":final_images}))?;
        self.overlay = Some(frozen);
        Ok(())
    }

    pub fn up(&self, services: &[String], switch: bool) -> Result<()> {
        let mut c = self.cmd(false);
        c.args([
            "up",
            "-d",
            "--no-build",
            "--pull",
            "never",
            "--wait",
            "--wait-timeout",
        ])
        .arg(self.cfg.wait_seconds.to_string());
        if switch {
            c.arg("--remove-orphans");
        }
        run(c.args(services))
    }
    pub fn hook(&self, args: &[String]) -> Result<()> {
        run(self
            .cmd(false)
            .args(["run", "--rm", "--no-deps", "-T", "--pull", "never"])
            .args(args))
    }
}
fn image_id(dir: &Path, image: &str) -> Result<String> {
    text(command(dir, "docker").args(["image", "inspect", "--format", "{{.Id}}", image]))
        .with_context(|| format!("image locale {image}"))
}
pub fn read_pins(dir: &Path) -> Result<BTreeMap<String, String>> {
    let pins: BTreeMap<String, String> = read_json(&dir.join("pins.json"))?;
    ensure!(!pins.is_empty(), "aucune image enregistrée");
    ensure!(
        pins.iter()
            .all(|(tag, digest)| !tag.is_empty() && !digest.is_empty()),
        "référence d’image enregistrée invalide"
    );
    Ok(pins)
}

pub fn verify_pins(dir: &Path, pins: &BTreeMap<String, String>) -> Result<()> {
    for (tag, digest) in pins {
        ensure!(
            image_id(dir, tag)? == *digest,
            "image précédente modifiée : {tag}"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_plan_includes_hooks_and_dependencies_and_groups_a_shared_build() -> Result<()> {
        let model: Model = serde_json::from_value(json!({"services":{
            "web":{"image":"app:latest","build":{"context":"."},"depends_on":{"db":{"required":true}}},
            "worker":{"image":"app:latest"},"db":{"image":"postgres:16"},
            "migrate":{"image":"app:latest","profiles":["tools"]},"debug":{"image":"debug","profiles":["debug"]}
        }}))?;
        let mut cfg = Settings {
            migrate: vec!["migrate".into()],
            ..Default::default()
        };
        let plan = model.plan(&cfg)?;
        assert_eq!(plan.start, ["db", "web", "worker"]);
        assert_eq!(plan.groups.len(), 2);
        let app = plan
            .groups
            .iter()
            .find(|group| group.builder.as_deref() == Some("web"))
            .unwrap();
        assert_eq!(app.members, ["migrate", "web", "worker"]);
        cfg.migrate = vec!["missing".into()];
        assert!(model.plan(&cfg).is_err());
        Ok(())
    }
}
