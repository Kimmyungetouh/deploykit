//! `depkit init --ai`: an AI tool writes the deployment files of a project.

use super::Options;
use crate::{
    ai::{self, Assistant},
    cli::{ask, interactive},
    detect,
    lang::{say, tr},
    state::Project,
};
use anyhow::Result;
use std::path::Path;

/// The options of `init` that describe the wanted result, as requests.
fn wishes(o: &Options) -> Vec<String> {
    let mut wishes = Vec::new();
    let mut list = |label: &str, values: &[String]| {
        if !values.is_empty() {
            wishes.push(format!("{label}: {}.", values.join(", ")));
        }
    };
    list("Use these existing Compose files", &o.compose_files);
    list("Compose interpolation files (env_files)", &o.env_files);
    list(
        "Untracked paths to link into each release (runtime_paths)",
        &o.paths,
    );
    list("Services to start", &o.services);
    let mut one = |text: &str, value: Option<String>| {
        if let Some(value) = value {
            wishes.push(text.replace("{}", &value));
        }
    };
    one(
        "Build the application from the Dockerfile {}.",
        o.dockerfile.clone(),
    );
    one(
        "Run the existing image {} instead of building one.",
        o.image.clone(),
    );
    one("The service to build is named {}.", o.build_service.clone());
    one(
        "The application listens on TCP port {} in its container.",
        o.port.map(|port| port.to_string()),
    );
    one(
        "Add a PostgreSQL service with a named volume and a health check, and connect the application to it.",
        o.postgres.then(String::new),
    );
    one(
        "Add a Caddy proxy that serves the domain {} over HTTPS and forwards the requests to the web service.",
        o.domain.clone(),
    );
    one(
        "Add a worker service that runs this command, given as a JSON array: {}.",
        o.worker_command.clone(),
    );
    one(
        "Declare a migration task that runs this command, given as a JSON array: {}.",
        o.migration_command.clone(),
    );
    one(
        "The existing service {} is the migration task.",
        o.migrate_service.clone(),
    );
    one(
        "The existing service {} is the backup task.",
        o.backup_service.clone(),
    );
    wishes
}

pub(super) fn initialize(root: &Path, env: &str, o: &Options, dry_run: bool) -> Result<()> {
    let assistant = Assistant::find(o.ai.as_deref(), dry_run)?;
    let framework = detect::framework(root);
    say!(
        "Detected application: {framework}",
        "Application détectée : {framework}"
    );
    let mut wishes = wishes(o);
    if !o.yes && !dry_run && interactive() {
        let more = ask(
            tr(
                "Instructions for the AI, for example the database to use (empty to skip)",
                "Consignes pour l’IA, par exemple la base de données à utiliser (vide pour passer)",
            ),
            "",
        )?;
        if !more.is_empty() {
            wishes.push(more);
        }
    }
    let survey = ai::survey(root, &[], dry_run);
    survey.announce(&assistant, &[], dry_run);
    if dry_run {
        return Ok(());
    }
    let mut prompt = format!(
        "# Task\nPrepare this project for its first deployment with Deploykit. Write the files that are missing: usually a Dockerfile, a .dockerignore, a Compose file named compose.yaml, deploykit.toml and .env.example. Keep the existing files that already fit. Your answer must contain deploykit.toml.\nIn the notes, list what you assumed, the variables to set in .env before the deployment, and what to verify by hand.\n\n# Detected application\n{framework}\n"
    );
    if !wishes.is_empty() {
        prompt.push_str("\n# Requests of the person\n");
        for wish in &wishes {
            prompt.push_str(&format!("- {wish}\n"));
        }
    }
    prompt.push('\n');
    prompt.push_str(&survey.facts());
    let prompt = survey.secrets.mask(&prompt);

    let project = Project::new(root.to_owned(), env.into(), None)?;
    let answer = ai::consult(&assistant, &prompt, |answer| {
        ai::check(root, &project, &survey, answer, true)
    })?;
    if !answer.notes.is_empty() {
        say!(
            "\nNotes of {}:\n{}\n",
            "\nNotes de {} :\n{}\n",
            assistant.tool.name(),
            answer.notes
        );
    }
    if ai::propose(root, &answer.files, o.yes)? {
        say!(
            "Files written. Read them, create .env from .env.example, run depkit check, commit, then depkit deploy. If the deployment fails, depkit diagnose looks for the cause.",
            "Fichiers écrits. Les relire, créer .env à partir de .env.example, lancer depkit check, versionner, puis depkit deploy. Si le déploiement échoue, depkit diagnose en cherche la cause."
        );
    } else {
        say!("Initialization cancelled.", "Initialisation annulée.");
    }
    Ok(())
}
