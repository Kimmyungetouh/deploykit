use super::{Files, Options, exists};
use crate::{
    cli::ask,
    config::{Settings, local_path},
    detect,
    lang::{self, msg, say, tr},
};
use anyhow::{Context, Result, bail, ensure};
use std::path::Path;

// `{hint}` receives the message shown when the password is missing.
const DB_ENV: &str = r#"  environment:
    PGHOST: db
    PGDATABASE: "${POSTGRES_DB:-app}"
    PGUSER: "${POSTGRES_USER:-app}"
    PGPASSWORD: "${POSTGRES_PASSWORD:?{hint}}"
  depends_on:
    db:
      condition: service_healthy
"#;
const DATABASE: &str = r#"  db:
    image: postgres:16
    restart: unless-stopped
    environment:
      POSTGRES_DB: "${POSTGRES_DB:-app}"
      POSTGRES_USER: "${POSTGRES_USER:-app}"
      POSTGRES_PASSWORD: "${POSTGRES_PASSWORD:?{hint}}"
    volumes: ["pgdata:/var/lib/postgresql/data"]
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U \"$$POSTGRES_USER\" -d \"$$POSTGRES_DB\""]
      interval: 5s
      timeout: 3s
      retries: 20
"#;

fn database(template: &str) -> String {
    template.replace(
        "{hint}",
        tr(
            "Set POSTGRES_PASSWORD in .env",
            "Renseigner POSTGRES_PASSWORD dans .env",
        ),
    )
}

