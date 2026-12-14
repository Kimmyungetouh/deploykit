//! `depkit init --ai`: an AI tool writes the deployment files of a project,
//! or reviews those of a project that is already configured.

use super::Options;
use crate::{
    ai::{self, Assistant},
    cli::{ask, interactive},
    config::Settings,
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

const CREATE: &str = "Prepare this project for its first deployment with Deploykit. Write the files that are missing: usually a Dockerfile, a .dockerignore, a Compose file named compose.yaml, deploykit.toml and .env.example. Keep the existing files that already fit. Your answer must contain deploykit.toml.\nIn the notes, list what you assumed, the variables to set in .env before the deployment, and what to verify by hand.";

const REVIEW: &str = "This project is already configured for Deploykit. Review its deployment files (deploykit.toml, the Compose files, the Dockerfiles, .dockerignore and .env.example) against the way Deploykit deploys and against the source of the application, and apply the requests of the person if there are any.\nPropose a change only when it fixes a real problem or fills a clear gap, for example a service without a health check, a migration that is not declared, a file that the image lacks, a variable missing from .env.example or a secret written in a file. Keep what works: do not rewrite a file for its style, and do not rename the services, the volumes, the ports or the variables, because a running deployment depends on them.\nGive only the files that you change, each in full. If nothing needs to change, give no FILE block and say so in the notes. In the notes, explain each change and its reason, then what you could not judge from this message.";

/// `configured` tells that the project already has its `deploykit.toml`.
pub(super) fn initialize(
    root: &Path,
    env: &str,
    o: &Options,
    configured: bool,
    dry_run: bool,
) -> Result<()> {
    let assistant = Assistant::find(o.ai.as_deref(), dry_run)?;
    let framework = detect::framework(root);
    say!(
        "Detected application: {framework}",
        "Application détectée : {framework}"
    );
    let mut wishes = wishes(o);
    if !o.yes && !dry_run && interactive() {
        let label = if configured {
            tr(
                "What the AI should change or look at (empty for a general review)",
                "Ce que l’IA doit changer ou regarder (vide pour une relecture générale)",
            )
        } else {
            tr(
                "Instructions for the AI, for example the database to use (empty to skip)",
                "Consignes pour l’IA, par exemple la base de données à utiliser (vide pour passer)",
            )
        };
        let more = ask(label, "")?;
        if !more.is_empty() {
            wishes.push(more);
        }
    }
    if configured {
        say!(
            "This project is already configured: the AI reviews its deployment files.",
            "Ce projet est déjà configuré : l’IA relit ses fichiers de déploiement."
        );
    }
    // The secrets of the environment files that the configuration names are masked too.
    let env_files = Settings::load(root)
        .map(|settings| settings.env_files)
        .unwrap_or_default();
    let survey = ai::survey(root, &env_files, dry_run);
    survey.announce(&assistant, &[], dry_run);
    if dry_run {
        return Ok(());
    }
    let task = if configured { REVIEW } else { CREATE };
    let mut prompt = format!("# Task\n{task}\n\n# Detected application\n{framework}\n");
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
        ai::check(root, &project, &survey, answer, !configured)
    })?;
    if !answer.notes.is_empty() {
        say!(
            "\nNotes of {}:\n{}\n",
            "\nNotes de {} :\n{}\n",
            assistant.tool.name(),
            answer.notes
        );
    }
    if configured {
        if answer.files.is_empty() {
            say!("No change is proposed.", "Aucun changement n’est proposé.");
        } else if ai::propose(root, &answer.files, o.yes)? {
            say!(
                "Files written. Read them, run depkit check, commit, then depkit deploy.",
                "Fichiers écrits. Les relire, lancer depkit check, versionner, puis depkit deploy."
            );
        } else {
            say!("No file was written.", "Aucun fichier n’a été écrit.");
        }
    } else if ai::propose(root, &answer.files, o.yes)? {
        say!(
            "Files written. Read them, create .env from .env.example, run depkit check, commit, then depkit deploy. If the deployment fails, depkit diagnose looks for the cause.",
            "Fichiers écrits. Les relire, créer .env à partir de .env.example, lancer depkit check, versionner, puis depkit deploy. Si le déploiement échoue, depkit diagnose en cherche la cause."
        );
    } else {
        say!("Initialization cancelled.", "Initialisation annulée.");
    }
    Ok(())
}
