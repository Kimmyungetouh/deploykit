use super::{Files, Options, exists};
use crate::{
    cli::ask,
    config::{Settings, local_path},
    detect,
};
use anyhow::{Context, Result, ensure};
use std::path::Path;

const DB_ENV: &str = r#"  environment:
    PGHOST: db
    PGDATABASE: "${POSTGRES_DB:-app}"
    PGUSER: "${POSTGRES_USER:-app}"
    PGPASSWORD: "${POSTGRES_PASSWORD:?Renseigner POSTGRES_PASSWORD dans .env}"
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
      POSTGRES_PASSWORD: "${POSTGRES_PASSWORD:?Renseigner POSTGRES_PASSWORD dans .env}"
    volumes: ["pgdata:/var/lib/postgresql/data"]
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U \"$$POSTGRES_USER\" -d \"$$POSTGRES_DB\""]
      interval: 5s
      timeout: 3s
      retries: 20

volumes:
  pgdata: {}
"#;

fn task(name: &str, options: &str, raw: Option<&str>) -> Result<String> {
    let Some(raw) = raw.filter(|s| !s.is_empty()) else {
        return Ok(String::new());
    };
    let args: Vec<String> =
        serde_json::from_str(raw).context("commande attendue au format tableau JSON")?;
    ensure!(
        args.first().is_some_and(|s| !s.is_empty()),
        "commande vide pour {name}"
    );
    Ok(format!(
        "  {name}:\n    <<: *app\n    {options}\n    healthcheck: {{disable: true}}\n    command: {}\n",
        serde_json::to_string(&args)?
    ))
}

pub(super) fn generate(
    root: &Path,
    o: &mut Options,
    cfg: &mut Settings,
    files: &mut Files,
) -> Result<()> {
    ensure!(
        o.build_service.is_none(),
        "--build-service exige un Compose existant"
    );
    ensure!(
        o.dockerfile.is_none() || o.image.is_none(),
        "choisir une image ou un Dockerfile"
    );
    if o.image.is_none() && o.dockerfile.is_none() {
        o.dockerfile = detect::dockerfile(root);
    }
    let image = if let Some(file) = &o.dockerfile {
        ensure!(
            local_path(file) && root.join(file).is_file(),
            "Dockerfile introuvable : {file}"
        );
        format!(
            "  image: \"${{COMPOSE_PROJECT_NAME}}-app\"\n  build:\n    context: .\n    dockerfile: {}\n",
            serde_json::to_string(file)?
        )
    } else {
        if !o.yes && o.image.is_none() {
            o.image = Some(ask("Aucun Dockerfile détecté. Image à utiliser", "")?);
        }
        let image = o
            .image
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .context("fournir --image IMAGE ou --dockerfile CHEMIN")?;
        format!("  image: {}\n", serde_json::to_string(image)?)
    };
    let mut port = o.port.filter(|n| *n != 0).unwrap_or_else(|| {
        o.dockerfile
            .as_ref()
            .map_or(8080, |f| detect::port(&root.join(f)))
    });
    if !o.yes {
        port = ask("Port TCP écouté dans le conteneur", &port.to_string())?
            .parse()
            .context("port TCP invalide")?;
        let db = ask(
            "Créer un PostgreSQL dans Compose (oui/non)",
            if o.postgres { "oui" } else { "non" },
        )?;
        ensure!(
            matches!(db.as_str(), "oui" | "non"),
            "répondre oui ou non pour PostgreSQL"
        );
        o.postgres = db == "oui";
        o.worker_command = Some(ask(
            "Commande du worker, tableau JSON ou Entrée pour ignorer",
            o.worker_command.as_deref().unwrap_or(""),
        )?);
        o.migration_command = Some(ask(
            "Commande de migration, tableau JSON ou Entrée pour ignorer",
            o.migration_command.as_deref().unwrap_or(""),
        )?);
    }
    ensure!(port != 0, "port attendu entre 1 et 65535");
    let worker = task(
        "worker",
        "restart: unless-stopped",
        o.worker_command.as_deref(),
    )?;
    let migration = task(
        "migrate",
        r#"profiles: ["tools"]"#,
        o.migration_command.as_deref(),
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
            _ => false,
        };
        ensure!(available, "service absent du Compose généré : {name}");
    }
    let body = format!(
        include_str!("../../templates/compose.yaml.tmpl"),
        image = image,
        port = port,
        worker = worker,
        migration = migration,
        db_env = if o.postgres { DB_ENV } else { "" },
        db = if o.postgres { DATABASE } else { "" }
    );
    files.insert("compose.yaml".into(), body);
    cfg.compose_files = vec!["compose.yaml".into()];
    let mut env = format!(
        "# Copier les valeurs utiles dans .env pour cet environnement.\nDEPLOYKIT_BIND=127.0.0.1\nDEPLOYKIT_HOST_PORT={port}\n"
    );
    if o.postgres {
        env.push_str("POSTGRES_DB=app\nPOSTGRES_USER=app\nPOSTGRES_PASSWORD=\n");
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
