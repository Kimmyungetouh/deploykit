use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    process::Command,
};
use tempfile::tempdir;

#[test]
fn init_from_a_dockerfile_preserves_existing_files() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    fs::create_dir(root.join("deploy"))?;
    fs::write(
        root.join("deploy/Dockerfile"),
        "FROM scratch\nEXPOSE 9000/tcp\n",
    )?;
    fs::write(root.join(".env.example"), "already configured\n")?;
    let cli = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_depkit"));
        cmd.current_dir(root);
        cmd
    };
    let first = cli()
        .args([
            "init",
            "--yes",
            "--postgres",
            "--worker-command",
            r#"["bin/job","argument with space"]"#,
            "--migration-command",
            r#"["bin/db","migrate"]"#,
        ])
        .output()?;
    ensure!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let yaml = fs::read_to_string(root.join("compose.yaml"))?;
    for want in [
        "9000",
        r#""deploy/Dockerfile""#,
        r#"["bin/job","argument with space"]"#,
        "pgdata:",
        "service_healthy",
    ] {
        assert!(yaml.contains(want), "{want}");
    }
    let original = fs::read_to_string(root.join("deploykit.toml"))?;
    let config: toml::Value = toml::from_str(&original)?;
    assert_eq!(config["migrate"][0].as_str(), Some("migrate"));
    assert_eq!(config["prepare"][0].as_str(), Some("db"));
    assert_eq!(
        fs::read_to_string(root.join(".env.example"))?,
        "already configured\n"
    );
    assert!(!cli().args(["init", "--yes"]).output()?.status.success());
    assert_eq!(fs::read_to_string(root.join("deploykit.toml"))?, original);
    Ok(())
}

#[test]
fn init_generates_compose_for_phoenix_and_rails() -> Result<()> {
    for (file, manifest, framework, fallback_port, variable) in [
        (
            "mix.exs",
            "defp deps, do: [{:phoenix, \"~> 1.8\"}]\n",
            "Elixir / Phoenix",
            "4000",
            "SECRET_KEY_BASE",
        ),
        (
            "Gemfile",
            "gem(\"rails\", \"~> 8.0\")\n",
            "Ruby / Rails",
            "3000",
            "RAILS_MASTER_KEY",
        ),
    ] {
        for (dockerfile, args, expected_port) in [
            ("FROM scratch\n", &[][..], fallback_port),
            ("FROM scratch\nEXPOSE 53/udp 80/tcp\n", &[][..], "80"),
            ("FROM scratch\nEXPOSE 80\n", &["--port", "8000"][..], "8000"),
        ] {
            let dir = tempdir()?;
            fs::write(dir.path().join(file), manifest)?;
            fs::write(dir.path().join("Dockerfile"), dockerfile)?;
            let output = Command::new(env!("CARGO_BIN_EXE_depkit"))
                .current_dir(dir.path())
                .args(["init", "--yes"])
                .args(args)
                .output()?;
            ensure!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(String::from_utf8(output.stdout)?.contains(framework));
            let compose = fs::read_to_string(dir.path().join("compose.yaml"))?;
            assert!(compose.contains(&format!(
                "${{DEPLOYKIT_HOST_PORT:-{expected_port}}}:{expected_port}"
            )));
            assert!(fs::read_to_string(dir.path().join(".env.example"))?.contains(variable));
            let cfg: toml::Value =
                fs::read_to_string(dir.path().join("deploykit.toml"))?.parse()?;
            assert!(cfg.get("migrate").is_none());
        }
    }
    Ok(())
}

#[test]
fn init_generates_a_caddy_proxy_for_a_domain() -> Result<()> {
    let dir = tempdir()?;
    fs::write(dir.path().join("Dockerfile"), "FROM scratch\nEXPOSE 9000\n")?;
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_depkit"))
            .current_dir(dir.path())
            .args(["init", "--yes"])
            .args(args)
            .output()
    };
    for invalid in ["bad_domain.example", "-a.example", "a..example", "exa mple"] {
        assert!(!cli(&["--domain", invalid])?.status.success(), "{invalid}");
        assert!(!dir.path().join("compose.yaml").exists());
    }
    let output = cli(&["--domain", "App.Example.com", "--postgres"])?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let compose = fs::read_to_string(dir.path().join("compose.yaml"))?;
    for want in [
        "image: caddy:2",
        r#""--from", "${DEPLOYKIT_DOMAIN:-app.example.com}", "--to", "web:9000""#,
        r#""${DEPLOYKIT_HTTPS_PORT:-443}:443""#,
        "\nvolumes:\n  pgdata: {}\n  caddy_data: {}\n  caddy_config: {}\n",
    ] {
        assert!(compose.contains(want), "{want}");
    }
    assert!(
        fs::read_to_string(dir.path().join(".env.example"))?
            .contains("DEPLOYKIT_DOMAIN=app.example.com")
    );
    Ok(())
}

