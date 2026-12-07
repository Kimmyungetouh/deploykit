use crate::{
    config::{self, Settings},
    detect,
    process::{command, run},
    state::Project,
};
use anyhow::Result;
use std::{fs, os::unix::fs::symlink, path::Path};
use tempfile::tempdir;

#[test]
fn manifests_identify_frameworks_from_direct_dependencies() -> Result<()> {
    for (file, body, expected) in [
        ("Cargo.toml", "[dependencies]\nloco-rs='1'", "Rust / Loco"),
        (
            "pyproject.toml",
            "[project]\ndependencies=['django-environ','Django>=5']",
            "Python / Django",
        ),
        ("requirements.txt", "# Django\ndjango-stubs\n", "Python"),
        (
            "mix.exs",
            "defp deps, do: [{:jason, \"~> 1.4\"}, { \n :phoenix, \"~> 1.8\"}]",
            detect::PHOENIX,
        ),
        (
            "mix.exs",
            "# {:phoenix, \"~> 1.8\"}\n[{:phoenix_live_view, \"~> 1.0\"}]",
            "Elixir",
        ),
        ("Gemfile", "gem 'rails', '~> 8.0'\n", detect::RAILS),
        ("Gemfile", "gem(\"rails\", '~> 8.0')\n", detect::RAILS),
        (
            "Gemfile",
            "# gem 'rails'\ngem 'rails-html-sanitizer'\n",
            "Ruby",
        ),
        ("Dockerfile", "FROM scratch\n", "générique"),
    ] {
        let dir = tempdir()?;
        fs::write(dir.path().join(file), body)?;
        assert_eq!(detect::framework(dir.path()), expected);
    }
    Ok(())
}

#[test]
fn versioned_configuration_rejects_unknown_keys_and_paths_outside_clone() -> Result<()> {
    for path in [
        "../prod.yaml",
        ".git/config",
        "/etc/file",
        "a/../other",
        ".",
    ] {
        assert!(!config::local_path(path), "{path}");
    }
    let dir = tempdir()?;
    fs::write(
        dir.path().join(config::NAME),
        "version=1\ncompose_files=['compose.yaml']\nmisspelled=true",
    )?;
    let err = Settings::load(dir.path()).unwrap_err();
    assert!(format!("{err:#}").contains("misspelled"));
    assert_eq!(env!("CARGO_PKG_VERSION"), include_str!("../VERSION").trim());
    Ok(())
}

#[test]
fn old_release_state_keeps_its_project_name_and_lock() -> Result<()> {
    let state_dir = tempdir()?;
    let root = Path::new("/srv/My shop");
    let project = Project::under(root.into(), "preprod".into(), state_dir.path());
    // The name and JSON layout were written by the previous CLI.
    assert_eq!(project.name, "my-shop-preprod-52b8af91759a");
    assert_ne!(
        project.dir,
        Project::under(root.into(), "prod".into(), state_dir.path()).dir
    );
    assert_ne!(
        project.dir,
        Project::under(
            "/srv/other/My shop".into(),
            "preprod".into(),
            state_dir.path()
        )
        .dir
    );
    let lock = project.lock()?;
    assert!(project.lock().is_err());
    fs::write(
        project.dir.join("state.json"),
        r#"{"active":{"id":"abc-1","commit":"abc"},"previous":{"id":"def-2","commit":"def"}}"#,
    )?;
    let state = project.load()?;
    assert_eq!(state.active.as_ref().unwrap().commit, "abc");
    assert!(state.attempt.is_none());
    project.save(&state)?;
    assert_eq!(project.load()?.previous.unwrap().id, "def-2");
    drop(lock);
    let _next_lock = project.lock()?;
    Ok(())
}

#[test]
fn git_snapshot_uses_committed_files_and_explicit_runtime_paths() -> Result<()> {
    let clone = tempdir()?;
    let state = tempdir()?;
    let release = tempdir()?;
    let root = clone.path().canonicalize()?;
    run(command(&root, "git").args(["init", "-q", "-b", "main"]))?;
    fs::write(root.join("app"), "committed")?;
    run(command(&root, "git").args(["add", "app"]))?;
    run(command(&root, "git").args([
        "-c",
        "user.name=Deploykit test",
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "core.hooksPath=/dev/null",
        "commit",
        "-qm",
        "first",
    ]))?;
    fs::write(root.join("app"), "dirty")?;
    fs::write(root.join(".env"), "local")?;
    fs::create_dir(root.join("runtime"))?;
    fs::write(root.join("runtime/value"), "shared")?;
    let project = Project::under(root.clone(), "test".into(), state.path());
    let src = project.snapshot("HEAD", release.path(), false)?;
    assert_eq!(fs::read_to_string(src.join("app"))?, "committed");
    let mut cfg = Settings {
        runtime_paths: vec!["runtime".into()],
        ..Settings::default()
    };
    project.runtime(&src, &cfg)?;
    assert_eq!(fs::read_link(src.join(".env"))?, root.join(".env"));
    assert_eq!(fs::read_link(src.join("runtime"))?, root.join("runtime"));
    cfg.runtime_paths = vec!["app".into()];
    assert!(project.runtime(&src, &cfg).is_err());
    fs::create_dir(root.join("links"))?;
    fs::write(root.join("links/file"), "source")?;
    symlink(&root, src.join("links"))?;
    cfg.runtime_paths = vec!["links/file".into()];
    assert!(project.runtime(&src, &cfg).is_err());
    assert!(!root.join("file").exists());
    Ok(())
}
