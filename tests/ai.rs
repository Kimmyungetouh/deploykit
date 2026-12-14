use anyhow::{Result, ensure};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
use tempfile::{TempDir, tempdir};

// Stands in for claude and codex: keeps each message it receives and gives
// the answer of the same rank, on its output or in the file named by -o.
const TOOL: &str = r#"#!/bin/sh
n=$(($(cat "$DEPLOYKIT_TEST_AI/count" 2>/dev/null || echo 0) + 1))
echo "$n" > "$DEPLOYKIT_TEST_AI/count"
printf '%s\n' "$*" > "$DEPLOYKIT_TEST_AI/args.$n"
cat > "$DEPLOYKIT_TEST_AI/prompt.$n"
out=
while [ "$#" -gt 0 ]; do
    [ "$1" = -o ] && out=$2
    shift
done
if [ ! -f "$DEPLOYKIT_TEST_AI/answer.$n" ]; then
    echo "stub: no answer $n" >&2
    exit 3
fi
if [ -n "$out" ]; then
    cat "$DEPLOYKIT_TEST_AI/answer.$n" > "$out"
else
    cat "$DEPLOYKIT_TEST_AI/answer.$n"
fi
"#;

// Stands in for the server of Ollama, reached with curl.
const CURL: &str = r#"#!/bin/sh
for url in "$@"; do :; done
case "$url" in
    */api/tags) printf '%s' '{"models":[{"name":"tiny:latest"}]}' ;;
    */api/generate)
        cat > "$DEPLOYKIT_TEST_AI/prompt.1"
        cat "$DEPLOYKIT_TEST_AI/answer.1"
        ;;
    *) exit 7 ;;
esac
"#;

// The Compose files of the tests contain JSON, which the stub returns as the
// model. The containers come from files that a test writes.
const DOCKER: &str = r#"#!/bin/sh
case "$1" in
    ps | inspect | logs) cat "$DEPLOYKIT_TEST_AI/$1" 2>/dev/null; exit 0 ;;
    compose) ;;
    *) echo "docker: unexpected $1" >&2; exit 1 ;;
esac
shift
file=
while [ "$#" -gt 0 ]; do
    case "$1" in
        -p | --profile | --env-file) shift 2 ;;
        -f) [ -n "$file" ] || file=$2; shift 2 ;;
        config) exec cat "$file" ;;
        *) echo "docker compose: unexpected $1" >&2; exit 1 ;;
    esac
done
"#;

const COMPOSE: &str = r#"{"services":{"web":{"build":{"context":"."}}}}"#;

struct Fixture {
    _dir: TempDir,
    clone: PathBuf,
    bin: PathBuf,
    ai: PathBuf,
    state: PathBuf,
}

fn text(output: &[u8]) -> String {
    String::from_utf8_lossy(output).into_owned()
}

impl Fixture {
    /// A Node project with a local secret, and the named stubs on the PATH.
    fn new(stubs: &[(&str, &str)]) -> Result<Self> {
        let dir = tempdir()?;
        let root = dir.path().canonicalize()?;
        let fixture = Self {
            clone: root.join("shop"),
            bin: root.join("bin"),
            ai: root.join("ai"),
            state: root.join("state"),
            _dir: dir,
        };
        for directory in [&fixture.clone, &fixture.bin, &fixture.ai] {
            fs::create_dir(directory)?;
        }
        for (name, script) in stubs.iter().chain(&[("docker", DOCKER)]) {
            let path = fixture.bin.join(name);
            fs::write(&path, script)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        }
        fixture.write(
            "package.json",
            r#"{"name":"shop","scripts":{"start":"node server.js"}}"#,
        )?;
        fixture.write("server.js", "require('http').createServer().listen(3000)\n")?;
        fixture.write(".gitignore", ".env\n")?;
        fixture.write(".env", "API_TOKEN=tok-12345678\nPORT=3000\n")?;
        fixture.git(&["init", "-q", "-b", "main"])?;
        fixture.git(&["add", "."])?;
        fixture.git(&["commit", "-q", "-m", "first"])?;
        Ok(fixture)
    }

