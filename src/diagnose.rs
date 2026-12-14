//! `depkit diagnose`: an AI tool explains why a deployment fails.

use crate::{
    ai::{self, Assistant, tail},
    compose::Compose,
    config::Settings,
    lang::{msg, say, tr},
    process::{command, on_path, step},
    state::Project,
};
use anyhow::{Context, Result};
use serde_json::Value;
use std::{
    fs,
    io::Read,
    process::{Command, Stdio},
};

/// Largest part of the logs of one container, and of a command output.
const LOG_LIMIT: usize = 6000;
const OUTPUT_LIMIT: usize = 20_000;
const CONTAINERS: usize = 12;

/// Everything a command wrote, whether it succeeded or not.
fn read(cmd: &mut Command) -> String {
    match cmd.stdin(Stdio::null()).output() {
        Ok(out) => format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
        Err(_) => String::new(),
    }
}

/// Removes the terminal sequences that color the logs.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    out
}

struct Container {
    id: String,
    service: String,
    state: String,
    status: String,
}

impl Project {
    fn containers(&self) -> Vec<Container> {
        let listed = read(command(&self.root, "docker").args([
            "ps",
            "-a",
            "--filter",
            &format!("label=com.docker.compose.project={}", self.name),
            "--format",
            "{{.ID}}\t{{.Label \"com.docker.compose.service\"}}\t{{.State}}\t{{.Status}}",
        ]));
        listed
            .lines()
            .filter_map(|line| {
                let mut fields = line.split('\t').map(str::to_owned);
                Some(Container {
                    id: fields.next()?,
                    service: fields.next()?,
                    state: fields.next()?,
                    status: fields.next()?,
                })
            })
            .take(CONTAINERS)
            .collect()
    }

    /// Describes a container and tells whether something is wrong with it.
    fn container(&self, container: &Container) -> (String, bool) {
        let inspected = read(command(&self.root, "docker").args([
            "inspect",
            "--format",
            "{{json .State}}\n{{json .Config.Healthcheck}}\n{{json .HostConfig.NetworkMode}}\n{{json .HostConfig.PortBindings}}\n{{.RestartCount}}",
            &container.id,
        ]));
        let mut lines = inspected.lines();
        let mut next = || lines.next().unwrap_or_default().to_owned();
        let state: Value = serde_json::from_str(&next()).unwrap_or_default();
        let (probe, network, ports, restarts) = (next(), next(), next(), next());
        let exit = state["ExitCode"].as_i64().unwrap_or_default();
        let health = state["Health"]["Status"].as_str().unwrap_or_default();
        let wrong = match container.state.as_str() {
            "running" => health == "unhealthy",
            "exited" => exit != 0,
            _ => true,
        };
        let mut text = format!(
            "\n## Service {} (container {}): {}, {}\n",
            container.service, container.id, container.state, container.status
        );
        if container.state != "running" {
            text.push_str(&format!("exit code: {exit}\n"));
        }
        if let Some(error) = state["Error"].as_str().filter(|error| !error.is_empty()) {
            text.push_str(&format!("error of the engine: {error}\n"));
        }
        if state["OOMKilled"].as_bool() == Some(true) {
            text.push_str("killed for lack of memory: yes\n");
        }
        if !health.is_empty() {
            text.push_str(&format!("health: {health}\n"));
            if let Some(last) = state["Health"]["Log"].as_array().and_then(|log| log.last()) {
                text.push_str(&format!(
                    "last probe (exit code {}): {}\n",
                    last["ExitCode"],
                    tail(last["Output"].as_str().unwrap_or_default().trim(), 600)
                ));
            }
        }
        for (label, value) in [
            ("health check", probe),
            ("network mode", network),
            ("published ports", ports),
            ("restarts", restarts),
        ] {
            if !matches!(value.as_str(), "" | "null" | "{}" | "0") {
                text.push_str(&format!("{label}: {value}\n"));
            }
        }
        let lines = if wrong { "80" } else { "15" };
        let logs = plain(&read(command(&self.root, "docker").args([
            "logs",
            "--tail",
            lines,
            &container.id,
        ])));
        if !logs.trim().is_empty() {
            text.push_str(&format!(
                "last lines of the logs:\n{}\n",
                tail(logs.trim_end(), LOG_LIMIT)
            ));
        }
        (text, wrong)
    }

    /// The output of the build of an attempt that stopped at that step.
    fn build_output(&self, release: &str, commit: &str) -> Option<String> {
        let base = self.dir.join("releases").join(release);
        let (src, build_file) = (base.join("src"), base.join("build.compose.json"));
        if !build_file.is_file() {
            return None;
        }
        let cfg = Settings::load(&src).ok()?;
        let label = tr(
            "Running the build again to read its error",
            "Relance de la construction pour lire son erreur",
        );
        step(label, || {
            Compose::new(&src, self, &cfg, commit).build_error(&build_file)
        })
        .ok()
        .flatten()
    }

