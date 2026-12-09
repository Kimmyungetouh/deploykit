use anyhow::{Result, ensure};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, SystemTime},
};
use tempfile::{TempDir, tempdir};

// The test Compose files contain JSON (valid Compose YAML), so the stub can
// return the supplied model without needing Docker or a YAML parser.
const DOCKER: &str = r#"#!/bin/sh
reject() {
    printf '%s\n' 'unexpected Docker operation' >> "$DEPLOYKIT_TEST_DOCKER_LOG"
    exit 1
}
[ "$1" = compose ] || reject
shift
compose_file=
env_file=
while [ "$#" -gt 0 ]; do
    case "$1" in
        -p|--profile) shift 2 ;;
        -f) [ -n "$compose_file" ] || compose_file=$2; shift 2 ;;
        --env-file) env_file=$2; [ -r "$env_file" ] || reject; shift 2 ;;
        config)
            printf '%s\n' config >> "$DEPLOYKIT_TEST_DOCKER_LOG"
            if [ -n "$DEPLOYKIT_TEST_RUNTIME" ]; then
                cmp -s runtime/banner "$DEPLOYKIT_TEST_RUNTIME/banner" || reject
                cmp -s "$env_file" "$DEPLOYKIT_TEST_RUNTIME/local.env" || reject
                [ "$(cat filtered.txt)" = 'committed asset' ] || reject
                cat "$env_file" >&2
            fi
            exec cat "$compose_file"
            ;;
        *) reject ;;
    esac
done
reject
"#;

struct Fixture {
    _dir: TempDir,
    clone: PathBuf,
    xdg: PathBuf,
    bin: PathBuf,
    docker_log: PathBuf,
}

impl Fixture {
    fn new() -> Result<Self> {
        let dir = tempdir()?;
        let root = dir.path().canonicalize()?;
        let clone = root.join("app");
        let bin = root.join("bin");
        fs::create_dir(&clone)?;
        fs::create_dir(&bin)?;
        let docker = bin.join("docker");
        fs::write(&docker, DOCKER)?;
        fs::set_permissions(&docker, fs::Permissions::from_mode(0o755))?;
        Ok(Self {
            _dir: dir,
            clone,
            xdg: root.join("state"),
            bin,
            docker_log: root.join("docker.log"),
        })
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(&self.clone)
            .env("DEPLOYKIT_ENV", "local")
            .env_remove("DEPLOYKIT_LANG")
            .env("XDG_STATE_HOME", &self.xdg)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        command
    }

    fn cli(&self) -> Result<Command> {
        let mut command = self.command(env!("CARGO_BIN_EXE_depkit"));
        let existing_path = env::var_os("PATH").unwrap_or_default();
        let path = env::join_paths(
            std::iter::once(self.bin.clone()).chain(env::split_paths(&existing_path)),
        )?;
        command
            .env("PATH", path)
            .env("DEPLOYKIT_TEST_DOCKER_LOG", &self.docker_log)
            .env_remove("DEPLOYKIT_TEST_RUNTIME");
        Ok(command)
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        success(self.command("git").args(args).output()?)
    }

    fn commit(&self, label: &str) -> Result<String> {
        self.git(&["add", "--all"])?;
        self.git(&[
            "-c",
            "user.name=Deploykit Tests",
            "-c",
            "user.email=deploykit@example.invalid",
            "commit",
            "-qm",
            label,
        ])?;
        Ok(self.git(&["rev-parse", "HEAD"])?.trim().to_owned())
    }

    fn project(&self) -> (String, PathBuf) {
        let hash = Sha256::digest(self.clone.as_os_str().as_bytes());
        let name = format!("app-local-{}", &format!("{hash:x}")[..12]);
        let path = self.xdg.join("deploykit").join(&name);
        (name, path)
    }

    fn docker_calls(&self) -> Result<String> {
        if self.docker_log.try_exists()? {
            return Ok(fs::read_to_string(&self.docker_log)?);
        }
        Ok(String::new())
    }
}

