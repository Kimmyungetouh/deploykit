//! Replaces the running command with a published release.

use crate::{
    lang::{msg, say, tr},
    process,
};
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File, Permissions},
    io::{self, IsTerminal, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

const RELEASES: &str = "https://github.com/Kimmyungetouh/deploykit/releases";
const CURRENT: &str = env!("CARGO_PKG_VERSION");

const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Runs one step of the update. In a terminal, a spinner turns next to the
/// label until the step ends, then a mark replaces it. Elsewhere the label is
/// printed once.
fn step<T>(label: &str, work: impl FnOnce() -> Result<T>) -> Result<T> {
    if !io::stderr().is_terminal() {
        println!("{label}");
        return work();
    }
    let done = Arc::new(AtomicBool::new(false));
    let spinner = {
        let (done, label) = (Arc::clone(&done), label.to_owned());
        thread::spawn(move || {
            for frame in FRAMES.iter().cycle() {
                if done.load(Ordering::Relaxed) {
                    break;
                }
                eprint!("\r{frame} {label}");
                let _ = io::stderr().flush();
                thread::sleep(Duration::from_millis(80));
            }
        })
    };
    let result = work();
    done.store(true, Ordering::Relaxed);
    let _ = spinner.join();
    eprintln!("\r{} {label}", if result.is_ok() { "✓" } else { "✗" });
    result
}

fn numbers(version: &str) -> Option<Vec<u64>> {
    version.split('.').map(|part| part.parse().ok()).collect()
}

/// A version that is not made of numbers only is newer when it differs.
fn newer(candidate: &str, current: &str) -> bool {
    match (numbers(candidate), numbers(current)) {
        (Some(candidate), Some(current)) => candidate > current,
        _ => candidate != current,
    }
}

fn valid(version: &str) -> bool {
    !version.is_empty()
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
}

/// The platform part of an archive name, as scripts/package.sh writes it.
fn platform() -> Result<String> {
    let os = match env::consts::OS {
        "linux" => "linux",
        "macos" => "darwin",
        other => bail!(msg!(
            "unsupported operating system: {other}",
            "système non pris en charge : {other}"
        )),
    };
    let arch = match env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => bail!(msg!(
            "unsupported architecture: {other}",
            "architecture non prise en charge : {other}"
        )),
    };
    Ok(format!("{os}_{arch}"))
}

fn curl() -> Command {
    let mut cmd = Command::new("curl");
    cmd.args(["-fsSL", "--retry", "3"]);
    cmd
}

/// The releases page redirects `latest` to the page of the most recent tag.
fn latest(releases: &str) -> Result<String> {
    let page = process::captured(
        curl()
            .args(["-I", "-o", "/dev/null", "-w", "%{url_effective}"])
            .arg(format!("{releases}/latest")),
    )
    .with_context(|| {
        msg!(
            "cannot reach {releases}",
            "impossible de joindre {releases}"
        )
    })?;
    let (_, version) = page.rsplit_once("/tag/v").with_context(|| {
        msg!(
            "no published release at {releases}",
            "aucune version publiée sur {releases}"
        )
    })?;
    Ok(version.to_owned())
}

fn download(url: &str, file: &Path) -> Result<()> {
    process::captured(curl().arg("-o").arg(file).arg(url))
        .with_context(|| msg!("cannot download {url}", "impossible de télécharger {url}"))?;
    Ok(())
}

/// Compares an archive with the first field of its `.sha256` file.
fn verify(archive: &Path, sums: &Path) -> Result<()> {
    let expected = fs::read_to_string(sums)?;
    let expected = expected.split_whitespace().next().unwrap_or_default();
    let actual: String = Sha256::digest(fs::read(archive)?)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    ensure!(
        expected.eq_ignore_ascii_case(&actual),
        tr(
            "the checksum of the downloaded archive does not match",
            "la somme de contrôle de l’archive téléchargée ne correspond pas"
        )
    );
    Ok(())
}

