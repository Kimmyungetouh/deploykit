use crate::{
    config,
    init::{self, Options},
    lang::{self, msg, say, tr},
    process,
    state::Project,
    update,
};
use anyhow::{Context, Result, bail, ensure};
use clap::{Command, CommandFactory, FromArgMatches, Parser, Subcommand};
use std::{
    env,
    io::{self, IsTerminal, Write},
    path::Path,
};

#[derive(Parser)]
#[command(
    name = "depkit",
    version,
    about = "Deploy from a Git clone with Docker Compose"
)]
struct Cli {
    /// Environment (default: DEPLOYKIT_ENV or local).
    #[arg(long, global = true, value_name = "NAME")]
    env: Option<String>,
    /// Simulate the operations that change the project or the deployment.
    #[arg(long, global = true)]
    dry_run: bool,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Adopt a Compose file or generate one with the wizard.
    Init(Box<Options>),
    /// Validate the current project.
    Check,
    /// Deploy a local Git revision.
    Deploy {
        #[arg(default_value = "HEAD")]
        revision: String,
    },
    /// Show the releases and the containers.
    Status,
    /// Read the logs of the containers.
    Logs {
        #[arg(short = 'f', long)]
        follow: bool,
        service: Option<String>,
    },
    /// Reactivate the previous release or a recorded release.
    Rollback {
        /// Identifier or commit prefix of a release listed by releases.
        #[arg(value_name = "RELEASE")]
        version: Option<String>,
    },
    /// List the recorded releases.
    Releases,
    /// Delete old releases and their images.
    Prune {
        /// Number of recent releases to keep.
        #[arg(long, default_value_t = 5, value_name = "N")]
        keep: usize,
    },
    /// Stop the environment and keep its volumes.
    Down,
    /// Replace this command with the latest published release.
    Update {
        /// Release to install instead of the latest one.
        #[arg(value_name = "VERSION")]
        version: Option<String>,
    },
    #[command(hide = true)]
    Version,
}

// French form of each help text of the command line, keyed by its English form.
const HELP_FR: &[(&str, &str)] = &[
    (
        "Deploy from a Git clone with Docker Compose",
        "Déployer depuis un clone Git avec Docker Compose",
    ),
    (
        "Environment (default: DEPLOYKIT_ENV or local)",
        "Environnement (défaut : DEPLOYKIT_ENV ou local)",
    ),
    (
        "Simulate the operations that change the project or the deployment",
        "Simuler les opérations qui modifient le projet ou le déploiement",
    ),
    (
        "Adopt a Compose file or generate one with the wizard",
        "Adopter un Compose ou le générer avec l’assistant",
    ),
    ("Validate the current project", "Valider le projet courant"),
    (
        "Deploy a local Git revision",
        "Déployer une révision Git locale",
    ),
    (
        "Show the releases and the containers",
        "Afficher les versions et les conteneurs",
    ),
    (
        "Read the logs of the containers",
        "Lire les journaux des conteneurs",
    ),
    (
        "Reactivate the previous release or a recorded release",
        "Réactiver la version précédente ou une version enregistrée",
    ),
    (
        "Identifier or commit prefix of a release listed by releases",
        "Identifiant ou début du commit d’une version listée par releases",
    ),
    (
        "List the recorded releases",
        "Lister les versions enregistrées",
    ),
    (
        "Delete old releases and their images",
        "Supprimer les anciennes versions et leurs images",
    ),
    (
        "Number of recent releases to keep",
        "Nombre de versions récentes à conserver",
    ),
    (
        "Stop the environment and keep its volumes",
        "Arrêter l’environnement en conservant ses volumes",
    ),
    (
        "Replace this command with the latest published release",
        "Remplacer cette commande par la dernière version publiée",
    ),
    (
        "Release to install instead of the latest one",
        "Version à installer au lieu de la dernière",
    ),
    (
        "Apply the given or detected choices without asking questions",
        "Appliquer les choix fournis ou détectés sans poser de questions",
    ),
    (
        "Existing Compose file, repeatable in merge order",
        "Fichier Compose existant, répétable dans l’ordre de fusion",
    ),
    (
        "Compose interpolation file, repeatable",
        "Fichier d’interpolation de Compose, répétable",
    ),
    (
        "Local file or directory shared with the releases, repeatable",
        "Fichier ou dossier local partagé avec les versions, répétable",
    ),
    (
        "Service to start, repeatable",
        "Service à démarrer, répétable",
    ),
    (
        "Dockerfile whose build context is the root of the repository",
        "Dockerfile dont le contexte de build est la racine du dépôt",
    ),
    (
        "Existing image used to generate a Compose file",
        "Image existante pour générer un Compose",
    ),
    (
        "Attach the Dockerfile to a service of an existing Compose file",
        "Associer le Dockerfile à un service d’un Compose existant",
    ),
    (
        "TCP port of the container (default: EXPOSE, then the framework)",
        "Port TCP du conteneur (défaut : EXPOSE, puis selon le framework)",
    ),
    (
        "Generate a PostgreSQL service and its volume",
        "Générer un service PostgreSQL et son volume",
    ),
    (
        "Generate a Caddy proxy that serves this domain name over HTTPS",
        "Générer un proxy Caddy qui sert ce nom de domaine en HTTPS",
    ),
    (
        "Generate the worker with this command as a JSON array",
        "Générer le worker avec cette commande au format tableau JSON",
    ),
    (
        "Generate a migration task with this command as a JSON array",
        "Générer une tâche de migration avec cette commande au format tableau JSON",
    ),
    (
        "Existing migration service",
        "Service de migration existant",
    ),
    ("Existing backup service", "Service de sauvegarde existant"),
];