fn success(output: Output) -> Result<String> {
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}

fn failure(output: Output) -> Result<String> {
    ensure!(
        !output.status.success(),
        "command succeeded unexpectedly: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    Ok(String::from_utf8(output.stderr)?)
}

fn assert_private_data_error(output: Output, file: &str, value: &str) -> Result<()> {
    assert!(!String::from_utf8_lossy(&output.stdout).contains(value));
    let error = failure(output)?;
    assert_contains_all(&error, &[file]);
    assert!(
        !error.contains(value),
        "diagnostic disclosed a private value"
    );
    Ok(())
}

fn tree(dir: &Path) -> Result<BTreeMap<PathBuf, Option<Vec<u8>>>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            files.extend(tree(&path)?);
            files.insert(path, None);
        } else {
            files.insert(path.clone(), Some(fs::read(path)?));
        }
    }
    Ok(files)
}

fn assert_contains_all(report: &str, expected: &[&str]) {
    for text in expected {
        assert!(report.contains(text), "missing {text:?} in {report:?}");
    }
}

#[test]
fn init_dry_run_lists_files_without_writing_or_requiring_yes() -> Result<()> {
    let fixture = Fixture::new()?;
    fs::write(fixture.clone.join("Dockerfile"), "FROM scratch\n")?;
    let before = tree(&fixture.clone)?;
    let report = success(fixture.cli()?.args(["--dry-run", "init"]).output()?)?;
    assert_contains_all(
        &report,
        &[
            "compose.yaml",
            "deploykit.toml",
            ".env.example",
            ".gitignore",
            ".dockerignore",
        ],
    );
    assert_eq!(tree(&fixture.clone)?, before);

    fs::write(
        fixture.clone.join("deploykit.toml"),
        "# Existing configuration\n",
    )?;
    let before = tree(&fixture.clone)?;
    let error = failure(fixture.cli()?.args(["init", "--dry-run"]).output()?)?;
    assert_contains_all(&error, &["deploykit.toml"]);
    assert_eq!(tree(&fixture.clone)?, before);
    assert!(!fixture.xdg.try_exists()?);
    assert!(fixture.docker_calls()?.is_empty());
    Ok(())
}