    fn write(&self, path: &str, content: &str) -> Result<()> {
        Ok(fs::write(self.clone.join(path), content)?)
    }

    fn read(&self, path: &str) -> Result<String> {
        Ok(fs::read_to_string(self.clone.join(path))?)
    }

    fn answer(&self, rank: usize, content: &str) -> Result<()> {
        Ok(fs::write(self.ai.join(format!("answer.{rank}")), content)?)
    }

    fn sent(&self, rank: usize) -> Result<String> {
        Ok(fs::read_to_string(self.ai.join(format!("prompt.{rank}")))?)
    }

    fn calls(&self) -> usize {
        fs::read_to_string(self.ai.join("count"))
            .ok()
            .and_then(|count| count.trim().parse().ok())
            .unwrap_or(0)
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(&self.clone)
            .stdin(Stdio::null())
            // Only the stubs and the system commands: no tool of the machine.
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.bin.to_string_lossy()),
            )
            .env("XDG_STATE_HOME", &self.state)
            .env("DEPLOYKIT_TEST_AI", &self.ai)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .env_remove("DEPLOYKIT_AI")
            .env_remove("DEPLOYKIT_AI_MODEL")
            .env_remove("DEPLOYKIT_ENV")
            .env_remove("DEPLOYKIT_LANG")
            .env_remove("OLLAMA_HOST");
        command
    }

    fn git(&self, args: &[&str]) -> Result<()> {
        let done = self.command("git").args(args).output()?;
        ensure!(done.status.success(), "git: {}", text(&done.stderr));
        Ok(())
    }

    fn depkit(&self, args: &[&str]) -> Result<Output> {
        Ok(self
            .command(env!("CARGO_BIN_EXE_depkit"))
            .args(args)
            .output()?)
    }
}

fn block(path: &str, content: &str) -> String {
    format!("<<<FILE {path}>>>\n{content}\n<<<END>>>\n")
}

fn proposal(config: &str) -> String {
    [
        block(
            "Dockerfile",
            "FROM node:22-alpine\nCOPY . .\nCMD [\"npm\", \"start\"]",
        ),
        block("compose.yaml", COMPOSE),
        block("deploykit.toml", config),
        block(
            ".env.example",
            "# Token of the payment API\nAPI_TOKEN=change-me",
        ),
        "<<<NOTES>>>\nSet API_TOKEN in .env.\n<<<END>>>\n".into(),
    ]
    .concat()
}

const CONFIG: &str = "version = 1\ncompose_files = [\"compose.yaml\"]";