#[test]
fn init_uses_the_usual_port_of_laravel_and_next() -> Result<()> {
    for (file, manifest, framework, port) in [
        (
            "composer.json",
            r#"{"require":{"laravel/framework":"^12.0"}}"#,
            "PHP / Laravel",
            "8000",
        ),
        (
            "package.json",
            r#"{"dependencies":{"next":"16.0.0"}}"#,
            "JavaScript / Next.js",
            "3000",
        ),
    ] {
        let dir = tempdir()?;
        fs::write(dir.path().join(file), manifest)?;
        fs::write(dir.path().join("Dockerfile"), "FROM scratch\n")?;
        let output = Command::new(env!("CARGO_BIN_EXE_depkit"))
            .current_dir(dir.path())
            .args(["init", "--yes"])
            .output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8(output.stdout)?.contains(framework));
        let compose = fs::read_to_string(dir.path().join("compose.yaml"))?;
        assert!(compose.contains(&format!("${{DEPLOYKIT_HOST_PORT:-{port}}}:{port}")));
        assert!(!compose.contains("caddy"));
        assert!(!compose.contains("volumes:"));
    }
    Ok(())
}

#[test]
fn messages_are_english_by_default_and_french_on_request() -> Result<()> {
    let dir = tempdir()?;
    let state = tempdir()?;
    let cli = |language: Option<&str>, args: &[&str]| -> Result<(bool, String)> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_depkit"));
        cmd.current_dir(dir.path())
            .env("XDG_STATE_HOME", state.path())
            .env_remove("DEPLOYKIT_LANG")
            .args(args);
        if let Some(language) = language {
            cmd.env("DEPLOYKIT_LANG", language);
        }
        let output = cmd.output()?;
        Ok((
            output.status.success(),
            String::from_utf8(output.stdout)? + &String::from_utf8(output.stderr)?,
        ))
    };
    for (language, project, release, help, error) in [
        (
            None,
            "Compose project: ",
            "No healthy release recorded.",
            "Delete old releases and their images",
            "depkit: no healthy release available for this rollback",
        ),
        (
            Some("en_US.UTF-8"),
            "Compose project: ",
            "No healthy release recorded.",
            "Delete old releases and their images",
            "depkit: no healthy release available for this rollback",
        ),
        (
            Some("fr"),
            "Projet Compose : ",
            "Aucune version saine enregistrée.",
            "Supprimer les anciennes versions et leurs images",
            "depkit : aucune version saine disponible pour ce retour arrière",
        ),
        (
            Some("fr_FR.UTF-8"),
            "Projet Compose : ",
            "Aucune version saine enregistrée.",
            "Supprimer les anciennes versions et leurs images",
            "depkit : aucune version saine disponible pour ce retour arrière",
        ),
    ] {
        let (ok, status) = cli(language, &["status"])?;
        assert!(ok && status.contains(project) && status.contains(release));
        let (ok, text) = cli(language, &["--help"])?;
        assert!(ok && text.contains(help), "{text}");
        let (ok, text) = cli(language, &["init", "--help"])?;
        assert!(ok && text.contains("--postgres"), "{text}");
        let (ok, text) = cli(language, &["rollback"])?;
        assert!(!ok && text.contains(error), "{text}");
    }
    Ok(())
}

// Lists the references of a file and records those it is asked to remove.
const DOCKER: &str = r#"#!/bin/sh
case "$1 $2" in
    "image ls") exec cat "$DEPLOYKIT_TEST_IMAGES" ;;
    "image rm") printf '%s\n' "$3" >> "$DEPLOYKIT_TEST_REMOVED" ;;
    *) exit 1 ;;
esac
"#;

