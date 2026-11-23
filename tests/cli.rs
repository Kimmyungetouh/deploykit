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
