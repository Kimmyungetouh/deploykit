use crate::{
    config::{self, Settings},
    detect,
    process::{command, run},
    state::{Project, utc},
};
use anyhow::{Context, Result};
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
        (
            "composer.json",
            r#"{"require":{"php":"^8.3","laravel/framework":"^12.0"}}"#,
            detect::LARAVEL,
        ),
        (
            "composer.json",
            r#"{"require":{"laravel/tinker":"^2.0"}}"#,
            "PHP",
        ),
        (
            "package.json",
            r#"{"dependencies":{"next":"16.0.0","react":"19.0.0"}}"#,
            detect::NEXT,
        ),
        (
            "package.json",
            r#"{"dependencies":{"next-themes":"1.0.0"}}"#,
            "JavaScript / TypeScript",
        ),
        ("Dockerfile", "FROM scratch\n", "generic"),
    ] {
        let dir = tempdir()?;
        fs::write(dir.path().join(file), body)?;
        assert_eq!(detect::framework(dir.path()), expected);
    }
    // The asset manifest of a Laravel application does not hide the framework.
    let dir = tempdir()?;
    fs::write(
        dir.path().join("composer.json"),
        r#"{"require":{"laravel/framework":"^12.0"}}"#,
    )?;
    fs::write(dir.path().join("package.json"), r#"{"devDependencies":{}}"#)?;
    assert_eq!(detect::framework(dir.path()), detect::LARAVEL);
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
    let limited = |limit| Settings {
        compose_files: vec!["compose.yaml".into()],
        task_timeout_seconds: limit,
        ..Settings::default()
    };
    // The files of the other system are left out.
    let hosts = Settings {
        compose_files: vec!["compose.yaml".into()],
        compose_files_linux: vec!["linux.yaml".into()],
        compose_files_macos: vec!["macos.yaml".into()],
        ..Settings::default()
    };
    hosts.validate()?;
    let expected: &[&str] = if cfg!(target_os = "linux") {
        &["compose.yaml", "linux.yaml"]
    } else if cfg!(target_os = "macos") {
        &["compose.yaml", "macos.yaml"]
    } else {
        &["compose.yaml"]
    };
    assert_eq!(hosts.compose().collect::<Vec<_>>(), expected);
    let outside = Settings {
        compose_files_linux: vec!["../linux.yaml".into()],
        ..limited(None)
    };
    assert!(outside.validate().is_err());
    assert!(limited(None).validate().is_ok());
    assert!(limited(Some(600)).validate().is_ok());
    assert!(limited(Some(0)).validate().is_err());
    assert!(!toml::to_string(&limited(None))?.contains("task_timeout_seconds"));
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
    // Both releases of the earlier CLI become the start of the history.
    let ids: Vec<_> = state.history.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["abc-1", "def-2"]);
    assert_eq!(state.find("def-2")?.commit, "def");
    // A commit prefix needs at least four hexadecimal digits.
    assert!(state.find("def").is_err());
    assert!(state.find("abc-2").is_err());
    project.save(&state)?;
    let saved = project.load()?;
    assert_eq!(saved.history.len(), 2);
    assert!(!saved.stopped);
    assert_eq!(saved.previous.unwrap().id, "def-2");
    drop(lock);
    // A process spawned by a concurrent test inherits the descriptor until it
    // executes its program, and keeps the lock held for that short time.
    let _next_lock = (0..100)
        .find_map(|_| {
            project.lock().ok().or_else(|| {
                std::thread::sleep(std::time::Duration::from_millis(20));
                None
            })
        })
        .context("lock still held after its owner released it")?;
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

#[test]
fn deployment_dates_are_printed_in_utc() {
    assert_eq!(utc(0), "1970-01-01 00:00 UTC");
    assert_eq!(utc(951_782_399), "2000-02-28 23:59 UTC");
    assert_eq!(utc(951_782_400), "2000-02-29 00:00 UTC");
    assert_eq!(utc(1_796_738_580), "2026-12-08 14:03 UTC");
}