#[test]
fn prune_keeps_recent_and_referenced_releases() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path().canonicalize()?;
    let (clone, bin, xdg) = (root.join("app"), root.join("bin"), root.join("state"));
    fs::create_dir(&clone)?;
    fs::create_dir(&bin)?;
    fs::write(bin.join("docker"), DOCKER)?;
    fs::set_permissions(bin.join("docker"), fs::Permissions::from_mode(0o755))?;
    let images = root.join("images");
    let removed = root.join("removed");
    let path = std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))?;
    let cli = |args: &[&str]| -> Result<String> {
        let output = Command::new(env!("CARGO_BIN_EXE_depkit"))
            .current_dir(&clone)
            .env("PATH", &path)
            .env("XDG_STATE_HOME", &xdg)
            .env("DEPLOYKIT_ENV", "local")
            .env_remove("DEPLOYKIT_LANG")
            .env("DEPLOYKIT_TEST_IMAGES", &images)
            .env("DEPLOYKIT_TEST_REMOVED", &removed)
            .args(args)
            .output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?)
    };
    let status = cli(&["status"])?;
    let name = status
        .lines()
        .find_map(|line| line.strip_prefix("Compose project: "))
        .context("project name")?;
    let project = xdg.join("deploykit").join(name);
    let releases = project.join("releases");
    let shared = clone.join("shared");
    fs::create_dir(&shared)?;
    fs::write(shared.join("secret"), "kept")?;
    let ids = ["a-1", "b-2", "c-3", "d-4", "e-5", "failed-9"];
    for id in ids {
        fs::create_dir_all(releases.join(id).join("src"))?;
    }
    // A release links to runtime paths of the clone, which must survive.
    symlink(&shared, releases.join("a-1/src/shared"))?;
    let release = |id: &str| json!({"id": id, "commit": id, "at": 1_796_738_580});
    fs::write(
        project.join("state.json"),
        serde_json::to_vec(&json!({
            "active": release("b-2"),
            "previous": release("e-5"),
            "history": (["e-5", "d-4", "c-3", "b-2", "a-1"].map(release)),
        }))?,
    )?;
    let tag = |id: &str, n: u8| format!("deploykit/{name}:{id}-{n}");
    fs::write(
        &images,
        [
            tag("a-1", 1),
            tag("a-1", 2),
            tag("b-2", 1),
            tag("d-4", 1),
            tag("failed-9", 1),
            format!("deploykit/{name}:cached-input"),
        ]
        .join("\n"),
    )?;

    let listed = cli(&["releases"])?;
    let lines: Vec<_> = listed.lines().skip(1).collect();
    assert_eq!(lines.len(), 5);
    assert!(lines[0].starts_with("e-5") && lines[0].ends_with("previous"));
    assert!(lines[3].starts_with("b-2") && lines[3].ends_with("active"));
    assert!(lines[4].contains("2026-12-08 14:03 UTC"));

    let preview = cli(&["prune", "--keep", "2", "--dry-run"])?;
    for id in ["a-1", "c-3", "failed-9"] {
        assert!(preview.contains(&format!("release {id} ")), "{preview}");
    }
    assert!(!removed.exists());
    assert!(releases.join("a-1").exists());

    cli(&["prune", "--keep", "2"])?;
    let mut left: Vec<_> = fs::read_dir(&releases)?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect::<Result<_>>()?;
    left.sort();
    // The two most recent releases and the active one remain.
    assert_eq!(left, ["b-2", "d-4", "e-5"]);
    assert_eq!(fs::read_to_string(shared.join("secret"))?, "kept");
    assert_eq!(
        fs::read_to_string(&removed)?,
        format!(
            "{}\n{}\n{}\n",
            tag("a-1", 1),
            tag("a-1", 2),
            tag("failed-9", 1)
        )
    );
    let state: serde_json::Value = serde_json::from_slice(&fs::read(project.join("state.json"))?)?;
    let history: Vec<_> = state["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(history, ["e-5", "d-4", "b-2"]);
    assert_eq!(state["active"]["id"], "b-2");
    assert!(
        !Command::new(env!("CARGO_BIN_EXE_depkit"))
            .current_dir(&clone)
            .env("XDG_STATE_HOME", &xdg)
            .args(["prune", "--keep", "0"])
            .output()?
            .status
            .success()
    );
    Ok(())
}