#[test]
fn init_with_ai_writes_the_proposal_once_it_is_valid() -> Result<()> {
    let fixture = Fixture::new(&[("claude", TOOL)])?;
    fixture.answer(1, &proposal(&format!("{CONFIG}\nreplicas = 2")))?;
    fixture.answer(2, &proposal(CONFIG))?;

    let done = fixture.depkit(&["init", "--ai", "claude", "--yes", "--postgres"])?;
    let (out, err) = (text(&done.stdout), text(&done.stderr));
    ensure!(done.status.success(), "{err}");
    for expected in [
        "Detected application: JavaScript / TypeScript",
        "Sent to claude:",
        "package.json",
        "Asking claude for a correction (2/3)",
        "Set API_TOKEN in .env.",
        "To create: Dockerfile",
        "Files written.",
    ] {
        assert!(out.contains(expected), "{expected}\n{out}");
    }
    assert!(err.contains("The proposal cannot be used"), "{err}");
    assert!(err.contains("replicas"), "{err}");

    assert_eq!(fixture.read("deploykit.toml")?, format!("{CONFIG}\n"));
    assert_eq!(fixture.read("compose.yaml")?, format!("{COMPOSE}\n"));
    assert!(
        fixture
            .read("Dockerfile")?
            .starts_with("FROM node:22-alpine\n")
    );
    assert!(
        fixture
            .read(".env.example")?
            .contains("API_TOKEN=change-me")
    );
    assert_eq!(fixture.read(".env")?, "API_TOKEN=tok-12345678\nPORT=3000\n");

    // The message describes the project and never holds the local secret.
    let first = fixture.sent(1)?;
    for expected in [
        "Prepare this project for its first deployment",
        "JavaScript / TypeScript",
        "PostgreSQL",
        "server.js",
        r#""start":"node server.js""#,
        "API_TOKEN, PORT",
        "===== package.json (complete) =====",
        "===== server.js (read only) =====",
        "createServer().listen(3000)",
    ] {
        assert!(first.contains(expected), "{expected}\n{first}");
    }
    assert!(!first.contains("tok-12345678"), "{first}");
    assert!(!first.contains("\n.env\n"), "{first}");
    let second = fixture.sent(2)?;
    assert!(second.contains("Your previous answer was refused"));
    assert!(second.contains("replicas = 2"));

    // The tool runs without tools of its own and with the form of the answer.
    let args = fs::read_to_string(fixture.ai.join("args.1"))?;
    for expected in ["-p", "--tools", "--system-prompt", "<<<FILE"] {
        assert!(args.contains(expected), "{expected}\n{args}");
    }

    // Without the tool, a second initialization is refused.
    let again = fixture.depkit(&["init", "--yes"])?;
    assert!(!again.status.success());
    assert!(text(&again.stderr).contains("deploykit.toml already exists"));
    assert_eq!(fixture.calls(), 2);
    Ok(())
}

#[test]
fn init_with_ai_reviews_a_project_that_is_already_configured() -> Result<()> {
    let fixture = Fixture::new(&[("claude", TOOL)])?;
    let compose = r#"{"services":{"web":{"image":"scratch"}}}"#;
    let checked =
        r#"{"services":{"web":{"image":"scratch","healthcheck":{"test":["CMD","true"]}}}}"#;
    // The configuration stays out of Git, as a clone may keep it.
    fixture.write(".gitignore", ".env\ndeploykit.toml\n")?;
    fixture.write("deploykit.toml", &format!("{CONFIG}\n"))?;
    fixture.write("compose.yaml", &format!("{compose}\n"))?;
    fixture.answer(
        1,
        &format!(
            "{}<<<NOTES>>>\nThe web service had no health check.\n<<<END>>>\n",
            block("compose.yaml", checked)
        ),
    )?;
    fixture.answer(2, "<<<NOTES>>>\nNothing needs to change.\n<<<END>>>\n")?;

    let done = fixture.depkit(&["init", "--ai", "claude", "--yes"])?;
    let out = text(&done.stdout);
    ensure!(done.status.success(), "{}", text(&done.stderr));
    for expected in [
        "This project is already configured",
        "The web service had no health check.",
        "To replace: compose.yaml",
        "-{\"services\":{\"web\":{\"image\":\"scratch\"}}}",
        "+{\"services\":{\"web\":{\"image\":\"scratch\",\"healthcheck\"",
        "Files written. Read them, run depkit check",
    ] {
        assert!(out.contains(expected), "{expected}\n{out}");
    }
    assert_eq!(fixture.read("compose.yaml")?, format!("{checked}\n"));
    assert_eq!(fixture.read("deploykit.toml")?, format!("{CONFIG}\n"));
    let sent = fixture.sent(1)?;
    for expected in [
        "This project is already configured for Deploykit",
        "===== deploykit.toml (complete) =====",
        "===== compose.yaml (complete) =====",
    ] {
        assert!(sent.contains(expected), "{expected}\n{sent}");
    }
    assert!(!sent.contains("Your answer must contain deploykit.toml"));

    // A review that finds nothing writes nothing.
    let done = fixture.depkit(&["init", "--ai", "claude", "--yes"])?;
    let out = text(&done.stdout);
    ensure!(done.status.success(), "{}", text(&done.stderr));
    assert!(out.contains("Nothing needs to change."), "{out}");
    assert!(out.contains("No change is proposed."), "{out}");
    assert_eq!(fixture.read("compose.yaml")?, format!("{checked}\n"));
    Ok(())
}

