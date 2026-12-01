use anyhow::{Context, Result, ensure};
use std::{
    ffi::OsStr,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub fn command(dir: &Path, program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(dir);
    cmd
}

pub fn git(dir: &Path, dry_run: bool) -> Command {
    let mut cmd = command(dir, "git");
    if dry_run {
        cmd.env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_ALLOW_PROTOCOL", "");
        // The system Git launcher caches xcrun metadata in TMPDIR, which can be in the clone.
        #[cfg(target_os = "macos")]
        cmd.env("TMPDIR", "/tmp");
    }
    cmd
}

pub fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd
        .status()
        .with_context(|| format!("exécution de {}", cmd.get_program().to_string_lossy()))?;
    ensure!(
        status.success(),
        "{} ({status})",
        cmd.get_program().to_string_lossy()
    );
    Ok(())
}

pub fn output(cmd: &mut Command) -> Result<Vec<u8>> {
    let out = cmd
        .stderr(Stdio::inherit())
        .output()
        .with_context(|| format!("exécution de {}", cmd.get_program().to_string_lossy()))?;
    ensure!(
        out.status.success(),
        "{} ({})",
        cmd.get_program().to_string_lossy(),
        out.status
    );
    Ok(out.stdout)
}

pub fn text(cmd: &mut Command) -> Result<String> {
    Ok(String::from_utf8(output(cmd)?)?
        .trim_end_matches(['\n', '\r'])
        .to_owned())
}

pub fn with_input(cmd: &mut Command, input: &[u8]) -> Result<()> {
    let mut child = cmd.stdin(Stdio::piped()).spawn()?;
    let written = child.stdin.take().expect("piped stdin").write_all(input);
    let status = child.wait()?;
    ensure!(
        status.success(),
        "{} ({status})",
        cmd.get_program().to_string_lossy()
    );
    Ok(written?)
}

pub fn project_root(dry_run: bool) -> Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let wd = std::env::current_dir()?;
    let root = git(&wd, dry_run)
        .args(["rev-parse", "--show-toplevel"])
        .output();
    if let Ok(out) = root
        && out.status.success()
    {
        let path = out.stdout.strip_suffix(b"\n").unwrap_or(&out.stdout);
        return Ok(std::fs::canonicalize(OsStr::from_bytes(path))?);
    }
    Ok(wd.canonicalize()?)
}