fn hostname(name: &str) -> bool {
    name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

// Caddy obtains and renews the certificate of the domain it serves.
fn proxy(domain: &str, port: u16) -> String {
    format!(
        r#"  caddy:
    image: caddy:2
    restart: unless-stopped
    command: ["caddy", "reverse-proxy", "--from", "${{DEPLOYKIT_DOMAIN:-{domain}}}", "--to", "web:{port}"]
    ports:
      - "${{DEPLOYKIT_HTTP_PORT:-80}}:80"
      - "${{DEPLOYKIT_HTTPS_PORT:-443}}:443"
      - "${{DEPLOYKIT_HTTPS_PORT:-443}}:443/udp"
    volumes:
      - caddy_data:/data
      - caddy_config:/config
    depends_on:
      - web
"#
    )
}

fn ask_command(label: &str, provided: Option<&str>, dry_run: bool) -> Result<String> {
    let default = provided.unwrap_or("");
    if dry_run && !default.is_empty() {
        let answer = ask(
            &msg!(
                "{label}, JSON array or Enter to keep the given command",
                "{label}, tableau JSON ou Entrée pour garder la commande fournie"
            ),
            "",
        )?;
        return Ok(if answer.is_empty() {
            default.to_owned()
        } else {
            answer
        });
    }
    ask(
        &msg!(
            "{label}, JSON array or Enter to skip",
            "{label}, tableau JSON ou Entrée pour ignorer"
        ),
        default,
    )
}

fn task(name: &str, options: &str, raw: Option<&str>, dry_run: bool) -> Result<String> {
    let Some(raw) = raw.filter(|s| !s.is_empty()) else {
        return Ok(String::new());
    };
    let args: Vec<String> = match serde_json::from_str(raw) {
        Ok(args) => args,
        Err(_) if dry_run => bail!(msg!(
            "the command of {name} must be a JSON array",
            "commande attendue au format tableau JSON pour {name}"
        )),
        Err(err) => {
            return Err(err).context(tr(
                "the command must be a JSON array",
                "commande attendue au format tableau JSON",
            ));
        }
    };
    ensure!(
        args.first().is_some_and(|s| !s.is_empty()),
        msg!("empty command for {name}", "commande vide pour {name}")
    );
    Ok(format!(
        "  {name}:\n    <<: *app\n    {options}\n    healthcheck: {{disable: true}}\n    command: {}\n",
        serde_json::to_string(&args)?
    ))
}

pub(super) fn generate(
    root: &Path,
    framework: &str,
    o: &mut Options,
    cfg: &mut Settings,
    files: &mut Files,
    dry_run: bool,
) -> Result<()> {
    ensure!(
        o.build_service.is_none(),
        tr(
            "--build-service requires an existing Compose file",
            "--build-service exige un Compose existant"
        )
    );
    ensure!(
        o.dockerfile.is_none() || o.image.is_none(),
        tr(
            "choose an image or a Dockerfile",
            "choisir une image ou un Dockerfile"
        )
    );
    if o.image.is_none() && o.dockerfile.is_none() {
        o.dockerfile = detect::dockerfile(root);
    }
    let image = if let Some(file) = &o.dockerfile {
        ensure!(
            local_path(file) && root.join(file).is_file(),
            msg!(
                "Dockerfile not found: {file}",
                "Dockerfile introuvable : {file}"
            )
        );
        format!(
            "  image: \"${{COMPOSE_PROJECT_NAME}}-app\"\n  build:\n    context: .\n    dockerfile: {}\n",
            serde_json::to_string(file)?
        )
    } else {
        if !o.yes && o.image.is_none() {
            o.image = Some(ask(
                tr(
                    "No Dockerfile detected. Image to use",
                    "Aucun Dockerfile détecté. Image à utiliser",
                ),
                "",
            )?);
        }
        let image = o
            .image
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .context(tr(
                "give --image IMAGE or --dockerfile PATH",
                "fournir --image IMAGE ou --dockerfile CHEMIN",
            ))?;
        format!("  image: {}\n", serde_json::to_string(image)?)
    };
    let mut port = o
        .port
        .filter(|port| *port != 0)
        .or_else(|| {
            o.dockerfile
                .as_ref()
                .and_then(|file| detect::exposed_port(&root.join(file)))
        })
        .unwrap_or(match framework {
            detect::PHOENIX => 4000,
            detect::RAILS | detect::NEXT => 3000,
            detect::LARAVEL => 8000,
            _ => 8080,
        });
    if !o.yes {
        port = ask(
            tr(
                "TCP port the container listens on",
                "Port TCP écouté dans le conteneur",
            ),
            &port.to_string(),
        )?
        .parse()
        .context(tr("invalid TCP port", "port TCP invalide"))?;
        let db = ask(
            &format!(
                "{} ({})",
                tr(
                    "Create a PostgreSQL service in Compose",
                    "Créer un PostgreSQL dans Compose"
                ),
                tr("yes/no", "oui/non")
            ),
            match (o.postgres, lang::french()) {
                (true, false) => "yes",
                (false, false) => "no",
                (true, true) => "oui",
                (false, true) => "non",
            },
        )?;
        ensure!(
            lang::yes(&db) || lang::no(&db),
            tr(
                "answer yes or no for PostgreSQL",
                "répondre oui ou non pour PostgreSQL"
            )
        );
        o.postgres = lang::yes(&db);
        let domain = ask(
            tr(
                "Domain name to serve over HTTPS with Caddy (hyphen to skip)",
                "Nom de domaine à servir en HTTPS avec Caddy (tiret pour ignorer)",
            ),
            o.domain.as_deref().unwrap_or("-"),
        )?;
        o.domain = (domain != "-").then_some(domain);
        o.worker_command = Some(ask_command(
            tr("Worker command", "Commande du worker"),
            o.worker_command.as_deref(),
            dry_run,
        )?);
        if o.migration_command.is_none() && o.dockerfile.is_some() {
            match framework {
                detect::PHOENIX if root.join("rel/overlays/bin/migrate").is_file() => {
                    say!(
                        r#"Migration command of the standard Phoenix release: ["bin/migrate"]."#,
                        r#"Commande de migration pour la release Phoenix standard ["bin/migrate"]."#
                    );
                }
                detect::RAILS if root.join("bin/rails").is_file() => {
                    say!(
                        r#"If the image does not already prepare the database, you can enter ["bin/rails","db:prepare"]."#,
                        r#"Si l’image ne prépare pas déjà la base, tu peux saisir ["bin/rails","db:prepare"]."#
                    );
                }
                detect::LARAVEL if root.join("artisan").is_file() => {
                    say!(
                        r#"Usual Laravel migration command: ["php","artisan","migrate","--force"]."#,
                        r#"Commande de migration Laravel usuelle ["php","artisan","migrate","--force"]."#
                    );
                }
                _ => (),
            }
        }
        o.migration_command = Some(ask_command(
            tr("Migration command", "Commande de migration"),
            o.migration_command.as_deref(),
            dry_run,
        )?);
    }
    ensure!(
        port != 0,
        tr(
            "the port must be between 1 and 65535",
            "port attendu entre 1 et 65535"
        )
    );
    if let Some(domain) = &mut o.domain {
        *domain = domain.trim().to_ascii_lowercase();
        ensure!(
            hostname(domain),
            msg!(
                "invalid domain name: {domain}",
                "nom de domaine invalide : {domain}"
            )
        );
    }
    let worker = task(
        "worker",
        "restart: unless-stopped",
        o.worker_command.as_deref(),
        dry_run,
    )?;
    let migration = task(
        "migrate",
        r#"profiles: ["tools"]"#,
        o.migration_command.as_deref(),
        dry_run,
    )?;
    if !migration.is_empty() {
        o.migrate_service = Some("migrate".into());
        if o.postgres {
            cfg.prepare = vec!["db".into()];
        }
    }
    for name in cfg
        .services
        .iter()
        .chain(&o.migrate_service)
        .chain(&o.backup_service)
    {
        let available = match name.as_str() {
            "web" => true,
            "worker" => !worker.is_empty(),
            "migrate" => !migration.is_empty(),
            "db" => o.postgres,
            "caddy" => o.domain.is_some(),
            _ => false,
        };
        ensure!(
            available,
            msg!(
                "service missing from the generated Compose file: {name}",
                "service absent du Compose généré : {name}"
            )
        );
    }
    let mut volumes = String::new();
    if o.postgres || o.domain.is_some() {
        volumes.push_str("\nvolumes:\n");
    }
    if o.postgres {
        volumes.push_str("  pgdata: {}\n");
    }
    if o.domain.is_some() {
        volumes.push_str("  caddy_data: {}\n  caddy_config: {}\n");
    }
    let body = format!(
        include_str!("../../templates/compose.yaml.tmpl"),
        image = image,
        port = port,
        worker = worker,
        migration = migration,
        db_env = if o.postgres {
            database(DB_ENV)
        } else {
            String::new()
        },
        proxy = o
            .domain
            .as_deref()
            .map(|domain| proxy(domain, port))
            .unwrap_or_default(),
        db = if o.postgres {
            database(DATABASE)
        } else {
            String::new()
        },
        volumes = volumes
    );
    files.insert("compose.yaml".into(), body);
    cfg.compose_files = vec!["compose.yaml".into()];
    let mut env = format!(
        "# {}\nDEPLOYKIT_BIND=127.0.0.1\nDEPLOYKIT_HOST_PORT={port}\n",
        tr(
            "Copy the values you need to .env for this environment.",
            "Copier les valeurs utiles dans .env pour cet environnement."
        )
    );
    if o.postgres {
        env.push_str("POSTGRES_DB=app\nPOSTGRES_USER=app\nPOSTGRES_PASSWORD=\n");
    }
    if let Some(domain) = &o.domain {
        env.push_str(&format!(
            "DEPLOYKIT_DOMAIN={domain}\n# DEPLOYKIT_HTTP_PORT=80\n# DEPLOYKIT_HTTPS_PORT=443\n"
        ));
    }
    let hint = match framework {
        detect::PHOENIX => Some((
            tr(
                "Set the values read by config/runtime.exs.",
                "Renseigner les valeurs lues par config/runtime.exs.",
            ),
            "# SECRET_KEY_BASE=\n# PHX_HOST=\n# DATABASE_URL=\n",
        )),
        detect::RAILS => Some((
            tr(
                "Set the values the application expects.",
                "Renseigner les valeurs attendues par l’application.",
            ),
            "# RAILS_MASTER_KEY=\n# DATABASE_URL=\n",
        )),
        detect::LARAVEL => Some((
            tr(
                "Set the values read by config/*.php.",
                "Renseigner les valeurs lues par config/*.php.",
            ),
            "# APP_KEY=\n# APP_URL=\n# DB_CONNECTION=\n# DB_HOST=\n# DB_DATABASE=\n# DB_USERNAME=\n# DB_PASSWORD=\n",
        )),
        _ => None,
    };
    if let Some((comment, variables)) = hint {
        env.push_str(&format!("# {comment}\n{variables}"));
    }
    for (name, data) in [
        (".env.example", env.as_str()),
        (".gitignore", "/.env\n"),
        (".dockerignore", ".git\n.env\n"),
    ] {
        if (name != ".dockerignore" || o.dockerfile.is_some()) && !exists(&root.join(name))? {
            files.insert(name.into(), data.into());
        }
    }
    Ok(())
}