#[test]
fn deploy_dry_run_uses_the_requested_commit_and_the_local_runtime_without_writes() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.git(&["init", "-q"])?;
    fs::write(
        fixture.clone.join("deploykit.toml"),
        r#"version = 1
compose_files = ["release.compose.json"]
env_files = ["runtime/local.env"]
runtime_paths = ["runtime/banner"]
services = ["release-web", "release-worker"]
prepare = ["release-db"]
backup = ["release-backup"]
migrate = ["release-migrate"]
"#,
    )?;
    fs::write(
        fixture.clone.join("release.compose.json"),
        r#"{"services":{"release-web":{"build":{"context":"."}},"release-worker":{"image":"scratch"},"release-db":{"image":"postgres:16"},"release-backup":{"image":"scratch"},"release-migrate":{"image":"scratch"}}}"#,
    )?;
    fs::write(fixture.clone.join("Dockerfile"), "FROM scratch\n")?;
    fs::write(fixture.clone.join("README.md"), "Deploykit fixture\n")?;
    fs::write(
        fixture.clone.join(".gitattributes"),
        "filtered.txt filter=fixture\n",
    )?;
    fs::write(fixture.clone.join("filtered.txt"), "committed asset\n")?;
    let release = fixture.commit("release")?;
    fixture.git(&["tag", "release"])?;

    fs::remove_file(fixture.clone.join("release.compose.json"))?;
    fs::write(
        fixture.clone.join("deploykit.toml"),
        "version = 1\ncompose_files = [\"head.compose.json\"]\nservices = [\"head-web\"]\n",
    )?;
    fs::write(
        fixture.clone.join("head.compose.json"),
        r#"{"services":{"head-web":{"image":"scratch"}}}"#,
    )?;
    let head = fixture.commit("head")?;
    fs::write(
        fixture.clone.join("Dockerfile"),
        "FROM scratch\nEXPOSE 9000\n",
    )?;
    fixture.git(&["add", "Dockerfile"])?;
    fs::write(fixture.clone.join("deploykit.toml"), "# Unstaged change\n")?;
    // Force an index stat-cache refresh if deploy invokes Git status with
    // optional locks enabled. The tracked README's contents are unchanged.
    fs::File::open(fixture.clone.join("README.md"))?
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))?;
    let runtime = fixture.clone.join("runtime");
    fs::create_dir(&runtime)?;
    let runtime_value = "fixture-runtime-value";
    fs::write(
        runtime.join("local.env"),
        format!("APP_MODE={runtime_value}\n"),
    )?;
    fs::write(runtime.join("banner"), "Runtime from the clone\n")?;
    let hooks = fixture.clone.join(".git/hooks");
    fs::create_dir_all(&hooks)?;
    let hook = hooks.join("post-index-change");
    fs::write(&hook, "#!/bin/sh\ntouch hook-ran\n")?;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755))?;
    fixture.git(&[
        "config",
        "filter.fixture.smudge",
        "touch filter-ran && cat >/dev/null && echo altered-asset",
    ])?;

    let before = tree(&fixture.clone)?;
    let output = fixture
        .cli()?
        .env("DEPLOYKIT_TEST_RUNTIME", &runtime)
        .args(["deploy", "release", "--dry-run"])
        .output()?;
    assert!(!String::from_utf8_lossy(&output.stderr).contains(runtime_value));
    let report = success(output)?;
    assert_contains_all(
        &report,
        &[
            &release,
            "release-web",
            "release-worker",
            "release-db",
            "release-backup",
            "release-migrate",
        ],
    );
    assert!(!report.contains(&head));
    assert!(!report.contains("head-web"));
    assert!(!report.contains(runtime_value));
    let report = report.to_lowercase();
    for (task, service) in [
        ("backup", "release-backup"),
        ("migration", "release-migrate"),
    ] {
        assert!(
            report
                .lines()
                .any(|line| line.contains(task) && line.contains(service))
        );
    }
    assert_eq!(tree(&fixture.clone)?, before);
    assert!(!fixture.xdg.try_exists()?);
    let compose_calls = fixture.docker_calls()?;
    assert!(!compose_calls.is_empty());
    assert!(compose_calls.lines().all(|action| action == "config"));

    let error = failure(
        fixture
            .cli()?
            .args(["--dry-run", "deploy", "missing-revision"])
            .output()?,
    )?;
    assert_contains_all(&error, &["missing-revision"]);
    assert_eq!(tree(&fixture.clone)?, before);
    assert!(!fixture.xdg.try_exists()?);
    assert_eq!(fixture.docker_calls()?, compose_calls);

    fs::remove_file(runtime.join("banner"))?;
    let before = tree(&fixture.clone)?;
    let error = failure(
        fixture
            .cli()?
            .args(["deploy", "release", "--dry-run"])
            .output()?,
    )?;
    assert_contains_all(&error, &["runtime/banner"]);
    assert_eq!(tree(&fixture.clone)?, before);
    assert!(!fixture.xdg.try_exists()?);
    assert_eq!(fixture.docker_calls()?, compose_calls);

    let sensitive = "private-backup-argument";
    fs::write(
        fixture.clone.join("deploykit.toml"),
        format!(
            "version = 1\ncompose_files = [\"head.compose.json\"]\nbackup = [\"{sensitive}\", 42]\n"
        ),
    )?;
    fixture.commit("invalid config")?;
    let before = tree(&fixture.clone)?;
    assert_private_data_error(
        fixture.cli()?.args(["deploy", "--dry-run"]).output()?,
        "deploykit.toml",
        sensitive,
    )?;
    assert_eq!(tree(&fixture.clone)?, before);
    assert!(!fixture.xdg.try_exists()?);
    assert_eq!(fixture.docker_calls()?, compose_calls);
    Ok(())
}

