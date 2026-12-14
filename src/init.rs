mod assist;
mod scaffold;
use crate::{
    cli::{ask, confirm, interactive},
    compose::Compose,
    config::{self, Settings, local_path},
    detect,
    lang::{self, msg, say, tr},
    state::Project,
};
use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
};

type Files = BTreeMap<String, String>;

// The French form of each help text is in the table of `cli.rs`.
#[derive(Args, Default)]
pub struct Options {
    /// Apply the given or detected choices without asking questions.
    #[arg(long)]
    yes: bool,
    /// Let an AI tool write the missing deployment files: claude, codex or ollama (default: DEPLOYKIT_AI, then the first one installed).
    #[arg(long, value_name = "TOOL", num_args = 0..=1, default_missing_value = "auto")]
    ai: Option<String>,
    /// Existing Compose file, repeatable in merge order.
    #[arg(long = "compose", value_name = "FILE")]
    compose_files: Vec<String>,
    /// Compose interpolation file, repeatable.
    #[arg(long = "env-file")]
    env_files: Vec<String>,
    /// Local file or directory shared with the releases, repeatable.
    #[arg(long = "runtime-path")]
    paths: Vec<String>,
    /// Service to start, repeatable.
    #[arg(long = "service")]
    services: Vec<String>,
    /// Dockerfile whose build context is the root of the repository.
    #[arg(long)]
    dockerfile: Option<String>,
    /// Existing image used to generate a Compose file.
    #[arg(long)]
    image: Option<String>,
    /// Attach the Dockerfile to a service of an existing Compose file.
    #[arg(long)]
    build_service: Option<String>,
    /// TCP port of the container (default: EXPOSE, then the framework).
    #[arg(long)]
    port: Option<u16>,
    /// Generate a PostgreSQL service and its volume.
    #[arg(long)]
    postgres: bool,
    /// Generate a Caddy proxy that serves this domain name over HTTPS.
    #[arg(long, value_name = "DOMAIN")]
    domain: Option<String>,
    /// Generate the worker with this command as a JSON array.
    #[arg(long)]
    worker_command: Option<String>,
    /// Generate a migration task with this command as a JSON array.
    #[arg(long)]
    migration_command: Option<String>,
    /// Existing migration service.
    #[arg(long)]
    migrate_service: Option<String>,
    /// Existing backup service.
    #[arg(long)]
    backup_service: Option<String>,
}

fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub fn initialize(root: &Path, env: &str, mut o: Options, dry_run: bool) -> Result<()> {
    // With an AI tool, an existing configuration is reviewed, not created.
    let configured = exists(&root.join(config::NAME))?;
    ensure!(
        !configured || o.ai.is_some(),
        msg!(
            "{} already exists (depkit init --ai asks an AI tool to review it)",
            "{} existe déjà (depkit init --ai demande à un outil d’IA de le relire)",
            config::NAME
        )
    );
    let has_terminal = interactive();
    ensure!(
        dry_run || o.yes || has_terminal,
        tr(
            "give --yes to initialize without a terminal",
            "pour initialiser sans terminal, fournir --yes"
        )
    );
    if dry_run {
        say!(
            "Simulated initialization.",
            "Simulation de l’initialisation."
        );
        o.yes |= !has_terminal;
    }
    if o.ai.is_some() {
        return assist::initialize(root, env, &o, configured, dry_run);
    }
    let framework = detect::framework(root);
    say!(
        "Detected application: {framework}",
        "Application détectée : {framework}"
    );
    let mut cfg = Settings {
        compose_files: std::mem::take(&mut o.compose_files),
        env_files: std::mem::take(&mut o.env_files),
        runtime_paths: std::mem::take(&mut o.paths),
        services: std::mem::take(&mut o.services),
        ..Default::default()
    };
    let mut files = Files::new();
    if cfg.compose_files.is_empty() {
        cfg.compose_files = choose_compose(root, o.yes)?;
    }
    if cfg.compose_files.is_empty() {
        scaffold::generate(root, framework, &mut o, &mut cfg, &mut files, dry_run)?;
    } else {
        adopt(root, env, &mut o, &mut cfg, &mut files, dry_run)?;
    }
    cfg.migrate = o.migrate_service.into_iter().collect();
    cfg.backup = o.backup_service.into_iter().collect();
    cfg.validate()?;
    let mut outputs: Vec<_> = files.into_iter().collect();
    outputs.push((config::NAME.into(), toml::to_string_pretty(&cfg)?));
    for (name, _) in &outputs {
        ensure!(
            !exists(&root.join(name))?,
            msg!("{name} already exists", "{name} existe déjà")
        );
        say!("To create: {name}", "À créer : {name}");
    }
    if dry_run {
        return Ok(());
    }
    write_new(root, outputs, o.yes)
}

fn choose_compose(root: &Path, yes: bool) -> Result<Vec<String>> {
    let candidates = detect::compose_files(root);
    let first = match candidates.as_slice() {
        [] => return Ok(vec![]),
        [one] => one.clone(),
        many if yes => bail!(msg!(
            "several Compose files found ({}): choose one with --compose",
            "plusieurs fichiers Compose trouvés ({}) : choisir avec --compose",
            many.join(", ")
        )),
        many => ask(
            &msg!("Main file ({})", "Fichier principal ({})", many.join(", ")),
            &many[0],
        )?,
    };
    ensure!(
        local_path(&first),
        tr(
            "invalid Compose file path",
            "chemin de fichier Compose invalide"
        )
    );
    let mut out = vec![first.clone()];
    for ext in ["override.yaml", "override.yml"] {
        let f = Path::new(&first).with_extension(ext);
        if root.join(&f).is_file() {
            out.push(f.to_string_lossy().into_owned());
            break;
        }
    }
    Ok(out)
}
fn optional_choice(label: &str, default: Option<&str>) -> Result<Option<String>> {
    let s = ask(
        &msg!("{label} (hyphen to skip)", "{label} (tiret pour ignorer)"),
        default.unwrap_or("-"),
    )?;
    Ok((s != "-").then_some(s))
}