    /// `output` names a file that holds what a failed command printed.
    pub fn diagnose(&self, output: Option<&str>, tool: Option<&str>, dry_run: bool) -> Result<()> {
        let assistant = Assistant::find(tool, dry_run)?;
        let state = self.load()?;
        let settings = Settings::load(&self.root);
        let env_files = settings
            .as_ref()
            .map(|cfg| cfg.env_files.clone())
            .unwrap_or_default();
        let survey = ai::survey(&self.root, &env_files, dry_run);
        let mut sent = Vec::new();
        let mut wrong = false;

        let mut evidence = format!(
            "# Deployment\nCompose project: {}\nEnvironment: {}\nSystem of the host: {}\n",
            self.name,
            self.env,
            std::env::consts::OS
        );
        match &state.active {
            Some(release) => evidence.push_str(&format!(
                "Last healthy release: commit {}\n",
                release.commit
            )),
            None => evidence.push_str("Last healthy release: none\n"),
        }
        if let Some(attempt) = &state.attempt {
            wrong = true;
            evidence.push_str(&format!(
                "Attempt that did not complete: commit {}, stopped at the step \"{}\"\n",
                attempt.target.commit, attempt.phase
            ));
        }
        if state.stopped {
            evidence.push_str("The environment was stopped with depkit down.\n");
        }
        let head = read(command(&self.root, "git").args(["rev-parse", "HEAD"]));
        evidence.push_str(&format!(
            "Commit of the working directory, whose files are given below: {}\n",
            head.trim()
        ));

        if let Some(failure) = self.failure() {
            wrong = true;
            sent.push(msg!(
                "the error of the last deployment",
                "l’erreur du dernier déploiement"
            ));
            evidence.push_str(&format!("\n# Error reported by depkit\n{failure}\n"));
        }
        if let Some(file) = output {
            let mut given = Vec::new();
            if file == "-" {
                std::io::stdin().read_to_end(&mut given)?;
            } else {
                given =
                    fs::read(file).with_context(|| msg!("reading {file}", "lecture de {file}"))?;
            }
            let given = plain(&String::from_utf8_lossy(&given));
            if !given.trim().is_empty() {
                wrong = true;
                sent.push(msg!(
                    "the output given in {file}",
                    "la sortie donnée dans {file}"
                ));
                evidence.push_str(&format!(
                    "\n# Output of the failed command, given by the person\n{}\n",
                    tail(given.trim_end(), OUTPUT_LIMIT)
                ));
            }
        }
        let docker = on_path("docker");
        match &settings {
            Ok(cfg) if docker => {
                if let Some(refusal) = Compose::new(&self.root, self, cfg, "").config_error() {
                    wrong = true;
                    sent.push(msg!(
                        "the refusal of docker compose config",
                        "le refus de docker compose config"
                    ));
                    evidence.push_str(&format!(
                        "\n# Refusal of docker compose config in the working directory\n{}\n",
                        tail(&refusal, LOG_LIMIT)
                    ));
                }
            }
            Ok(_) => (),
            Err(error) => {
                wrong = true;
                evidence.push_str(&format!("\n# Error of deploykit.toml\n{error:#}\n"));
            }
        }
        let containers = if docker {
            self.containers()
        } else {
            Vec::new()
        };
        if !containers.is_empty() {
            sent.push(msg!(
                "the state and the last log lines of the containers ({})",
                "l’état et les dernières lignes de journal des conteneurs ({})",
                containers.len()
            ));
            evidence.push_str("\n# Containers of the Compose project\n");
            for container in &containers {
                let (text, bad) = self.container(container);
                wrong |= bad;
                evidence.push_str(&text);
            }
        }
        if !wrong {
            say!(
                "Nothing to diagnose: no deployment failed and every container runs. To explain an error seen elsewhere, give its output: depkit diagnose FILE.",
                "Rien à diagnostiquer : aucun déploiement n’a échoué et tous les conteneurs tournent. Pour expliquer une erreur vue ailleurs, donner sa sortie : depkit diagnose FICHIER."
            );
            return Ok(());
        }
        survey.announce(&assistant, &sent, dry_run);
        if dry_run {
            return Ok(());
        }
        // Only the build prints its error on the terminal and keeps no trace of it.
        if let Some(attempt) = &state.attempt
            && docker
            && ["building", "construction"]
                .iter()
                .any(|word| attempt.phase.contains(word))
            && let Some(build) = self.build_output(&attempt.target.id, &attempt.target.commit)
        {
            evidence.push_str(&format!(
                "\n# Output of the build, run again\n{}\n",
                tail(plain(&build).trim_end(), OUTPUT_LIMIT)
            ));
        }

        let prompt = format!(
            "# Task\nA deployment of this project with Deploykit fails or misbehaves. Find the most likely cause in the evidence below. In the notes, give the cause in one or two sentences, the evidence that shows it, then the steps that fix it: commands to run on the server, variables to set in .env, or files to change. If the evidence does not decide, say what is missing and which command shows it, instead of guessing.\nAdd FILE blocks only when the fix changes a file of the project. Such a change takes effect once it is committed and depkit deploy runs again. A value written <NAME> is a secret of the local environment files, hidden on purpose.\n\n{evidence}\n{}",
            survey.facts()
        );
        let prompt = survey.secrets.mask(&prompt);
        let answer = ai::consult(&assistant, &prompt, |answer| {
            ai::check(&self.root, self, &survey, answer, false)
        })?;
        say!(
            "\nDiagnosis of {}:\n{}\n",
            "\nDiagnostic de {} :\n{}\n",
            assistant.tool.name(),
            answer.notes
        );
        if !answer.files.is_empty() && ai::propose(&self.root, &answer.files, false)? {
            say!(
                "Files written. Read them, commit them, then run depkit deploy again.",
                "Fichiers écrits. Les relire, les versionner, puis relancer depkit deploy."
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::plain;

    #[test]
    fn terminal_sequences_are_removed_from_the_logs() {
        assert_eq!(plain("\u{1b}[31mError\u{1b}[0m: pool\r\n"), "Error: pool\n");
    }
}