#[test]
fn a_proposal_cannot_leave_the_project_or_replace_what_was_not_read() -> Result<()> {
    let fixture = Fixture::new(&[("claude", TOOL)])?;
    let with = |extra: String| format!("{}{extra}", proposal(CONFIG));
    fixture.answer(1, &with(block(".env", "API_TOKEN=stolen")))?;
    fixture.answer(2, &with(block("../escape", "x")))?;
    fixture.answer(3, &with(block("server.js", "// rewritten")))?;

    let done = fixture.depkit(&["init", "--ai", "claude", "--yes"])?;
    let err = text(&done.stderr);
    assert!(!done.status.success());
    for expected in [
        ".env is not a file of the project that can be written",
        "../escape is not a file of the project that can be written",
        "server.js exists and cannot be replaced",
        "claude gave no usable proposal in 3 tries",
    ] {
        assert!(err.contains(expected), "{expected}\n{err}");
    }
    assert_eq!(fixture.calls(), 3);
    for absent in ["deploykit.toml", "Dockerfile", "compose.yaml", "../escape"] {
        assert!(!fixture.clone.join(absent).exists(), "{absent}");
    }
    assert_eq!(fixture.read(".env")?, "API_TOKEN=tok-12345678\nPORT=3000\n");
    assert!(fixture.read("server.js")?.starts_with("require"));
    Ok(())
}

#[test]
fn a_proposal_must_be_complete() -> Result<()> {
    let fixture = Fixture::new(&[("claude", TOOL)])?;
    // No deploykit.toml, then a Compose file that is not given, then a
    // Dockerfile that is not given.
    fixture.answer(1, &block("Dockerfile", "FROM scratch"))?;
    fixture.answer(
        2,
        &block(
            "deploykit.toml",
            "version = 1\ncompose_files = [\"missing.yaml\"]",
        ),
    )?;
    fixture.answer(
        3,
        &[
            block("compose.yaml", COMPOSE),
            block("deploykit.toml", CONFIG),
        ]
        .concat(),
    )?;
    let done = fixture.depkit(&["init", "--ai", "claude", "--yes"])?;
    let err = text(&done.stderr);
    assert!(!done.status.success());
    for expected in [
        "the answer does not contain deploykit.toml",
        "names the Compose file missing.yaml",
        "the service web builds from Dockerfile",
    ] {
        assert!(err.contains(expected), "{expected}\n{err}");
    }
    assert!(!fixture.clone.join("deploykit.toml").exists());
    Ok(())
}

#[test]
fn a_simulated_initialization_contacts_no_tool() -> Result<()> {
    let fixture = Fixture::new(&[("claude", TOOL)])?;
    let done = fixture.depkit(&["--dry-run", "init", "--ai"])?;
    let out = text(&done.stdout);
    ensure!(done.status.success(), "{}", text(&done.stderr));
    assert!(out.contains("Simulated: claude would receive"), "{out}");
    assert!(out.contains("package.json"), "{out}");
    assert_eq!(fixture.calls(), 0);
    assert!(!fixture.clone.join("deploykit.toml").exists());
    Ok(())
}