/// Downloads the archive of a release into `work`, verifies it and leaves the
/// command it contains in `work/depkit`.
fn fetch(releases: &str, version: &str, work: &Path) -> Result<()> {
    let archive = format!("deploykit_{version}_{}.tar.gz", platform()?);
    let sums = format!("{archive}.sha256");
    for file in [&archive, &sums] {
        download(
            &format!("{releases}/download/v{version}/{file}"),
            &work.join(file),
        )?;
    }
    verify(&work.join(&archive), &work.join(&sums))?;
    process::captured(
        Command::new("tar")
            .arg("-xzf")
            .arg(work.join(&archive))
            .arg("-C")
            .arg(work)
            .arg("depkit"),
    )
    .with_context(|| {
        msg!(
            "release {version} does not provide the depkit command",
            "la version {version} ne fournit pas la commande depkit"
        )
    })?;
    // The current command stays in place unless the new one runs on this machine.
    let reported = process::captured(Command::new(work.join("depkit")).arg("--version"))
        .with_context(|| {
            msg!(
                "the downloaded command does not run on this machine",
                "la commande téléchargée ne fonctionne pas sur cette machine"
            )
        })?;
    ensure!(
        reported == format!("depkit {version}"),
        msg!(
            "the downloaded command reports {reported} instead of depkit {version}",
            "la commande téléchargée annonce {reported} au lieu de depkit {version}"
        )
    );
    Ok(())
}

pub fn update(wanted: Option<&str>, dry_run: bool) -> Result<()> {
    let releases = env::var("DEPLOYKIT_RELEASES_URL")
        .ok()
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| RELEASES.into());
    let releases = releases.trim_end_matches('/');
    let target = env::current_exe()?.canonicalize()?;
    let directory = target.parent().context("current_exe")?;

    let version = match wanted {
        Some(version) => version.strip_prefix('v').unwrap_or(version).to_owned(),
        None => step(
            tr(
                "Looking for the latest release",
                "Recherche de la dernière version publiée",
            ),
            || latest(releases),
        )?,
    };
    ensure!(
        valid(&version),
        msg!("invalid version: {version}", "version invalide : {version}")
    );
    if version == CURRENT {
        say!(
            "depkit {CURRENT} is already installed.",
            "depkit {CURRENT} est déjà installé."
        );
        return Ok(());
    }
    if wanted.is_none() && !newer(&version, CURRENT) {
        say!(
            "depkit {CURRENT} is up to date (latest release: {version}).",
            "depkit {CURRENT} est à jour (dernière version publiée : {version})."
        );
        return Ok(());
    }
    if dry_run {
        say!(
            "Simulated update of {} from {CURRENT} to {version}",
            "Simulation de la mise à jour de {} de {CURRENT} vers {version}",
            target.display()
        );
        return Ok(());
    }

    // Created first, so that a directory without write access fails before the download.
    let mut staged = tempfile::Builder::new()
        .prefix(".depkit.")
        .tempfile_in(directory)
        .with_context(|| {
            msg!(
                "cannot write to {}: run the update with the account that installed depkit",
                "écriture impossible dans {} : lancer la mise à jour avec le compte qui a installé depkit",
                directory.display()
            )
        })?;
    let work = tempfile::tempdir()?;
    let binary = work.path().join("depkit");
    step(
        &msg!(
            "Downloading depkit {version}",
            "Téléchargement de depkit {version}"
        ),
        || fetch(releases, &version, work.path()),
    )?;

    io::copy(&mut File::open(&binary)?, &mut staged)?;
    staged
        .as_file()
        .set_permissions(Permissions::from_mode(0o755))?;
    staged.as_file().sync_all()?;
    staged.persist(&target).map_err(|error| error.error)?;
    say!(
        "Updated {} from {CURRENT} to {version}",
        "{} mis à jour de {CURRENT} vers {version}",
        target.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_by_their_numbers() {
        assert!(newer("0.4.10", "0.4.9"));
        assert!(newer("1.0.0", "0.9.9"));
        assert!(newer("0.5", "0.4.9"));
        assert!(!newer("0.4.1", "0.4.1"));
        assert!(!newer("0.4.0", "0.4.1"));
        assert!(newer("0.5.0-rc1", "0.4.1"));
        assert!(valid("0.5.0-rc1") && !valid("") && !valid("../0.4.1") && !valid("0.4.1 x"));
    }

    #[test]
    fn an_archive_must_match_its_checksum() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (archive, sums) = (dir.path().join("a.tar.gz"), dir.path().join("a.sha256"));
        fs::write(&archive, "abc")?;
        let sum = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        fs::write(&sums, format!("{sum}  a.tar.gz\n"))?;
        verify(&archive, &sums)?;
        fs::write(&archive, "abd")?;
        assert!(verify(&archive, &sums).is_err());
        fs::write(&sums, "")?;
        assert!(verify(&archive, &sums).is_err());
        Ok(())
    }
}
