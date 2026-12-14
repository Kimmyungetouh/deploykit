use crate::{
    config,
    init::{self, Options},
    lang::{self, msg, say, tr},
    process,
    state::{self, Project},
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
    /// Environment (default: DEPLOYKIT_ENV, the one set by depkit env, or local).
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
    /// Adopt a Compose file, or generate the deployment files with the wizard or an AI tool.
    Init(Box<Options>),
    /// Validate the current project.
    Check,
    /// Show or set the environment that this clone deploys.
    Env {
        /// Environment to remember for this clone, for example prod.
        #[arg(value_name = "NAME")]
        name: Option<String>,
        /// Compose project to use instead of the derived name, to take over an existing stack.
        #[arg(long, value_name = "PROJECT", requires = "name")]
        project: Option<String>,
    },
    /// Deploy a Git revision; a branch name designates the branch of origin.
    Deploy {
        #[arg(default_value = "HEAD")]
        revision: String,
    },
    /// Show the releases and the containers.
    Status,
    /// Ask an AI tool why the deployment fails and how to fix it.
    Diagnose {
        /// File that holds the output of the failed command; a hyphen reads the standard input.
        #[arg(value_name = "FILE")]
        output: Option<String>,
        /// AI tool to ask: claude, codex or ollama (default: DEPLOYKIT_AI, then the first one installed).
        #[arg(long, value_name = "TOOL")]
        ai: Option<String>,
    },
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
    /// Run a Docker Compose command on the deployed release.
    Compose {
        /// Arguments of docker compose, for example: run --rm app sh.
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            required = true,
            value_name = "ARGS"
        )]
        args: Vec<String>,
    },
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
        "Environment (default: DEPLOYKIT_ENV, the one set by depkit env, or local)",
        "Environnement (défaut : DEPLOYKIT_ENV, celui fixé par depkit env, ou local)",
    ),
    (
        "Simulate the operations that change the project or the deployment",
        "Simuler les opérations qui modifient le projet ou le déploiement",
    ),
    (
        "Adopt a Compose file, or generate the deployment files with the wizard or an AI tool",
        "Adopter un Compose, ou générer les fichiers de déploiement avec l’assistant ou un outil d’IA",
    ),
    ("Validate the current project", "Valider le projet courant"),
    (
        "Show or set the environment that this clone deploys",
        "Afficher ou fixer l’environnement que ce clone déploie",
    ),
    (
        "Environment to remember for this clone, for example prod",
        "Environnement à mémoriser pour ce clone, par exemple prod",
    ),
    (
        "Compose project to use instead of the derived name, to take over an existing stack",
        "Projet Compose à utiliser au lieu du nom dérivé, pour reprendre une pile existante",
    ),
    (
        "Deploy a Git revision; a branch name designates the branch of origin",
        "Déployer une révision Git ; un nom de branche désigne la branche d’origin",
    ),
    (
        "Run a Docker Compose command on the deployed release",
        "Lancer une commande Docker Compose sur la version déployée",
    ),
    (
        "Arguments of docker compose, for example: run --rm app sh",
        "Arguments de docker compose, par exemple : run --rm app sh",
    ),
    (
        "Show the releases and the containers",
        "Afficher les versions et les conteneurs",
    ),
    (
        "Ask an AI tool why the deployment fails and how to fix it",
        "Demander à un outil d’IA pourquoi le déploiement échoue et comment le corriger",
    ),
    (
        "File that holds the output of the failed command; a hyphen reads the standard input",
        "Fichier qui contient la sortie de la commande en échec ; un tiret lit l’entrée standard",
    ),
    (
        "AI tool to ask: claude, codex or ollama (default: DEPLOYKIT_AI, then the first one installed)",
        "Outil d’IA à interroger : claude, codex ou ollama (défaut : DEPLOYKIT_AI, puis le premier installé)",
    ),
    (
        "Let an AI tool write the missing deployment files: claude, codex or ollama (default: DEPLOYKIT_AI, then the first one installed)",
        "Laisser un outil d’IA écrire les fichiers de déploiement manquants : claude, codex ou ollama (défaut : DEPLOYKIT_AI, puis le premier installé)",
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

fn invalid_env() -> &'static str {
    tr(
        "invalid environment name (1 to 32 lowercase letters, digits or hyphens)",
        "nom d’environnement invalide (1 à 32 minuscules, chiffres ou tirets)",
    )
}

