//! Asks an AI tool of the machine for deployment files.
//!
//! The tool receives text and returns text. Deploykit chooses what is sent,
//! hides the secrets it knows, checks the answer and writes the files itself.

use crate::{
    cli::{self, confirm, interactive},
    compose::Compose,
    config::{self, Settings, local_path},
    lang::{self, msg, say, tr, warning},
    process::{command, exchange, git, on_path, step},
    state::Project,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, OpenOptions, Permissions},
    io::Write,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};

/// Most tokens that a model of Ollama may write in one answer.
const OLLAMA_ANSWER: usize = 6000;
/// How many times a tool is asked before its proposal is given up.
const ATTEMPTS: usize = 3;
/// Largest part of one file that is sent, and of all the files together.
const FILE_LIMIT: usize = 12_000;
const FILES_LIMIT: usize = 90_000;
const LISTED: usize = 400;
/// How many source files show how the application starts, and how much of each.
const SOURCES: usize = 10;
const SOURCE_LIMIT: usize = 6000;
/// Largest file a tool may propose, and how many.
const PROPOSED_LIMIT: usize = 200_000;
const PROPOSED_FILES: usize = 20;

const FORM: &str = r#"You are the deployment assistant of Deploykit (the depkit command), a tool that deploys a Git commit of a project on one server with Docker Compose. You receive facts about a project and you answer with files for it. You cannot run commands or read other files: work only from what the message contains, and say in the notes what you could not determine.

Answer in exactly this form and write nothing outside the blocks:

<<<FILE path/relative/to/the/repository>>>
the complete content of the file
<<<END>>>

<<<NOTES>>>
plain text for the person who deploys
<<<END>>>

Give one FILE block per file to create or replace, with its complete content and without Markdown fences. Give exactly one NOTES block, after the files. You may replace an existing file only when the message marks it as complete; the source files marked read only show how the application starts and cannot be replaced. Never write a .env file and never put the value of a secret in a file.

How Deploykit deploys:
- It copies the files that Git tracks at the deployed commit into a release directory and runs Docker Compose there. Untracked files are absent, except the .env file at the root of the clone and the paths listed in runtime_paths, which are linked into the release.
- It builds the images with docker compose build. A Dockerfile can only copy files that Git tracks.
- It runs the optional backup and migration tasks with docker compose run --rm --no-deps, then starts the services with docker compose up -d --wait and waits, for at most wait_seconds, until each of them runs and is healthy.
- A service that keeps running needs a healthcheck that succeeds only when the application answers, written with a program that the image contains.
- Compose receives DEPLOYKIT_ENV, DEPLOYKIT_REVISION and COMPOSE_PROJECT_NAME. Several environments of a project can run on one host: do not set container_name, and publish the web port as "${DEPLOYKIT_BIND:-127.0.0.1}:${DEPLOYKIT_HOST_PORT:-PORT}:PORT".
- Settings and secrets come from the .env file at the root, which the person writes on the server. Reference them with ${NAME} in the Compose file, or pass the whole file to a service with env_file: [{path: ./.env, required: false}]. List every variable in .env.example with a placeholder value and a comment.
- Keep persistent data in named volumes.

deploykit.toml accepts only these keys:
version = 1                               required
compose_files = ["compose.yaml"]          required, relative to the root of the repository, in merge order
compose_files_linux = [], compose_files_macos = []   files added on a host of that system
env_files = []                            Compose interpolation files other than the root .env
runtime_paths = []                        untracked files or directories of the clone to link into each release
services = []                             services to start; by default all those without a profile, except a dedicated task
prepare = ["db"]                          services started before the tasks, for example the database that a migration needs
backup = ["service", "argument"]          one-off task: the service to run, then optional arguments that replace its command
migrate = ["service", "argument"]         same form; a service named alone here is a dedicated task and is not started with the others
wait_seconds = 180                        time limit of the health checks
task_timeout_seconds = 900                optional time limit of each task
"#;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tool {
    Claude,
    Codex,
    Ollama,
}

impl Tool {
    const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::Ollama];

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Ollama => "ollama",
        }
    }
}

pub struct Assistant {
    pub tool: Tool,
    model: Option<String>,
}

/// The last lines of what a command wrote, to explain its failure.
fn last_lines(output: &[u8]) -> String {
    let text = String::from_utf8_lossy(output);
    let lines: Vec<_> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let kept = lines[lines.len().saturating_sub(3)..].join(" · ");
    shorten(&kept, 500).to_owned()
}