fn adopt(
    root: &Path,
    env: &str,
    o: &mut Options,
    cfg: &mut Settings,
    writes: &mut Files,
    dry_run: bool,
) -> Result<()> {
    ensure!(
        o.image.is_none()
            && o.port.is_none()
            && !o.postgres
            && o.domain.is_none()
            && o.worker_command.is_none()
            && o.migration_command.is_none(),
        tr(
            "the generation options apply to a new Compose file",
            "les options de génération s’appliquent à un nouveau Compose"
        )
    );
    cfg.validate()?;
    for f in &cfg.compose_files {
        ensure!(
            root.join(f).is_file(),
            msg!(
                "Compose file not found: {f}",
                "fichier Compose introuvable : {f}"
            )
        );
    }
    say!(
        "Existing Compose file: {}",
        "Compose existant : {}",
        cfg.compose_files.join(", ")
    );
    let p = Project::new(root.to_owned(), env.into(), None)?;
    let model = Compose::new(root, &p, cfg, "").model(true, dry_run)?;
    let compose_dir = Path::new(&cfg.compose_files[0])
        .parent()
        .unwrap_or(Path::new(""));
    for (name, svc) in &model.services {
        if let Some(ctx) = svc.build_context() {
            println!(
                "  {name} ({})",
                detect::framework(&root.join(compose_dir).join(ctx))
            );
        } else {
            println!("  {name}");
        }
    }
    if o.migrate_service.is_none() && model.services.contains_key("migrate") {
        o.migrate_service = Some("migrate".into());
    }
    let dockerfile = o.dockerfile.clone().or_else(|| detect::dockerfile(root));
    if !o.yes {
        o.migrate_service = optional_choice(
            tr("Migration service", "Service de migration"),
            o.migrate_service.as_deref(),
        )?;
        o.backup_service = optional_choice(
            tr("Backup service", "Service de sauvegarde"),
            o.backup_service.as_deref(),
        )?;
        if let Some(file) = &dockerfile
            && o.build_service.is_none()
            && model.services.values().all(|v| v.build.is_none())
        {
            let suggested = ["web", "app"]
                .into_iter()
                .find(|n| model.services.contains_key(*n));
            o.build_service = optional_choice(
                &msg!(
                    "Service to build with {file}",
                    "Service à construire avec {file}"
                ),
                suggested,
            )?;
        }
    }
    for n in cfg
        .services
        .iter()
        .chain(&o.migrate_service)
        .chain(&o.backup_service)
        .chain(&o.build_service)
    {
        ensure!(
            model.services.contains_key(n),
            msg!("unknown service: {n}", "service inconnu : {n}")
        );
    }
    if let Some(service) = &o.build_service {
        let file = dockerfile.context(tr(
            "Dockerfile not found for the service to build",
            "Dockerfile introuvable pour le service à construire",
        ))?;
        ensure!(
            local_path(&file) && root.join(&file).is_file(),
            msg!("invalid Dockerfile: {file}", "Dockerfile invalide : {file}")
        );
        let levels = compose_dir.components().count();
        let ctx = if levels == 0 {
            ".".into()
        } else {
            vec![".."; levels].join("/")
        };
        let overlay = json!({"services":{(service):{"build":{"context":ctx,"dockerfile":file}}}});
        let name = "compose.deploykit-build.yaml";
        writes.insert(
            name.into(),
            format!("{}\n", serde_json::to_string_pretty(&overlay)?),
        );
        cfg.compose_files.push(name.into());
    } else {
        ensure!(
            o.dockerfile.is_none(),
            tr(
                "give --build-service to attach a Dockerfile to the existing Compose file",
                "préciser --build-service pour associer un Dockerfile au Compose existant"
            )
        );
    }
    Ok(())
}

fn write_new(root: &Path, outputs: Vec<(String, String)>, yes: bool) -> Result<()> {
    if !yes {
        if confirm(tr(
            "Show the content before writing",
            "Afficher le contenu avant l’écriture",
        ))? {
            for (n, data) in &outputs {
                println!("\n--- {n} ---\n{data}");
            }
        }
        let save = ask(
            &format!(
                "{} ({})",
                tr("Save", "Enregistrer"),
                tr("yes/no", "oui/non")
            ),
            tr("yes", "oui"),
        )?;
        if !lang::yes(&save) {
            say!("Initialization cancelled.", "Initialisation annulée.");
            return Ok(());
        }
    }
    let mut created = vec![];
    for (name, data) in outputs {
        let path = root.join(name);
        let result = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|mut f| {
                created.push(path.clone());
                f.write_all(data.as_bytes())?;
                f.sync_all()
            });
        if let Err(e) = result {
            for path in created {
                let _ = fs::remove_file(path);
            }
            return Err(e).with_context(|| msg!("writing {}", "écriture de {}", path.display()));
        }
    }
    say!(
        "Configuration created. Commit the generated files, then use depkit check and depkit deploy.",
        "Configuration créée. Versionner les fichiers générés, puis utiliser depkit check et depkit deploy."
    );
    Ok(())
}