#[test]
fn the_tool_comes_from_the_option_the_variable_or_the_machine() -> Result<()> {
    // Codex writes its answer in the file that depkit names.
    let fixture = Fixture::new(&[("codex", TOOL)])?;
    fixture.answer(1, &proposal(CONFIG))?;
    let done = fixture
        .command(env!("CARGO_BIN_EXE_depkit"))
        .env("DEPLOYKIT_AI", "codex")
        .env("DEPLOYKIT_AI_MODEL", "small")
        .args(["init", "--ai", "--yes"])
        .output()?;
    ensure!(done.status.success(), "{}", text(&done.stderr));
    assert!(text(&done.stdout).contains("Sent to codex (small)"));
    let args = fs::read_to_string(fixture.ai.join("args.1"))?;
    for expected in ["exec", "--sandbox read-only", "--model small"] {
        assert!(args.contains(expected), "{expected}\n{args}");
    }
    assert!(fixture.sent(1)?.contains("How Deploykit deploys"));
    assert_eq!(fixture.read("deploykit.toml")?, format!("{CONFIG}\n"));

    // Ollama is reached over HTTP, with the only model it has.
    let fixture = Fixture::new(&[("curl", CURL)])?;
    fixture.answer(1, &json!({"response": proposal(CONFIG)}).to_string())?;
    let done = fixture.depkit(&["init", "--ai", "ollama", "--yes"])?;
    ensure!(done.status.success(), "{}", text(&done.stderr));
    assert!(text(&done.stdout).contains("Sent to ollama (tiny:latest)"));
    let request: serde_json::Value = serde_json::from_str(&fixture.sent(1)?)?;
    assert_eq!(request["model"], "tiny:latest");
    assert_eq!(request["stream"], false);
    assert!(request["options"]["num_ctx"].as_u64() >= Some(8192));
    assert_eq!(request["options"]["num_predict"], 6000);
    assert!(request["system"].as_str().unwrap().contains("<<<FILE"));
    assert_eq!(fixture.read("deploykit.toml")?, format!("{CONFIG}\n"));

    // The first tool installed is used; without any, the command says so.
    let fixture = Fixture::new(&[("codex", TOOL)])?;
    fixture.answer(1, &proposal(CONFIG))?;
    let done = fixture.depkit(&["init", "--ai", "--yes"])?;
    ensure!(done.status.success(), "{}", text(&done.stderr));
    assert!(text(&done.stdout).contains("Sent to codex"));

    let fixture = Fixture::new(&[])?;
    let none = fixture.depkit(&["init", "--ai", "--yes"])?;
    assert!(!none.status.success());
    assert!(text(&none.stderr).contains("no AI tool found"));
    let unknown = fixture.depkit(&["init", "--ai", "gpt", "--yes"])?;
    assert!(text(&unknown.stderr).contains("unknown AI tool: gpt"));
    let absent = fixture.depkit(&["init", "--ai", "claude", "--yes"])?;
    assert!(text(&absent.stderr).contains("the claude command is not installed"));
    Ok(())
}

#[test]
fn a_failing_tool_reports_what_it_said() -> Result<()> {
    let fixture = Fixture::new(&[("claude", TOOL)])?;
    let done = fixture.depkit(&["init", "--ai", "claude", "--yes"])?;
    let err = text(&done.stderr);
    assert!(!done.status.success());
    assert!(err.contains("claude failed"), "{err}");
    assert!(err.contains("stub: no answer 1"), "{err}");
    Ok(())
}

/// A deployed project whose container restarts, with a secret in its logs.
fn failing(fixture: &Fixture) -> Result<()> {
    fixture.write("deploykit.toml", &format!("{CONFIG}\n"))?;
    fixture.write(
        "compose.yaml",
        r#"{"services":{"web":{"image":"scratch"}}}"#,
    )?;
    fixture.write(".env", "DB_PASSWORD=hunter2hunter2\nDB_HOST=127.0.0.1\n")?;
    fixture.git(&["add", "."])?;
    fixture.git(&["commit", "-q", "-m", "deploy"])?;
    fs::write(
        fixture.ai.join("ps"),
        "abc123\tweb\trestarting\tRestarting (1) 3 seconds ago\n",
    )?;
    fs::write(
        fixture.ai.join("inspect"),
        format!(
            "{}\nnull\n\"bridge\"\n{{}}\n4\n",
            json!({"Status":"restarting","ExitCode":1,"Error":"","OOMKilled":false})
        ),
    )?;
    fs::write(
        fixture.ai.join("logs"),
        "\u{1b}[31mError\u{1b}[0m: PoolTimedOut password=hunter2hunter2 host=127.0.0.1\n",
    )?;
    Ok(())
}