/// The longest prefix of `text` that holds at most `limit` bytes.
fn shorten(text: &str, limit: usize) -> &str {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The longest suffix of `text` that holds at most `limit` bytes.
pub fn tail(text: &str, limit: usize) -> &str {
    let mut start = text.len().saturating_sub(limit);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

/// The address of the Ollama server, from the value of `OLLAMA_HOST`.
fn ollama_url(host: Option<&str>) -> String {
    let host = host
        .map(|host| host.trim().trim_end_matches('/'))
        .filter(|host| !host.is_empty())
        .unwrap_or("127.0.0.1");
    let (scheme, address) = host.split_once("://").unwrap_or(("http", host));
    // The address a server listens on is not always one to connect to.
    let address = match address.strip_prefix("0.0.0.0") {
        Some(port) => format!("127.0.0.1{port}"),
        None => address.to_owned(),
    };
    let port = if address.contains(':') { "" } else { ":11434" };
    format!("{scheme}://{address}{port}")
}

fn ollama(path: &str, body: Option<&Value>, seconds: u32) -> Result<Value> {
    let base = ollama_url(env::var("OLLAMA_HOST").ok().as_deref());
    let mut cmd = Command::new("curl");
    cmd.args(["-sS", "--max-time", &seconds.to_string()]);
    let out = match body {
        Some(body) => {
            cmd.args([
                "-H",
                "Content-Type: application/json",
                "--data-binary",
                "@-",
            ]);
            exchange(cmd.arg(format!("{base}{path}")), &serde_json::to_vec(body)?)?
        }
        None => exchange(cmd.arg(format!("{base}{path}")), b"")?,
    };
    ensure!(
        out.status.success(),
        msg!(
            "cannot reach Ollama at {base} (start it with ollama serve): {}",
            "impossible de joindre Ollama sur {base} (le lancer avec ollama serve) : {}",
            last_lines(&out.stderr)
        )
    );
    let reply: Value = serde_json::from_slice(&out.stdout).ok().context(tr(
        "unreadable answer of Ollama",
        "réponse d’Ollama illisible",
    ))?;
    if let Some(error) = reply.get("error").and_then(Value::as_str) {
        bail!("Ollama: {error}");
    }
    Ok(reply)
}

/// The model of Ollama to use when none is named: the only one, or a choice.
fn ollama_model() -> Result<String> {
    let listed = ollama("/api/tags", None, 15)?;
    let names: Vec<_> = listed["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|model| model["name"].as_str())
        .collect();
    match names.as_slice() {
        [] => bail!(tr(
            "Ollama has no model: get one with ollama pull",
            "Ollama n’a aucun modèle : en récupérer un avec ollama pull"
        )),
        [one] => Ok((*one).to_owned()),
        many if interactive() => cli::ask(
            &msg!(
                "Model of Ollama ({})",
                "Modèle d’Ollama ({})",
                many.join(", ")
            ),
            many[0],
        ),
        many => bail!(msg!(
            "Ollama has several models ({}): name one with DEPLOYKIT_AI_MODEL",
            "Ollama a plusieurs modèles ({}) : en nommer un avec DEPLOYKIT_AI_MODEL",
            many.join(", ")
        )),
    }
}

impl Assistant {
    /// `wanted` is the value of `--ai`. Without it, `DEPLOYKIT_AI` names the
    /// tool, then the first one installed is used. A simulation contacts none.
    pub fn find(wanted: Option<&str>, dry_run: bool) -> Result<Self> {
        let named = wanted
            .filter(|name| *name != "auto")
            .map(str::to_owned)
            .or_else(|| env::var("DEPLOYKIT_AI").ok())
            .map(|name| name.trim().to_ascii_lowercase())
            .filter(|name| !name.is_empty());
        let tool = match named {
            Some(name) => Tool::ALL
                .into_iter()
                .find(|tool| tool.name() == name)
                .with_context(|| {
                    msg!(
                        "unknown AI tool: {name} (claude, codex or ollama)",
                        "outil d’IA inconnu : {name} (claude, codex ou ollama)"
                    )
                })?,
            None => Tool::ALL
                .into_iter()
                .find(|tool| on_path(tool.name()))
                .context(tr(
                    "no AI tool found: install Claude Code (claude), Codex (codex) or Ollama, or name one with --ai",
                    "aucun outil d’IA trouvé : installer Claude Code (claude), Codex (codex) ou Ollama, ou en nommer un avec --ai",
                ))?,
        };
        ensure!(
            tool == Tool::Ollama || on_path(tool.name()),
            msg!(
                "the {} command is not installed on this machine",
                "la commande {} n’est pas installée sur cette machine",
                tool.name()
            )
        );
        let mut model = env::var("DEPLOYKIT_AI_MODEL")
            .ok()
            .map(|model| model.trim().to_owned())
            .filter(|model| !model.is_empty());
        if tool == Tool::Ollama && model.is_none() && !dry_run {
            model = Some(ollama_model()?);
        }
        Ok(Self { tool, model })
    }

    pub fn label(&self) -> String {
        match &self.model {
            Some(model) => format!("{} ({model})", self.tool.name()),
            None => self.tool.name().into(),
        }
    }

    fn said(&self, out: Output) -> Result<String> {
        let reason = if out.stderr.iter().any(|byte| !byte.is_ascii_whitespace()) {
            &out.stderr
        } else {
            &out.stdout
        };
        ensure!(
            out.status.success(),
            msg!(
                "{} failed ({}): {}",
                "{} a échoué ({}) : {}",
                self.tool.name(),
                out.status,
                last_lines(reason)
            )
        );
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Sends one message and returns the text of the answer. The tools run in
    /// an empty directory, without the right to write or to run commands.
    fn ask(&self, system: &str, prompt: &str) -> Result<String> {
        let work = tempfile::tempdir()?;
        let answer = match self.tool {
            Tool::Claude => {
                let mut cmd = command(work.path(), "claude");
                cmd.args(["-p", "--output-format", "text", "--tools", ""])
                    .args([
                        "--strict-mcp-config",
                        "--no-session-persistence",
                        "--disable-slash-commands",
                        "--system-prompt",
                        system,
                    ]);
                if let Some(model) = &self.model {
                    cmd.args(["--model", model]);
                }
                self.said(exchange(&mut cmd, prompt.as_bytes())?)?
            }
            Tool::Codex => {
                let file = work.path().join("answer");
                let mut cmd = command(work.path(), "codex");
                cmd.args(["exec", "--sandbox", "read-only", "--skip-git-repo-check"])
                    .args(["--ephemeral", "--color", "never", "-o"])
                    .arg(&file);
                if let Some(model) = &self.model {
                    cmd.args(["--model", model]);
                }
                let message = format!("{system}\n\n{prompt}");
                self.said(exchange(cmd.arg("-"), message.as_bytes())?)?;
                fs::read_to_string(&file).unwrap_or_default()
            }
            Tool::Ollama => {
                // The default context of Ollama is too short for a project, and
                // a small model can write without end.
                let context =
                    ((system.len() + prompt.len()) / 3 + OLLAMA_ANSWER + 1000).clamp(8192, 65536);
                let reply = ollama(
                    "/api/generate",
                    Some(&json!({
                        "model": self.model,
                        "system": system,
                        "prompt": prompt,
                        "stream": false,
                        "options": {
                            "num_ctx": context,
                            "num_predict": OLLAMA_ANSWER,
                            "temperature": 0.2,
                        },
                    })),
                    1800,
                )?;
                ensure!(
                    reply["done_reason"] != "length",
                    msg!(
                        "the answer of {} was cut at its length limit",
                        "la réponse de {} a été coupée à sa limite de longueur",
                        self.label()
                    )
                );
                reply["response"].as_str().unwrap_or_default().to_owned()
            }
        };
        ensure!(
            !answer.trim().is_empty(),
            msg!(
                "{} gave an empty answer",
                "{} a donné une réponse vide",
                self.tool.name()
            )
        );
        Ok(answer)
    }
}

/// The form of the answers, with the language of the notes.
pub fn system() -> String {
    format!("{FORM}\nWrite the notes in {}.\n", tr("English", "French"))
}

#[derive(Debug, Default, PartialEq)]
pub struct Answer {
    pub files: Vec<(String, String)>,
    pub notes: String,
}

/// The path of the file that a line opens, or `None` for the notes.
fn opening(mark: &str) -> Option<Option<String>> {
    if mark == "<<<NOTES>>>" {
        return Some(None);
    }
    let path = mark.strip_prefix("<<<FILE ")?.strip_suffix(">>>")?;
    Some(Some(path.trim().to_owned()))
}

/// Reads the blocks of an answer. An answer without any block is a note. A
/// block also ends where the next one starts, and the notes can end with the
/// answer. A file must be closed: an answer cut short would truncate it.
pub fn parse(text: &str) -> Result<Answer> {
    // Some local models print their reasoning first.
    let text = match text.trim_start().strip_prefix("<think>") {
        Some(rest) => rest.split_once("</think>").map_or(rest, |(_, after)| after),
        None => text,
    };
    let mut answer = Answer::default();
    let mut notes: Vec<String> = Vec::new();
    let mut close = |path: Option<String>, mut lines: Vec<&str>| {
        while lines.last().is_some_and(|line| line.trim().is_empty()) {
            lines.pop();
        }
        let blank = lines
            .iter()
            .take_while(|line| line.trim().is_empty())
            .count();
        lines.drain(..blank);
        if lines.len() >= 2
            && lines[0].trim_start().starts_with("```")
            && lines[lines.len() - 1].trim() == "```"
        {
            lines = lines[1..lines.len() - 1].to_vec();
        }
        match path {
            Some(path) => answer
                .files
                .push((path, format!("{}\n", lines.join("\n").trim_end()))),
            // A local model can leave the mark that ends its reasoning.
            None => notes.push(lines.join("\n").replace("</think>", "\n").trim().to_owned()),
        }
    };
    let mut open: Option<(Option<String>, Vec<&str>)> = None;
    for line in text.lines() {
        let mark = line.trim();
        if let Some(path) = opening(mark) {
            if let Some((former, lines)) = open.take() {
                close(former, lines);
            }
            open = Some((path, Vec::new()));
        } else if mark == "<<<END>>>" {
            if let Some((path, lines)) = open.take() {
                close(path, lines);
            }
        } else if let Some((_, lines)) = &mut open {
            lines.push(line);
        }
    }
    match open {
        Some((None, lines)) => close(None, lines),
        Some((Some(path), _)) => bail!(msg!(
            "the answer stops in the middle of the file {path}",
            "la réponse s’arrête au milieu du fichier {path}"
        )),
        None => (),
    }
    answer.notes = notes.join("\n\n");
    if answer.files.is_empty() && answer.notes.is_empty() {
        answer.notes = text.trim().to_owned();
    }
    Ok(answer)
}

/// The values of the local environment files that must not leave the machine.
#[derive(Default)]
pub struct Secrets {
    names: BTreeSet<String>,
    values: BTreeMap<String, String>,
}

fn sensitive(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    [
        "SECRET",
        "TOKEN",
        "PASS",
        "PWD",
        "KEY",
        "CREDENTIAL",
        "PRIVATE",
        "AUTH",
        "SALT",
        "SIGNATURE",
    ]
    .iter()
    .any(|word| name.contains(word))
}

/// A value too short or too common to be a secret: masking it would only
/// blur the logs.
fn ordinary(value: &str) -> bool {
    const WORDS: &[&str] = &[
        "true",
        "false",
        "none",
        "null",
        "enabled",
        "disabled",
        "localhost",
        "development",
        "production",
    ];
    value.len() < 4
        || WORDS.contains(&value.to_ascii_lowercase().as_str())
        || (value.len() < 6 && value.bytes().all(|byte| byte.is_ascii_digit()))
}

/// A long value without spaces that mixes letters and digits, as generated
/// identifiers do. Addresses and paths are needed to understand a failure.
fn opaque(value: &str) -> bool {
    value.len() >= 24
        && !value.contains(char::is_whitespace)
        && !value.contains("://")
        && !value.starts_with(['/', '.'])
        && value.contains(|c: char| c.is_ascii_alphabetic())
        && value.contains(|c: char| c.is_ascii_digit())
}

/// The password of a URL such as `postgres://user:password@host/base`.
fn url_password(value: &str) -> Option<&str> {
    let (_, rest) = value.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let (user, _) = authority.rsplit_once('@')?;
    let (_, password) = user.split_once(':')?;
    (password.len() >= 3).then_some(password)
}

impl Secrets {
    /// Reads an environment file. A file that is missing adds nothing.
    pub fn read(&mut self, file: &Path) {
        let Ok(content) = fs::read_to_string(file) else {
            return;
        };
        for line in content.lines() {
            let line = line.trim();
            let line = line.strip_prefix("export ").unwrap_or(line);
            let Some((name, value)) = line.split_once('=') else {
                continue;
            };
            let name = name.trim();
            if name.is_empty()
                || name.starts_with('#')
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            {
                continue;
            }
            self.names.insert(name.to_owned());
            let value = value.trim();
            let value = match value.as_bytes() {
                [b'"', .., b'"'] | [b'\'', .., b'\''] => &value[1..value.len() - 1],
                _ => value.split(" #").next().unwrap_or_default().trim_end(),
            };
            if (sensitive(name) && !ordinary(value)) || opaque(value) {
                self.values.insert(value.to_owned(), name.to_owned());
            } else if let Some(password) = url_password(value) {
                self.values.insert(password.to_owned(), name.to_owned());
            }
        }
    }

    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.names.iter()
    }

    /// Replaces each known secret by the name of its variable.
    pub fn mask(&self, text: &str) -> String {
        let mut values: Vec<_> = self.values.iter().collect();
        values.sort_by_key(|(value, _)| std::cmp::Reverse(value.len()));
        let mut masked = text.to_owned();
        for (value, name) in values {
            masked = masked.replace(value.as_str(), &format!("<{name}>"));
        }
        masked
    }
}

/// An example of environment file, which holds placeholders.
fn example(name: &str) -> bool {
    [".example", ".sample", ".template", ".dist"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
}

/// A local environment file, which holds real values.
fn environment_file(name: &str) -> bool {
    (name == ".env" || name.starts_with(".env.")) && !example(name)
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Whether the content of a file describes how the project is built or run.
fn described(path: &str) -> bool {
    const NAMES: &[&str] = &[
        "package.json",
        "cargo.toml",
        "pyproject.toml",
        "requirements.txt",
        "go.mod",
        "gemfile",
        "composer.json",
        "mix.exs",
        "pom.xml",
        "build.gradle",
        "build.gradle.kts",
        "procfile",
        "justfile",
        "makefile",
        ".dockerignore",
        ".tool-versions",
        ".nvmrc",
        ".node-version",
        ".python-version",
        ".ruby-version",
        "rust-toolchain",
        "rust-toolchain.toml",
        "caddyfile",
        "nginx.conf",
        config::NAME,
    ];
    let name = file_name(path).to_ascii_lowercase();
    let compose = (name.starts_with("compose") || name.starts_with("docker-compose"))
        && (name.ends_with(".yaml") || name.ends_with(".yml"));
    NAMES.contains(&name.as_str())
        || compose
        || name == "dockerfile"
        || name.starts_with("dockerfile.")
        || name.ends_with(".dockerfile")
        || (name.starts_with(".env") && example(&name))
        || (name.contains("entrypoint") && name.ends_with(".sh"))
}

pub struct Document {
    pub path: String,
    pub content: String,
    /// False when only the beginning of the file is sent.
    pub complete: bool,
    /// False for the source of the application, which a tool only reads.
    pub editable: bool,
}

/// Whether a source file is likely to show how the application starts, which
/// port it listens on and which variables it reads.
fn entry_point(path: &str) -> bool {
    const STEMS: &[&str] = &[
        "main",
        "app",
        "server",
        "index",
        "manage",
        "wsgi",
        "asgi",
        "settings",
        "config",
        "runtime",
        "application",
        "production",
        "prod",
        "database",
        "start",
    ];
    const EXTENSIONS: &[&str] = &[
        "js", "mjs", "cjs", "ts", "py", "rb", "go", "rs", "php", "ex", "exs", "java", "kt", "cs",
    ];
    let name = file_name(path).to_ascii_lowercase();
    name.rsplit_once('.')
        .is_some_and(|(stem, extension)| STEMS.contains(&stem) && EXTENSIONS.contains(&extension))
}

/// What Deploykit reads in a project to describe it.
pub struct Survey {
    /// Paths of the files, the shallowest first.
    files: Vec<String>,
    pub documents: Vec<Document>,
    pub secrets: Secrets,
}

fn walk(root: &Path, dir: &str, depth: usize, files: &mut Vec<String>) {
    const SKIPPED: &[&str] = &[
        "node_modules",
        "target",
        "vendor",
        "dist",
        "build",
        "__pycache__",
        "venv",
    ];
    let Ok(entries) = fs::read_dir(root.join(dir)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = if dir.is_empty() {
            name.clone()
        } else {
            format!("{dir}/{name}")
        };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_file() {
            files.push(path);
        } else if kind.is_dir()
            && depth < 4
            && files.len() < 5000
            && !name.starts_with('.')
            && !SKIPPED.contains(&name.as_str())
        {
            walk(root, &path, depth + 1, files);
        }
    }
}

fn document(root: &Path, path: &str, limit: usize, editable: bool) -> Option<Document> {
    let file = root.join(path);
    if !fs::symlink_metadata(&file).ok()?.is_file() {
        return None;
    }
    let content = String::from_utf8(fs::read(file).ok()?).ok()?;
    let kept = shorten(&content, limit);
    Some(Document {
        path: path.to_owned(),
        complete: kept.len() == content.len(),
        content: kept.to_owned(),
        editable,
    })
}

/// Reads the list of the files, the content of those that describe the build
/// and the run of the project, and the secrets of the local environment
/// files. `env_files` are those of `deploykit.toml`.
pub fn survey(root: &Path, env_files: &[String], dry_run: bool) -> Survey {
    let listed = git(root, dry_run)
        .args(["ls-files", "--cached", "--others", "--exclude-standard"])
        .stderr(std::process::Stdio::null())
        .output();
    let mut files: Vec<String> = match listed {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|path| root.join(path).is_file())
            .map(str::to_owned)
            .collect(),
        _ => {
            let mut files = Vec::new();
            walk(root, "", 0, &mut files);
            files
        }
    };
    files.retain(|path| !environment_file(file_name(path)));
    // The configuration is read even when Git ignores it.
    if root.join(config::NAME).is_file() {
        files.push(config::NAME.into());
    }
    files.sort_by_key(|path| (path.matches('/').count(), path.clone()));
    files.dedup();

    let mut documents = Vec::new();
    let mut size = 0;
    let candidates = files
        .iter()
        .filter(|path| path.matches('/').count() <= 3 && described(path))
        .map(|path| (path.as_str(), FILE_LIMIT, true))
        .chain(
            files
                .iter()
                .find(|path| path.eq_ignore_ascii_case("readme.md"))
                .map(|path| (path.as_str(), 4000, false)),
        )
        .chain(
            files
                .iter()
                .filter(|path| path.matches('/').count() <= 2 && entry_point(path))
                .take(SOURCES)
                .map(|path| (path.as_str(), SOURCE_LIMIT, false)),
        );
    for (path, limit, editable) in candidates {
        if documents.len() == 50 || size >= FILES_LIMIT {
            break;
        }
        if let Some(document) = document(root, path, limit.min(FILES_LIMIT - size), editable) {
            size += document.content.len();
            documents.push(document);
        }
    }

    let mut secrets = Secrets::default();
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            if environment_file(&entry.file_name().to_string_lossy()) {
                secrets.read(&entry.path());
            }
        }
    }
    for file in env_files {
        secrets.read(&root.join(file));
    }
    Survey {
        files,
        documents,
        secrets,
    }
}

impl Survey {
    /// The part of a message that describes the project.
    pub fn facts(&self) -> String {
        let mut text = format!("# Files of the repository ({})\n", self.files.len());
        for path in self.files.iter().take(LISTED) {
            text.push_str(path);
            text.push('\n');
        }
        if self.files.len() > LISTED {
            text.push_str(&format!("({} more)\n", self.files.len() - LISTED));
        }
        let names: Vec<_> = self.secrets.names().map(String::as_str).collect();
        if !names.is_empty() {
            text.push_str(&format!(
                "\n# Variables set in the local environment files (values withheld)\n{}\n",
                names.join(", ")
            ));
        }
        text.push_str("\n# Content of the files\n");
        for document in &self.documents {
            let state = match (document.editable, document.complete) {
                (true, true) => "complete",
                (true, false) => "beginning only: you cannot replace this file",
                (false, true) => "read only",
                (false, false) => "read only, beginning only",
            };
            text.push_str(&format!(
                "\n===== {} ({state}) =====\n{}\n",
                document.path,
                document.content.trim_end()
            ));
        }
        text
    }

    /// Says what the tool receives, before it does.
    pub fn announce(&self, assistant: &Assistant, extra: &[String], dry_run: bool) {
        let mut sent = vec![msg!(
            "the names of {} files",
            "le nom de {} fichiers",
            self.files.len()
        )];
        if !self.documents.is_empty() {
            let paths: Vec<_> = self.documents.iter().map(|d| d.path.as_str()).collect();
            sent.push(msg!(
                "the content of {}",
                "le contenu de {}",
                paths.join(", ")
            ));
        }
        sent.extend(extra.iter().cloned());
        let sent = sent.join(tr("; ", " ; "));
        if dry_run {
            say!(
                "Simulated: {} would receive {sent}.",
                "Simulation : {} recevrait {sent}.",
                assistant.label()
            );
        } else {
            say!(
                "Sent to {}: {sent}.",
                "Envoyé à {} : {sent}.",
                assistant.label()
            );
        }
        say!(
            "The local environment files are not sent, and the secrets they hold are masked.",
            "Les fichiers d’environnement locaux ne sont pas envoyés, et les secrets qu’ils contiennent sont masqués."
        );
    }
}

/// Whether a proposed path is a file of the project that a tool may write.
fn writable(path: &str) -> bool {
    local_path(path)
        && !path.split('/').any(|part| part == ".git")
        && !environment_file(file_name(path))
}

/// The Dockerfile that a build of the Compose file names, from the root.
fn dockerfile(compose_file: &str, build: &Value) -> Option<String> {
    if build.get("dockerfile_inline").is_some() {
        return None;
    }
    let context = build
        .as_str()
        .or_else(|| build.get("context")?.as_str())
        .unwrap_or(".");
    let file = build
        .get("dockerfile")
        .and_then(Value::as_str)
        .unwrap_or("Dockerfile");
    if context.contains("://") || context.starts_with('/') || file.starts_with('/') {
        return None;
    }
    let mut parts: Vec<&str> = compose_file.split('/').collect();
    parts.pop();
    for part in context.split('/').chain(file.split('/')) {
        match part {
            "" | "." => (),
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// Refuses a proposal that Deploykit could not write or deploy. With
/// `configuration`, the proposal must also contain `deploykit.toml`.
pub fn check(
    root: &Path,
    project: &Project,
    survey: &Survey,
    answer: &Answer,
    configuration: bool,
) -> Result<()> {
    ensure!(
        answer.files.len() <= PROPOSED_FILES,
        msg!(
            "too many files ({}, at most {PROPOSED_FILES})",
            "trop de fichiers ({}, au plus {PROPOSED_FILES})",
            answer.files.len()
        )
    );
    let mut proposed = BTreeMap::new();
    for (path, content) in &answer.files {
        ensure!(
            writable(path),
            msg!(
                "{path} is not a file of the project that can be written",
                "{path} n’est pas un fichier du projet qui peut être écrit"
            )
        );
        ensure!(
            content.len() <= PROPOSED_LIMIT,
            msg!("{path} is too large", "{path} est trop volumineux")
        );
        ensure!(
            proposed.insert(path.as_str(), content.as_str()).is_none(),
            msg!("{path} is given twice", "{path} est donné deux fois")
        );
        // A link could lead the write outside the project.
        let mut parent = root.to_path_buf();
        for part in path.split('/') {
            parent.push(part);
            match fs::symlink_metadata(&parent) {
                Ok(info) if info.is_symlink() => bail!(msg!(
                    "{path} goes through a symbolic link",
                    "{path} passe par un lien symbolique"
                )),
                Ok(info) if parent != root.join(path) => ensure!(
                    info.is_dir(),
                    msg!(
                        "{path} is under a path that is not a directory",
                        "{path} est sous un chemin qui n’est pas un dossier"
                    )
                ),
                Ok(info) => {
                    let seen = survey.documents.iter().any(|document| {
                        document.path == *path && document.complete && document.editable
                    });
                    ensure!(
                        info.is_file() && seen,
                        msg!(
                            "{path} exists and cannot be replaced: only the files marked complete in the message can be",
                            "{path} existe et ne peut pas être remplacé : seuls les fichiers marqués complets dans le message peuvent l’être"
                        )
                    );
                }
                _ => (),
            }
        }
    }
    let settings = match proposed.get(config::NAME) {
        Some(raw) => {
            let settings: Settings = toml::from_str(raw).context(config::NAME)?;
            settings.validate().context(config::NAME)?;
            settings
        }
        None => {
            ensure!(
                !configuration,
                msg!(
                    "the answer does not contain {}",
                    "la réponse ne contient pas {}",
                    config::NAME
                )
            );
            match Settings::load(root) {
                Ok(settings) => settings,
                // Nothing tells which Compose files the proposal belongs to.
                Err(_) => return Ok(()),
            }
        }
    };
    if answer.files.is_empty() {
        return Ok(());
    }
    let listed: Vec<_> = settings
        .compose_files
        .iter()
        .chain(&settings.compose_files_linux)
        .chain(&settings.compose_files_macos)
        .collect();
    let staging = tempfile::tempdir()?;
    for (path, content) in &proposed {
        let file = staging.path().join(path);
        fs::create_dir_all(file.parent().context("staging")?)?;
        fs::write(file, content)?;
    }
    for path in &listed {
        if proposed.contains_key(path.as_str()) {
            continue;
        }
        ensure!(
            root.join(path).is_file(),
            msg!(
                "{} names the Compose file {path}, which is neither in the project nor in the answer",
                "{} nomme le fichier Compose {path}, qui n’est ni dans le projet ni dans la réponse",
                config::NAME
            )
        );
        let file = staging.path().join(path);
        fs::create_dir_all(file.parent().context("staging")?)?;
        fs::copy(root.join(path), file)?;
    }
    if !on_path("docker") {
        warning!(
            "Docker is not installed here: the Compose files are not verified.",
            "Docker n’est pas installé ici : les fichiers Compose ne sont pas vérifiés."
        );
        return Ok(());
    }
    let model = Compose::new(staging.path(), project, &settings, "").outline()?;
    model.plan(&settings)?;
    for (name, service) in &model.services {
        let Some(file) = service
            .build
            .as_ref()
            .and_then(|build| dockerfile(&settings.compose_files[0], build))
        else {
            continue;
        };
        ensure!(
            proposed.contains_key(file.as_str()) || root.join(&file).is_file(),
            msg!(
                "the service {name} builds from {file}, which is neither in the project nor in the answer",
                "le service {name} se construit depuis {file}, qui n’est ni dans le projet ni dans la réponse"
            )
        );
    }
    Ok(())
}

/// Asks until an answer is accepted. A refused answer goes back to the tool
/// with the reason of the refusal.
pub fn consult(
    assistant: &Assistant,
    prompt: &str,
    accept: impl Fn(&Answer) -> Result<()>,
) -> Result<Answer> {
    let system = system();
    let mut request = prompt.to_owned();
    for attempt in 1..=ATTEMPTS {
        let label = if attempt == 1 {
            msg!(
                "Asking {} (this can take a few minutes)",
                "Interrogation de {} (cela peut prendre quelques minutes)",
                assistant.label()
            )
        } else {
            msg!(
                "Asking {} for a correction ({attempt}/{ATTEMPTS})",
                "Demande de correction à {} ({attempt}/{ATTEMPTS})",
                assistant.label()
            )
        };
        let text = step(&label, || assistant.ask(&system, &request))?;
        let error = match parse(&text).and_then(|answer| accept(&answer).map(|()| answer)) {
            Ok(answer) => return Ok(answer),
            Err(error) => error,
        };
        if attempt == ATTEMPTS {
            return Err(error.context(msg!(
                "{} gave no usable proposal in {ATTEMPTS} tries",
                "{} n’a donné aucune proposition utilisable en {ATTEMPTS} essais",
                assistant.tool.name()
            )));
        }
        warning!(
            "The proposal cannot be used: {error:#}",
            "La proposition n’est pas utilisable : {error:#}"
        );
        request = format!(
            "{prompt}\n\n# Your previous answer was refused\nReason: {error:#}\n\nPrevious answer:\n{text}\n\nAnswer again in the required form, with every file in full and this problem corrected.\n"
        );
    }
    unreachable!()
}

fn show(root: &Path, path: &str, content: &str) -> Result<()> {
    let current = root.join(path);
    if current.is_file() {
        let proposed = tempfile::NamedTempFile::new()?;
        fs::write(proposed.path(), content)?;
        let compared = Command::new("diff")
            .args(["-u", "-L", path, "-L"])
            .arg(msg!("{path} (proposed)", "{path} (proposé)"))
            .arg(&current)
            .arg(proposed.path())
            .output();
        if let Ok(out) = compared
            && out.status.code() == Some(1)
        {
            println!("\n{}", String::from_utf8_lossy(&out.stdout).trim_end());
            return Ok(());
        }
    }
    println!("\n--- {path} ---\n{}", content.trim_end());
    Ok(())
}

fn write(root: &Path, files: &[(String, String)]) -> Result<()> {
    // What to put back if a write fails: the former content, or nothing.
    let mut done: Vec<(std::path::PathBuf, Option<Vec<u8>>)> = Vec::new();
    let result = files.iter().try_for_each(|(path, content)| -> Result<()> {
        let file = root.join(path);
        let former = fs::read(&file).ok();
        fs::create_dir_all(file.parent().context("parent")?)?;
        let mode = match &former {
            Some(_) => fs::metadata(&file)?.permissions().mode() & 0o777,
            None if content.starts_with("#!") => 0o755,
            None => 0o644,
        };
        let mut options = OpenOptions::new();
        options.write(true);
        if former.is_some() {
            options.truncate(true);
        } else {
            options.create_new(true);
        }
        let mut output = options
            .open(&file)
            .with_context(|| msg!("writing {path}", "écriture de {path}"))?;
        done.push((file.clone(), former));
        output.write_all(content.as_bytes())?;
        output.set_permissions(Permissions::from_mode(mode))?;
        Ok(output.sync_all()?)
    });
    if result.is_err() {
        for (file, former) in done {
            let _ = match former {
                Some(content) => fs::write(file, content),
                None => fs::remove_file(file),
            };
        }
    }
    result
}

/// Lists the proposed files, shows them on request and writes them once the
/// person agrees. Returns whether they were written.
pub fn propose(root: &Path, files: &[(String, String)], yes: bool) -> Result<bool> {
    for (path, _) in files {
        if root.join(path).is_file() {
            say!("To replace: {path}", "À remplacer : {path}");
        } else {
            say!("To create: {path}", "À créer : {path}");
        }
    }
    if yes {
        // What a replaced file contained stays visible in the output.
        for (path, content) in files {
            if root.join(path).is_file() {
                show(root, path, content)?;
            }
        }
    } else {
        if !interactive() {
            for (path, content) in files {
                show(root, path, content)?;
            }
            say!(
                "\nNothing is written without a terminal: run this command in a terminal to write these files.",
                "\nRien n’est écrit sans terminal : relancer cette commande dans un terminal pour écrire ces fichiers."
            );
            return Ok(false);
        }
        if confirm(tr(
            "Show the content before writing",
            "Afficher le contenu avant l’écriture",
        ))? {
            for (path, content) in files {
                show(root, path, content)?;
            }
        }
        let save = cli::ask(
            &format!(
                "{} ({})",
                tr("Save", "Enregistrer"),
                tr("yes/no", "oui/non")
            ),
            tr("yes", "oui"),
        )?;
        if !lang::yes(&save) {
            return Ok(false);
        }
    }
    write(root, files)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_read_block_by_block() -> Result<()> {
        let answer = parse(
            "<think>\nplan\n</think>\nHere are the files.\n<<<FILE Dockerfile>>>\nFROM scratch\n\nCOPY a b\n<<<END>>>\n\n<<<FILE deploy/run.sh >>>\n\n```sh\n#!/bin/sh\n```\n\n<<<END>>>\n<<<NOTES>>>\n\nSet PORT.\n<<<END>>>\n",
        )?;
        assert_eq!(
            answer.files,
            [
                ("Dockerfile".into(), "FROM scratch\n\nCOPY a b\n".into()),
                ("deploy/run.sh".into(), "#!/bin/sh\n".into()),
            ]
        );
        assert_eq!(answer.notes, "Set PORT.");
        assert_eq!(parse("The port is taken.\n")?.notes, "The port is taken.");
        assert!(parse("<<<FILE a>>>\nx\n").is_err());
        // A block ends where the next one starts, and the notes with the answer.
        let loose = parse("<<<FILE a>>>\nx\n\n<<<FILE b>>>\ny\n<<<NOTES>>>\nDone.\n")?;
        assert_eq!(
            loose.files,
            [("a".into(), "x\n".into()), ("b".into(), "y\n".into())]
        );
        assert_eq!(loose.notes, "Done.");
        assert_eq!(parse("<<<NOTES>>>\nA.</think>B.\n")?.notes, "A.\nB.");
        Ok(())
    }

    #[test]
    fn secrets_are_masked_and_addresses_are_kept() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join(".env");
        fs::write(
            &file,
            "# comment\nexport API_TOKEN='abcd1234'\nAUTH_ENABLED=true\nDATABASE_URL=postgres://app:s3cret@db.internal:5432/app\nHOST=db.internal # inline\nSESSION=Zx81kq0PmW33aTTn5yL0vB7d\nPORT=5160\nnot a line\n",
        )?;
        let mut secrets = Secrets::default();
        secrets.read(&file);
        secrets.read(&dir.path().join("missing"));
        assert_eq!(
            secrets.names().collect::<Vec<_>>(),
            [
                "API_TOKEN",
                "AUTH_ENABLED",
                "DATABASE_URL",
                "HOST",
                "PORT",
                "SESSION"
            ]
        );
        assert_eq!(
            secrets.mask("true token abcd1234, s3cret@db.internal:5160, Zx81kq0PmW33aTTn5yL0vB7d"),
            "true token <API_TOKEN>, <DATABASE_URL>@db.internal:5160, <SESSION>"
        );
        Ok(())
    }

    #[test]
    fn only_project_files_can_be_written() {
        for path in ["Dockerfile", "deploy/compose.yaml", ".env.example"] {
            assert!(writable(path), "{path}");
        }
        for path in [
            ".env",
            ".env.production",
            "deploy/.env",
            "../Dockerfile",
            "/etc/passwd",
            ".git/hooks/pre-commit",
            "sub/.git/config",
        ] {
            assert!(!writable(path), "{path}");
        }
        assert!(described("deploy/Dockerfile.prod") && described("docker-compose.override.yml"));
        assert!(described(".env.example") && !described(".env") && !described("src/main.rs"));
        assert!(entry_point("src/main.rs") && entry_point("config/runtime.exs"));
        assert!(!entry_point("src/lib.rs") && !entry_point("config.yaml"));
    }

    #[test]
    fn the_dockerfile_of_a_build_is_located_from_the_root() {
        let located = |file, build: Value| dockerfile(file, &build);
        assert_eq!(
            located("compose.yaml", json!(".")).as_deref(),
            Some("Dockerfile")
        );
        assert_eq!(
            located(
                "deploy/compose.yaml",
                json!({"context": "..", "dockerfile": "deploy/Dockerfile"})
            )
            .as_deref(),
            Some("deploy/Dockerfile")
        );
        assert_eq!(
            located("compose.yaml", json!({"context": "./api"})).as_deref(),
            Some("api/Dockerfile")
        );
        assert_eq!(located("compose.yaml", json!({"context": ".."})), None);
        assert_eq!(
            located("compose.yaml", json!({"dockerfile_inline": "FROM scratch"})),
            None
        );
    }

    #[test]
    fn the_address_of_ollama_is_completed() {
        assert_eq!(ollama_url(None), "http://127.0.0.1:11434");
        assert_eq!(ollama_url(Some("0.0.0.0:8000")), "http://127.0.0.1:8000");
        assert_eq!(ollama_url(Some("gpu.lan")), "http://gpu.lan:11434");
        assert_eq!(
            ollama_url(Some("https://ollama.example.com:443/")),
            "https://ollama.example.com:443"
        );
    }
}
