use crate::{
    config,
    init::{self, Options},
    process,
    state::Project,
};
use anyhow::{Result, bail, ensure};
use clap::{CommandFactory, Parser, Subcommand};
use std::{
    env,
    io::{self, IsTerminal, Write},
    path::Path,
};

#[derive(Parser)]
#[command(
    name = "deploykit",
    version,
    about = "Déployer depuis un clone Git avec Docker Compose"
)]
struct Cli {
    /// Environnement (défaut : DEPLOYKIT_ENV ou local).
    #[arg(long, global = true, value_name = "NOM")]
    env: Option<String>,
    /// Simuler les opérations qui modifient le projet ou le déploiement.
    #[arg(long, global = true)]
    dry_run: bool,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Adopter un Compose ou le générer avec l’assistant.
    Init(Box<Options>),
    /// Valider le projet courant.
    Check,
    /// Déployer une révision Git locale.
    Deploy {
        #[arg(default_value = "HEAD")]
        revision: String,
    },
    /// Afficher les versions et les conteneurs.
    Status,
    /// Lire les journaux des conteneurs.
    Logs {
        #[arg(short = 'f', long)]
        follow: bool,
        service: Option<String>,
    },
    /// Réactiver la version applicative précédente.
    Rollback,
    #[command(hide = true)]
    Version,
}

pub fn interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

pub fn ask(label: &str, default: &str) -> Result<String> {
    print!("{label}");
    if !default.is_empty() {
        print!(" [{default}]");
    }
    print!(" : ");
    io::stdout().flush()?;
    let mut answer = String::new();
    ensure!(
        io::stdin().read_line(&mut answer)? != 0,
        "saisie interrompue"
    );
    let answer = answer.trim();
    Ok(if answer.is_empty() { default } else { answer }.to_owned())
}

fn menu(root: &Path, env: &str, dry_run: bool) -> Result<Option<Action>> {
    if !root.join(config::NAME).try_exists()? {
        return Ok(Some(Action::Init(Box::default())));
    }
    println!("{} / {env}", root.display());
    if dry_run {
        println!("Mode simulation pour le déploiement et le retour arrière.");
    }
    println!(
        "1. État des services\n2. Déployer une révision\n3. Journaux\n4. Revenir à la version précédente\n5. Valider la configuration\n0. Quitter"
    );
    let action = match ask("Choix", "1")?.as_str() {
        "1" => Action::Status,
        "2" => Action::Deploy {
            revision: ask("Révision Git", "HEAD")?,
        },
        "3" => Action::Logs {
            follow: true,
            service: None,
        },
        "4" if dry_run || ask("Confirmer le retour arrière (oui/non)", "non")? == "oui" => {
            Action::Rollback
        }
        "0" | "4" => return Ok(None),
        "5" => Action::Check,
        n => bail!("choix inconnu : {n}"),
    };
    Ok(Some(action))
}

pub fn run() -> Result<()> {
    let cli = Cli::parse();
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
        "nom d’environnement invalide (1 à 32 minuscules, chiffres ou tirets)"
    );
    let root = process::project_root(cli.dry_run)?;
    let action = match cli.action {
        Some(a) => a,
        None if interactive() => match menu(&root, &env, cli.dry_run)? {
            Some(a) => a,
            None => return Ok(()),
        },
        None => {
            Cli::command().print_help()?;
            println!();
            return Ok(());
        }
    };
    match action {
        Action::Init(options) => init::initialize(&root, &env, *options, cli.dry_run),
        Action::Version => {
            println!("deploykit {}", env!("CARGO_PKG_VERSION"));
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
                Action::Rollback => p
                    .rollback(cli.dry_run)
                    .map_err(|err| config::deployment_error(err, cli.dry_run)),
                Action::Logs { follow, service } => p.logs(follow, service.as_deref()),
                Action::Version | Action::Init(_) => unreachable!(),
            }
        }
    }
}