fn release(project: &Path, name: &str, commit: &str, service: &str) -> Result<serde_json::Value> {
    let id = format!("{}-fixture", &commit[..12]);
    let base = project.join("releases").join(&id);
    let source = base.join("src");
    fs::create_dir_all(&source)?;
    fs::write(
        source.join("deploykit.toml"),
        "version = 1\ncompose_files = [\"compose.yaml\"]\n",
    )?;
    fs::write(
        source.join("compose.yaml"),
        serde_json::to_vec(&json!({"services": {(service): {"image": "scratch"}}}))?,
    )?;
    let tag = format!("deploykit/{name}:{id}-1");
    let digest = format!("sha256:{}", "a".repeat(64));
    for (file, value) in [
        ("services.json", json!([service])),
        ("pins.json", json!({(&tag): digest})),
        (
            "images.compose.json",
            json!({"services": {(service): {"image": tag, "pull_policy": "never"}}}),
        ),
    ] {
        fs::write(base.join(file), serde_json::to_vec(&value)?)?;
    }
    Ok(json!({"id": id, "commit": commit}))
}

#[test]
fn rollback_dry_run_reports_the_previous_or_last_healthy_release_without_locking() -> Result<()> {
    let fixture = Fixture::new()?;
    let (name, project) = fixture.project();
    let active_commit = "1".repeat(40);
    let previous_commit = "2".repeat(40);
    let attempted_commit = "3".repeat(40);
    let active = release(&project, &name, &active_commit, "active-web")?;
    let previous = release(&project, &name, &previous_commit, "previous-web")?;
    let attempted = release(&project, &name, &attempted_commit, "attempted-web")?;
    let state = project.join("state.json");
    fs::write(project.join("lock"), "Existing lock\n")?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(project.join("lock"))?;
    lock.try_lock()?;
    let before_clone = tree(&fixture.clone)?;

    fs::write(
        &state,
        serde_json::to_vec(&json!({"active": active, "previous": previous}))?,
    )?;
    let before = tree(&fixture.xdg)?;
    let report = success(fixture.cli()?.args(["--dry-run", "rollback"]).output()?)?;
    assert_contains_all(&report, &[&previous_commit, "previous-web"]);
    assert!(!report.contains("active-web"));
    assert_eq!(tree(&fixture.xdg)?, before);
    assert_eq!(tree(&fixture.clone)?, before_clone);

    fs::write(
        &state,
        serde_json::to_vec(&json!({
            "active": active,
            "previous": previous,
            "attempt": {"target": attempted, "phase": "démarrage et contrôles de santé"}
        }))?,
    )?;
    let before = tree(&fixture.xdg)?;
    let report = success(fixture.cli()?.args(["rollback", "--dry-run"]).output()?)?;
    assert_contains_all(&report, &[&active_commit, "active-web"]);
    assert!(!report.contains("previous-web"));
    assert!(!report.contains("attempted-web"));
    assert_eq!(tree(&fixture.xdg)?, before);
    assert_eq!(tree(&fixture.clone)?, before_clone);
    assert!(
        fixture
            .docker_calls()?
            .lines()
            .all(|action| action == "config")
    );

    let sensitive = "private-json-value";
    let base = project
        .join("releases")
        .join(active["id"].as_str().unwrap());
    let compose_calls = fixture.docker_calls()?;
    for path in [base.join("services.json"), base.join("pins.json"), state] {
        let original = fs::read(&path)?;
        fs::write(&path, serde_json::to_vec(sensitive)?)?;
        let before = tree(&fixture.xdg)?;
        assert_private_data_error(
            fixture.cli()?.args(["rollback", "--dry-run"]).output()?,
            path.file_name().unwrap().to_str().unwrap(),
            sensitive,
        )?;
        assert_eq!(tree(&fixture.xdg)?, before);
        assert_eq!(fixture.docker_calls()?, compose_calls);
        fs::write(path, original)?;
    }
    Ok(())
}