fn help_fr(text: Option<String>) -> Option<&'static str> {
    let text = text?;
    HELP_FR
        .iter()
        .find(|(en, _)| *en == text)
        .map(|(_, fr)| *fr)
}

fn translate_help(mut cmd: Command) -> Command {
    if let Some(about) = help_fr(cmd.get_about().map(ToString::to_string)) {
        cmd = cmd.about(about);
    }
    let arguments: Vec<_> = cmd
        .get_arguments()
        .map(|arg| arg.get_id().clone())
        .collect();
    for id in arguments {
        cmd = cmd.mut_arg(id, |arg| {
            match help_fr(arg.get_help().map(ToString::to_string)) {
                Some(help) => arg.help(help),
                None => arg,
            }
        });
    }
    let subcommands: Vec<_> = cmd
        .get_subcommands()
        .map(|sub| sub.get_name().to_owned())
        .collect();
    for name in subcommands {
        cmd = cmd.mut_subcommand(name, translate_help);
    }
    cmd
}

fn command_line() -> Command {
    if lang::french() {
        translate_help(Cli::command())
    } else {
        Cli::command()
    }
}

pub fn interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

pub fn ask(label: &str, default: &str) -> Result<String> {
    print!("{label}");
    if !default.is_empty() {
        print!(" [{default}]");
    }
    print!("{}", tr(": ", " : "));
    io::stdout().flush()?;
    let mut answer = String::new();
    ensure!(
        io::stdin().read_line(&mut answer)? != 0,
        tr("input interrupted", "saisie interrompue")
    );
    let answer = answer.trim();
    Ok(if answer.is_empty() { default } else { answer }.to_owned())
}

/// Asks a yes/no question whose default answer is no.
pub fn confirm(question: &str) -> Result<bool> {
    let label = format!("{question} ({})", tr("yes/no", "oui/non"));
    Ok(lang::yes(&ask(&label, tr("no", "non"))?))
}