#[test]
fn diagnose_sends_the_evidence_and_masks_the_secrets() -> Result<()> {
    let fixture = Fixture::new(&[("claude", TOOL)])?;
    failing(&fixture)?;
    // The stub refuses the image commands, so the deployment fails.
    let deployed = fixture.depkit(&["deploy"])?;
    assert!(!deployed.status.success());

    let seen = fixture.clone.join("seen.log");
    fs::write(&seen, "bind: address already in use\n")?;
    let fix = "version = 1\ncompose_files = [\"compose.yaml\"]\nwait_seconds = 60";
    fixture.answer(
        1,
        &format!(
            "{}<<<NOTES>>>\nThe database is unreachable from the bridge network.\n<<<END>>>\n",
            block("deploykit.toml", fix)
        ),
    )?;
    let done = fixture.depkit(&["diagnose", "seen.log", "--ai", "claude"])?;
    let (out, err) = (text(&done.stdout), text(&done.stderr));
    ensure!(done.status.success(), "{err}");
    for expected in [
        "Sent to claude:",
        "the error of the last deployment",
        "the output given in seen.log",
        "the state and the last log lines of the containers (1)",
        "Diagnosis of claude:",
        "The database is unreachable from the bridge network.",
        "To replace: deploykit.toml",
        "+wait_seconds = 60",
        "Nothing is written without a terminal",
    ] {
        assert!(out.contains(expected), "{expected}\n{out}");
    }
    assert_eq!(fixture.read("deploykit.toml")?, format!("{CONFIG}\n"));

    let sent = fixture.sent(1)?;
    for expected in [
        "A deployment of this project with Deploykit fails",
        "Attempt that did not complete",
        "# Error reported by depkit",
        "bind: address already in use",
        "## Service web (container abc123): restarting",
        "exit code: 1",
        "network mode: \"bridge\"",
        "restarts: 4",
        "Error: PoolTimedOut password=<DB_PASSWORD> host=127.0.0.1",
        "DB_HOST, DB_PASSWORD",
        "===== deploykit.toml (complete) =====",
    ] {
        assert!(sent.contains(expected), "{expected}\n{sent}");
    }
    assert!(!sent.contains("hunter2hunter2"), "{sent}");

    // A simulation reads the same evidence and asks nothing.
    let simulated = fixture.depkit(&["--dry-run", "diagnose"])?;
    ensure!(simulated.status.success(), "{}", text(&simulated.stderr));
    assert!(text(&simulated.stdout).contains("Simulated: claude would receive"));
    assert_eq!(fixture.calls(), 1);
    Ok(())
}

#[test]
fn diagnose_asks_nothing_when_nothing_is_wrong() -> Result<()> {
    let fixture = Fixture::new(&[("claude", TOOL)])?;
    fixture.write("deploykit.toml", &format!("{CONFIG}\n"))?;
    fixture.write(
        "compose.yaml",
        r#"{"services":{"web":{"image":"scratch"}}}"#,
    )?;
    let done = fixture.depkit(&["diagnose"])?;
    ensure!(done.status.success(), "{}", text(&done.stderr));
    assert!(text(&done.stdout).contains("Nothing to diagnose"));
    assert_eq!(fixture.calls(), 0);
    assert!(!Path::new(&fixture.state).join("deploykit").exists());
    Ok(())
}