#[test]
fn recorded_releases_are_selected_and_previewed_without_writes() -> Result<()> {
    let fixture = Fixture::new()?;
    let (name, project) = fixture.project();
    let commits = ["1", "2", "3"].map(|digit| digit.repeat(40));
    let [newest, active, oldest] = [
        release(&project, &name, &commits[0], "newest-web")?,
        release(&project, &name, &commits[1], "active-web")?,
        release(&project, &name, &commits[2], "oldest-web")?,
    ];
    fs::create_dir(project.join("releases/abandoned-attempt"))?;
    let state = project.join("state.json");
    fs::write(
        &state,
        serde_json::to_vec(&json!({
            "active": active,
            "previous": newest,
            "history": [newest, active, oldest],
        }))?,
    )?;
    let before = tree(&fixture.xdg)?;

    let report = success(
        fixture
            .cli()?
            .args(["rollback", "--dry-run", &commits[2][..8]])
            .output()?,
    )?;
    assert_contains_all(&report, &[&commits[2], "oldest-web", "requested release"]);
    let report = success(
        fixture
            .cli()?
            .args(["rollback", "--dry-run", newest["id"].as_str().unwrap()])
            .output()?,
    )?;
    assert_contains_all(&report, &[&commits[0], "newest-web"]);
    let error = failure(
        fixture
            .cli()?
            .args(["rollback", "--dry-run", "4444"])
            .output()?,
    )?;
    assert_contains_all(&error, &["unknown release", "4444"]);

    let report = success(fixture.cli()?.args(["prune", "--dry-run"]).output()?)?;
    assert_contains_all(&report, &["abandoned-attempt"]);
    assert!(!report.contains(&commits[2][..12]));
    let report = success(
        fixture
            .cli()?
            .args(["--dry-run", "prune", "--keep", "1"])
            .output()?,
    )?;
    assert_contains_all(&report, &["abandoned-attempt", &commits[2][..12]]);
    assert!(!report.contains(&commits[0][..12]));
    assert!(!report.contains(&commits[1][..12]));

    success(fixture.cli()?.args(["down", "--dry-run"]).output()?)?;
    assert_eq!(tree(&fixture.xdg)?, before);
    assert!(
        fixture
            .docker_calls()?
            .lines()
            .all(|action| action == "config")
    );

    // After a stop, the plain rollback restarts the last healthy release.
    fs::write(
        &state,
        serde_json::to_vec(&json!({
            "active": active,
            "previous": newest,
            "history": [newest, active, oldest],
            "stopped": true,
        }))?,
    )?;
    let report = success(fixture.cli()?.args(["rollback", "--dry-run"]).output()?)?;
    assert_contains_all(&report, &[&commits[1], "active-web", "after a stop"]);
    Ok(())
}

#[test]
fn rollback_dry_run_without_a_target_does_not_create_state() -> Result<()> {
    let fixture = Fixture::new()?;
    let before = tree(&fixture.clone)?;
    failure(fixture.cli()?.args(["rollback", "--dry-run"]).output()?)?;
    failure(fixture.cli()?.args(["down", "--dry-run"]).output()?)?;
    success(fixture.cli()?.args(["prune", "--dry-run"]).output()?)?;
    success(fixture.cli()?.arg("releases").output()?)?;
    assert!(!fixture.xdg.try_exists()?);
    assert_eq!(tree(&fixture.clone)?, before);
    assert!(fixture.docker_calls()?.is_empty());
    Ok(())
}

