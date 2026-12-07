use anyhow::{Result, ensure};
use std::{fs, process::Command};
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
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_deploykit"));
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
            let output = Command::new(env!("CARGO_BIN_EXE_deploykit"))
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