/// Makes `name` the environment of this clone. `current` is the environment
/// that the clone remembers so far, with the Compose project chosen for it.
fn remember_env(
    root: &Path,
    current: Option<(String, Option<String>)>,
    name: String,
    project: Option<String>,
    dry_run: bool,
) -> Result<()> {
    ensure!(state::env_name(&name), invalid_env());
    // A chosen project name is only known to the clone while it remembers this
    // environment. Its running containers would be lost under that name.
    let stopped = |project: &Project| -> Result<()> {
        let recorded = project.load()?;
        ensure!(
            recorded.stopped || (recorded.active.is_none() && recorded.attempt.is_none()),
            msg!(
                "the environment {} runs as the Compose project {}: stop it with depkit down first",
                "l’environnement {} tourne sous le projet Compose {} : l’arrêter d’abord avec depkit down",
                project.env,
                project.name
            )
        );
        Ok(())
    };
    let previous = match current {
        Some((env, project)) if env == name => project,
        Some((env, Some(project))) => {
            let left = Project::new(root.to_owned(), env, Some(project))?;
            stopped(&left)?;
            if !dry_run {
                left.release()?;
            }
            None
        }
        _ => None,
    };
    let before = Project::new(root.to_owned(), name.clone(), previous.clone())?;
    let wanted = project.or(previous);
    let after = Project::new(root.to_owned(), name, wanted.clone())?;
    if after.name != before.name {
        stopped(&before)?;
        if !dry_run {
            before.release()?;
        }
    }
    if dry_run {
        say!(
            "Simulated: this clone would deploy the environment {} (Compose project {}).",
            "Simulation : ce clone déploierait l’environnement {} (projet Compose {}).",
            after.env,
            after.name
        );
        return Ok(());
    }
    state::remember(root, state::ENV_KEY, Some(&after.env))?;
    state::remember(root, state::PROJECT_KEY, wanted.as_deref())?;
    after.claim(true)?;
    say!(
        "This clone now deploys the environment {} (Compose project {}).",
        "Ce clone déploie maintenant l’environnement {} (projet Compose {}).",
        after.env,
        after.name
    );
    Ok(())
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
        "1. Service status\n2. Deploy a revision\n3. Logs\n4. Return to the previous release\n5. Validate the configuration\n6. Recorded releases\n7. Prune old releases\n8. Stop the environment\n9. Diagnose a failure with an AI tool\n0. Quit",
        "1. État des services\n2. Déployer une révision\n3. Journaux\n4. Revenir à la version précédente\n5. Valider la configuration\n6. Versions enregistrées\n7. Nettoyer les anciennes versions\n8. Arrêter l’environnement\n9. Diagnostiquer un échec avec un outil d’IA\n0. Quitter"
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
        "9" => Action::Diagnose {
            output: None,
            ai: None,
        },
        "0" | "4" | "8" => return Ok(None),
        n => bail!(msg!("unknown choice: {n}", "choix inconnu : {n}")),
    };
    Ok(Some(action))
}

pub fn run() -> Result<()> {
    let cli =
        Cli::from_arg_matches(&command_line().get_matches()).unwrap_or_else(|error| error.exit());
    // The update concerns the command itself and needs no project.
    if let Some(Action::Update { version }) = &cli.action {
        return update::update(version.as_deref(), cli.dry_run);
    }
    let root = process::project_root(cli.dry_run)?;
    let remembered = state::setting(&root, state::ENV_KEY, cli.dry_run);
    let env = cli
        .env
        .or_else(|| env::var("DEPLOYKIT_ENV").ok().filter(|s| !s.is_empty()))
        .or_else(|| remembered.clone())
        .unwrap_or_else(|| "local".into());
    ensure!(state::env_name(&env), invalid_env());
    // The Compose project chosen for this clone belongs to its own environment.
    let chosen = |env: &str| {
        (remembered.as_deref() == Some(env))
            .then(|| state::setting(&root, state::PROJECT_KEY, cli.dry_run))
            .flatten()
    };
    if let Some(Action::Env { name, project }) = cli.action {
        return match name {
            Some(name) => {
                let current = remembered.clone().map(|env| {
                    let project = chosen(&env);
                    (env, project)
                });
                remember_env(&root, current, name, project, cli.dry_run)
            }
            None => {
                let p = Project::new(root.clone(), env.clone(), chosen(&env))?;
                say!("Environment: {}", "Environnement : {}", p.env);
                say!("Compose project: {}", "Projet Compose : {}", p.name);
                if remembered.is_none() {
                    say!(
                        "No environment is set for this clone: depkit env NAME remembers one.",
                        "Aucun environnement n’est fixé pour ce clone : depkit env NOM en mémorise un."
                    );
                }
                Ok(())
            }
        };
    }
    // Keeps the outcome of a deployment or of a rollback for `diagnose`.
    let recorded = |p: &Project, result: Result<()>| {
        if !cli.dry_run {
            p.record_failure(result.as_ref().err());
        }
        result
    };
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
            let project = chosen(&env);
            let p = Project::new(root, env, project)?;
            match action {
                Action::Check => p.check(),
                Action::Deploy { revision } => recorded(&p, p.deploy(&revision, cli.dry_run))
                    .map_err(|err| config::deployment_error(err, cli.dry_run)),
                Action::Status => p.status(),
                Action::Rollback { version } => {
                    recorded(&p, p.rollback(version.as_deref(), cli.dry_run))
                        .map_err(|err| config::deployment_error(err, cli.dry_run))
                }
                Action::Releases => p.releases(),
                Action::Prune { keep } => p
                    .prune(keep, cli.dry_run)
                    .map_err(|err| config::deployment_error(err, cli.dry_run)),
                Action::Down => p
                    .down(cli.dry_run)
                    .map_err(|err| config::deployment_error(err, cli.dry_run)),
                Action::Logs { follow, service } => p.logs(follow, service.as_deref()),
                Action::Diagnose { output, ai } => {
                    p.diagnose(output.as_deref(), ai.as_deref(), cli.dry_run)
                }
                Action::Compose { args } => p.compose(&args, cli.dry_run),
                Action::Version | Action::Init(_) | Action::Update { .. } | Action::Env { .. } => {
                    unreachable!()
                }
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