#[test]
fn check_keeps_validating_compose_with_dry_run() -> Result<()> {
    let fixture = Fixture::new()?;
    fs::write(
        fixture.clone.join("deploykit.toml"),
        "version = 1\ncompose_files = [\"compose.yaml\"]\n",
    )?;
    fs::write(
        fixture.clone.join("compose.yaml"),
        r#"{"services":{"check-web":{"image":"scratch"}}}"#,
    )?;
    let before = tree(&fixture.clone)?;
    let usual = success(fixture.cli()?.arg("check").output()?)?;
    let flagged = success(fixture.cli()?.args(["check", "--dry-run"]).output()?)?;
    assert_contains_all(&flagged, &["check-web"]);
    assert_eq!(usual, flagged);
    assert_eq!(fixture.docker_calls()?, "config\nconfig\n");
    assert_eq!(tree(&fixture.clone)?, before);
    assert!(!fixture.xdg.try_exists()?);
    Ok(())
}

const CONFIG: &str = "version = 1\ncompose_files = [\"c.json\"]\n";
const MODEL: &str = r#"{"services":{"web":{"image":"scratch"}}}"#;

#[test]
fn a_clone_remembers_its_environment_and_its_compose_project() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.git(&["init", "-q"])?;
    fs::write(fixture.clone.join("deploykit.toml"), CONFIG)?;
    fs::write(fixture.clone.join("c.json"), MODEL)?;
    fixture.commit("first")?;
    let (derived, _) = fixture.project();
    // The fixture names its environment; here the clone decides.
    let cli = || -> Result<Command> {
        let mut command = fixture.cli()?;
        command.env_remove("DEPLOYKIT_ENV");
        Ok(command)
    };
    let run = |args: &[&str]| -> Result<Output> { Ok(cli()?.args(args).output()?) };

    assert_contains_all(&success(run(&["env"])?)?, &["local", &derived]);
    let simulated = success(run(&["--dry-run", "env", "prod", "--project", "shop"])?)?;
    assert_contains_all(&simulated, &["prod", "shop"]);
    assert_contains_all(&success(run(&["env"])?)?, &["local", &derived]);
    assert!(failure(run(&["env", "prod", "--project", "Shop!"])?)?.contains("Shop!"));
    assert!(!failure(run(&["env", "Prod"])?)?.is_empty());

    success(run(&["env", "prod", "--project", "shop"])?)?;
    let shown = success(run(&["env"])?)?;
    assert_contains_all(&shown, &["Environment: prod", "Compose project: shop"]);
    let report = success(run(&["deploy", "--dry-run"])?)?;
    assert_contains_all(&report, &["Environment: prod", "Compose project: shop"]);
    // Another environment of the same clone keeps a name of its own.
    let demo = success(run(&["--env", "demo", "deploy", "--dry-run"])?)?;
    assert_contains_all(&demo, &["Environment: demo", "Compose project: app-demo-"]);

    // A copy of the clone cannot take the same Compose project.
    let copy = fixture.clone.with_file_name("copy");
    fs::create_dir(&copy)?;
    let elsewhere =
        |args: &[&str]| -> Result<Output> { Ok(cli()?.current_dir(&copy).args(args).output()?) };
    success(
        fixture
            .command("git")
            .current_dir(&copy)
            .args(["init", "-q"])
            .output()?,
    )?;
    let refused = failure(elsewhere(&["env", "prod", "--project", "shop"])?)?;
    assert_contains_all(&refused, &["shop", &fixture.clone.display().to_string()]);

    // Leaving the environment gives the name back.
    assert_contains_all(&success(run(&["env", "preprod"])?)?, &["app-preprod-"]);
    assert_contains_all(&success(run(&["env"])?)?, &["preprod", "app-preprod-"]);
    success(elsewhere(&["env", "prod", "--project", "shop"])?)?;
    Ok(())
}

