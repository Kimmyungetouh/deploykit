use crate::{
    config::Settings,
    lang::{msg, say, tr},
    process::{captured, command, output, run, run_within, text},
    state::{Project, read_json, write_json},
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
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
                say!(
                    "• Build the image with {builder} for {services}",
                    "• Construire l’image avec {builder} pour {services}"
                );
            } else {
                let action = match g.pull {
                    Pull::Never => tr(
                        "Use the local image (pull_policy=never)",
                        "Utiliser l’image locale (pull_policy=never)",
                    ),
                    Pull::Missing => tr(
                        "Pull the image if it is missing locally",
                        "Récupérer l’image si elle est absente localement",
                    ),
                    Pull::Always => tr(
                        "Always pull the image (pull_policy=always)",
                        "Toujours récupérer l’image (pull_policy=always)",
                    ),
                    Pull::Compose => tr(
                        "Pull the image according to the Compose policy",
                        "Récupérer l’image selon la politique Compose",
                    ),
                };
                say!("• {action} for {services}", "• {action} pour {services}");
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
            tr(
                "no service to start: set services in deploykit.toml",
                "aucun service à démarrer : renseigner services dans deploykit.toml"
            )
        );
        let mut needed = BTreeSet::new();
        let mut dependencies = BTreeSet::new();
        let mut todo: Vec<_> = start.iter().chain(&s.prepare).map(String::as_str).collect();
        while let Some(n) = todo.pop() {
            if !needed.insert(n) {
                continue;
            }
            let v = self.services.get(n).with_context(|| {
                msg!(
                    "service missing from the Compose file: {n}",
                    "service absent du Compose : {n}"
                )
            })?;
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
                        let dep = dep.as_str().context(tr(
                            "invalid Compose dependency name",
                            "nom de dépendance Compose invalide",
                        ))?;
                        todo.push(dep);
                        dependencies.insert(dep.to_owned());
                    }
                }
                Value::Null => (),
                _ => bail!(msg!(
                    "invalid Compose dependencies for {n}",
                    "dépendances Compose invalides pour {n}"
                )),
            }
        }
        for n in s.backup.first().into_iter().chain(s.migrate.first()) {
            ensure!(
                self.services.contains_key(n),
                msg!(
                    "one-off service missing from the Compose file: {n}",
                    "service ponctuel absent du Compose : {n}"
                )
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
                ensure!(
                    v.build.is_some(),
                    msg!("{n}: no image and no build", "{n} : aucune image ni build")
                );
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
                        msg!(
                            "the builds of {n} and {other} differ for the same image",
                            "les builds de {n} et {other} diffèrent pour une même image"
                        )
                    );
                } else {
                    group.builder = Some(n.clone());
                }
            }
        }
        Ok(groups.into_values().collect())
    }
}