fn menu(root: &Path, env: &str, dry_run: bool) -> Result<Option<Action>> {
    if !root.join(config::NAME).try_exists()? {
        return Ok(Some(Action::Init(Box::default())));
    }
    println!("{} / {env}", root.display());
    if dry_run {
        say!(
            "Simulation mode for deployment, rollback, pruning and stop.",
            "Mode simulation pour le déploiement, le retour arrière, le nettoyage et l’arrêt."
        );
    }
    say!(
        "1. Service status\n2. Deploy a revision\n3. Logs\n4. Return to the previous release\n5. Validate the configuration\n6. Recorded releases\n7. Prune old releases\n8. Stop the environment\n0. Quit",
        "1. État des services\n2. Déployer une révision\n3. Journaux\n4. Revenir à la version précédente\n5. Valider la configuration\n6. Versions enregistrées\n7. Nettoyer les anciennes versions\n8. Arrêter l’environnement\n0. Quitter"
    );
    let action = match ask(tr("Choice", "Choix"), "1")?.as_str() {
        "1" => Action::Status,
        "2" => Action::Deploy {
            revision: ask(tr("Git revision", "Révision Git"), "HEAD")?,
        },
        "3" => Action::Logs {
            follow: true,
            service: None,
        },
        "4" if dry_run || confirm(tr("Confirm the rollback", "Confirmer le retour arrière"))? => {
            Action::Rollback { version: None }
        }
        "5" => Action::Check,
        "6" => Action::Releases,
        "7" => {
            let keep = ask(
                tr(
                    "Number of recent releases to keep",
                    "Nombre de versions récentes à conserver",
                ),
                "5",
            )?
            .parse()
            .ok()
            .context(tr(
                "invalid number of releases",
                "nombre de versions invalide",
            ))?;
            Action::Prune { keep }
        }
        "8" if dry_run
            || confirm(tr(
                "Confirm the stop of the environment",
                "Confirmer l’arrêt de l’environnement",
            ))? =>
        {
            Action::Down
        }
        "0" | "4" | "8" => return Ok(None),
        n => bail!(msg!("unknown choice: {n}", "choix inconnu : {n}")),
    };
    Ok(Some(action))
}

pub fn run() -> Result<()> {
    let cli =
        Cli::from_arg_matches(&command_line().get_matches()).unwrap_or_else(|error| error.exit());
    let env = cli
        .env
        .or_else(|| env::var("DEPLOYKIT_ENV").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "local".into());
    ensure!(
        env.len() <= 32
            && env.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            && env
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
        tr(
            "invalid environment name (1 to 32 lowercase letters, digits or hyphens)",
            "nom d’environnement invalide (1 à 32 minuscules, chiffres ou tirets)"
        )
    );
    // The update concerns the command itself and needs no project.
    if let Some(Action::Update { version }) = &cli.action {
        return update::update(version.as_deref(), cli.dry_run);
    }
    let root = process::project_root(cli.dry_run)?;
    let action = match cli.action {
        Some(a) => a,
        None if interactive() => match menu(&root, &env, cli.dry_run)? {
            Some(a) => a,
            None => return Ok(()),
        },
        None => {
            command_line().print_help()?;
            println!();
            return Ok(());
        }
    };
    match action {
        Action::Init(options) => init::initialize(&root, &env, *options, cli.dry_run),
        Action::Version => {
            println!("depkit {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        action => {
            let p = Project::new(root, env)?;
            match action {
                Action::Check => p.check(),
                Action::Deploy { revision } => p
                    .deploy(&revision, cli.dry_run)
                    .map_err(|err| config::deployment_error(err, cli.dry_run)),
                Action::Status => p.status(),
                Action::Rollback { version } => p
                    .rollback(version.as_deref(), cli.dry_run)
                    .map_err(|err| config::deployment_error(err, cli.dry_run)),
                Action::Releases => p.releases(),
                Action::Prune { keep } => p
                    .prune(keep, cli.dry_run)
                    .map_err(|err| config::deployment_error(err, cli.dry_run)),
                Action::Down => p
                    .down(cli.dry_run)
                    .map_err(|err| config::deployment_error(err, cli.dry_run)),
                Action::Logs { follow, service } => p.logs(follow, service.as_deref()),
                Action::Version | Action::Init(_) | Action::Update { .. } => unreachable!(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn untranslated(cmd: &Command, missing: &mut Vec<String>) {
        let texts = cmd
            .get_about()
            .into_iter()
            .chain(cmd.get_arguments().filter_map(|arg| arg.get_help()))
            .map(ToString::to_string);
        for text in texts {
            if help_fr(Some(text.clone())).is_none() {
                missing.push(text);
            }
        }
        for sub in cmd.get_subcommands() {
            untranslated(sub, missing);
        }
    }

    #[test]
    fn every_help_text_has_a_french_form() {
        let mut missing = Vec::new();
        untranslated(&Cli::command(), &mut missing);
        assert!(missing.is_empty(), "{missing:?}");
        let french = translate_help(Cli::command());
        assert_eq!(
            french
                .find_subcommand("prune")
                .and_then(Command::get_about)
                .map(ToString::to_string)
                .as_deref(),
            Some("Supprimer les anciennes versions et leurs images")
        );
    }
}