#[test]
fn deploy_uses_the_untracked_configuration_of_the_clone() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.git(&["init", "-q"])?;
    fs::write(fixture.clone.join("c.json"), MODEL)?;
    let commit = fixture.commit("without configuration")?;
    fs::write(fixture.clone.join("deploykit.toml"), CONFIG)?;
    let before = tree(&fixture.clone)?;
    let report = success(fixture.cli()?.args(["deploy", "--dry-run"]).output()?)?;
    assert_contains_all(
        &report,
        &["does not contain deploykit.toml", &commit, "web"],
    );
    assert_eq!(tree(&fixture.clone)?, before);
    Ok(())
}

#[test]
fn a_branch_name_designates_the_branch_of_origin() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.git(&["init", "-q", "-b", "main"])?;
    fs::write(fixture.clone.join("deploykit.toml"), CONFIG)?;
    fs::write(fixture.clone.join("c.json"), MODEL)?;
    let local = fixture.commit("local")?;
    let origin = fixture.clone.with_file_name("origin.git");
    let origin_url = origin.display().to_string();
    fixture.git(&["init", "-q", "--bare", "-b", "main", &origin_url])?;
    fixture.git(&["remote", "add", "origin", &origin_url])?;
    fixture.git(&["push", "-q", "origin", "main"])?;

    // The remote branch advances without this clone knowing it.
    let other = fixture.clone.with_file_name("other");
    fixture.git(&["clone", "-q", &origin_url, &other.display().to_string()])?;
    fs::write(other.join("page"), "new")?;
    let in_other = |args: &[&str]| -> Result<String> {
        success(
            fixture
                .command("git")
                .current_dir(&other)
                .args(args)
                .output()?,
        )
    };
    in_other(&["add", "page"])?;
    in_other(&[
        "-c",
        "user.name=Deploykit Tests",
        "-c",
        "user.email=deploykit@example.invalid",
        "commit",
        "-qm",
        "remote",
    ])?;
    let remote = in_other(&["rev-parse", "HEAD"])?.trim().to_owned();
    in_other(&["push", "-q", "origin", "HEAD:main"])?;

    // A simulation fetches nothing and reads the references it already has.
    let preview = success(
        fixture
            .cli()?
            .args(["deploy", "main", "--dry-run"])
            .output()?,
    )?;
    assert_contains_all(&preview, &[&local]);
    // A deployment fetches first. The Docker stand-in then refuses to build.
    let attempt = fixture.cli()?.args(["deploy", "main"]).output()?;
    assert!(!attempt.status.success());
    assert_contains_all(&String::from_utf8_lossy(&attempt.stdout), &[&remote]);
    // HEAD stays the commit of the clone.
    let head = fixture.cli()?.args(["deploy"]).output()?;
    assert_contains_all(&String::from_utf8_lossy(&head.stdout), &[&local]);
    Ok(())
}

#[test]
fn compose_passes_its_arguments_to_the_project() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.git(&["init", "-q"])?;
    fs::write(fixture.clone.join("deploykit.toml"), CONFIG)?;
    fs::write(fixture.clone.join("c.json"), MODEL)?;
    let (name, _) = fixture.project();
    let simulated = success(
        fixture
            .cli()?
            .args(["--dry-run", "compose", "run", "--rm", "web", "sh"])
            .output()?,
    )?;
    assert_contains_all(&simulated, &["docker compose run --rm web sh", &name]);
    assert!(fixture.docker_calls()?.is_empty());

    let docker = fixture.bin.join("docker");
    fs::write(
        &docker,
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$DEPLOYKIT_TEST_DOCKER_LOG\"\n",
    )?;
    success(
        fixture
            .cli()?
            .args(["compose", "run", "--rm", "web", "sh", "-c", "exit 0"])
            .output()?,
    )?;
    let calls = fixture.docker_calls()?;
    let file = fixture.clone.join("c.json").display().to_string();
    assert_contains_all(
        &calls,
        &[
            &format!("compose -p {name} "),
            &file,
            "run --rm web sh -c exit 0",
        ],
    );
    Ok(())
}