/// Options of `docker compose config` that read the files as they are written.
const DISCOVERY: [&str; 5] = [
    "--no-interpolate",
    "--no-env-resolution",
    "--no-normalize",
    "--no-consistency",
    "--no-path-resolution",
];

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
        for f in self.cfg.compose() {
            c.arg("-f").arg(self.dir.join(f));
        }
        if let Some(path) = &self.overlay {
            c.arg("-f").arg(path);
        }
        c
    }
    /// Runs any Compose command with the files and the images of this release.
    pub fn passthrough(&self, args: &[String]) -> Result<()> {
        run(self.cmd(false).args(args))
    }
    /// Reads the services of Compose files whose variables and paths cannot
    /// be resolved yet. A refusal reports what Compose said.
    pub fn outline(&self) -> Result<Model> {
        let mut cmd = self.cmd(true);
        cmd.args(["config", "--format", "json"]).args(DISCOVERY);
        let model: Model = serde_json::from_str(&captured(&mut cmd)?)
            .ok()
            .context(tr("invalid Compose model", "modèle Compose invalide"))?;
        ensure!(
            !model.services.is_empty(),
            tr(
                "the Compose file declares no service",
                "Compose ne déclare aucun service"
            )
        );
        Ok(model)
    }
    /// What Compose says when it refuses the configuration of this host.
    pub fn config_error(&self) -> Option<String> {
        let out = self
            .cmd(false)
            .args(["config", "--quiet"])
            .stdin(Stdio::null())
            .output()
            .ok()?;
        (!out.status.success()).then(|| String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
    /// Builds the images of a release again, with the build file that its
    /// deployment wrote, and returns what the build printed when it fails.
    pub fn build_error(&self, build_file: &Path) -> Result<Option<String>> {
        let out = self
            .cmd(false)
            .env("BUILDKIT_PROGRESS", "plain")
            .arg("-f")
            .arg(build_file)
            .arg("build")
            .stdin(Stdio::null())
            .output()?;
        Ok((!out.status.success()).then(|| {
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
        }))
    }
    pub fn model(&self, discovery: bool, dry_run: bool) -> Result<Model> {
        let mut cmd = self.cmd(discovery);
        cmd.args(["config", "--format", "json"]);
        if discovery {
            cmd.args(DISCOVERY);
        }
        let m: Model = if dry_run {
            // Compose diagnostics can quote interpolated settings and invalid .env lines.
            let result = cmd.output().context(tr(
                "running docker compose config",
                "exécution de docker compose config",
            ))?;
            ensure!(
                result.status.success(),
                msg!(
                    "docker compose config failed ({})",
                    "docker compose config a échoué ({})",
                    result.status
                )
            );
            serde_json::from_slice(&result.stdout).map_err(|_| {
                anyhow::anyhow!(tr("invalid Compose model", "modèle Compose invalide"))
            })?
        } else {
            serde_json::from_slice(&output(&mut cmd)?)
                .context(tr("Compose model", "modèle Compose"))?
        };
        ensure!(
            !m.services.is_empty(),
            tr(
                "the Compose file declares no service",
                "Compose ne déclare aucun service"
            )
        );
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
            .context(tr("build", "construction"))?;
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
                    run(pull.arg(name))
                        .with_context(|| msg!("pulling {}", "récupération de {}", g.source))?;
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
    pub fn hook(&self, slug: &str, args: &[String]) -> Result<()> {
        let mut c = self.cmd(false);
        c.args(["run", "--rm", "--no-deps", "-T", "--pull", "never"]);
        let Some(limit) = self.cfg.task_timeout_seconds else {
            return run(c.args(args));
        };
        // A known container name lets the timeout end the task on the engine.
        let name = format!("{}-{slug}-{}", self.project.name, std::process::id());
        c.args(["--name", &name]).args(args);
        let stop = || {
            let _ = command(self.dir, "docker")
                .args(["rm", "-f", &name])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        };
        ensure!(
            run_within(&mut c, Duration::from_secs(limit.into()), stop)?,
            msg!(
                "time limit of {limit} s exceeded (task_timeout_seconds)",
                "délai de {limit} s dépassé (task_timeout_seconds)"
            )
        );
        Ok(())
    }
    /// Local references `deploykit/<project>:<release>-<n>` and their release.
    pub fn release_tags(project: &Project) -> Result<Vec<(String, String)>> {
        let repository = format!("deploykit/{}", project.name);
        let listed = text(command(&project.root, "docker").args([
            "image",
            "ls",
            "--filter",
            &format!("reference={repository}:*"),
            "--format",
            "{{.Repository}}:{{.Tag}}",
        ]))?;
        Ok(listed
            .lines()
            .filter_map(|reference| {
                let tag = reference.strip_prefix(&repository)?.strip_prefix(':')?;
                let (release, index) = tag.rsplit_once('-')?;
                (!index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()))
                    .then(|| (reference.to_owned(), release.to_owned()))
            })
            .collect())
    }
}
fn image_id(dir: &Path, image: &str) -> Result<String> {
    text(command(dir, "docker").args(["image", "inspect", "--format", "{{.Id}}", image]))
        .with_context(|| msg!("local image {image}", "image locale {image}"))
}
pub fn read_pins(dir: &Path) -> Result<BTreeMap<String, String>> {
    let pins: BTreeMap<String, String> = read_json(&dir.join("pins.json"))?;
    ensure!(
        !pins.is_empty(),
        tr("no image recorded", "aucune image enregistrée")
    );
    ensure!(
        pins.iter()
            .all(|(tag, digest)| !tag.is_empty() && !digest.is_empty()),
        tr(
            "invalid recorded image reference",
            "référence d’image enregistrée invalide"
        )
    );
    Ok(pins)
}

pub fn verify_pins(dir: &Path, pins: &BTreeMap<String, String>) -> Result<()> {
    for (tag, digest) in pins {
        ensure!(
            image_id(dir, tag)? == *digest,
            msg!(
                "the recorded image has changed: {tag}",
                "image précédente modifiée : {tag}"
            )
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
