use crate::lang::msg;
use anyhow::{Context, Result, ensure};
use std::{
    ffi::OsStr,
    io::{self, IsTerminal, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Runs one step that can take a while. In a terminal, a spinner turns next to the
/// label until the step ends, then a mark replaces it. Elsewhere the label is
/// printed once.
pub fn step<T>(label: &str, work: impl FnOnce() -> Result<T>) -> Result<T> {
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

/// Whether `program` is a command of the PATH.
pub fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            std::fs::metadata(dir.join(program))
                .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
        })
    })
}

/// Runs a command that reads `input` and returns everything it wrote. The
/// input is written from a thread, so a command that answers before it has
/// read everything cannot block.
pub fn exchange(cmd: &mut Command, input: &[u8]) -> Result<Output> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| starting(cmd))?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let input = input.to_vec();
    let writer = thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let out = child.wait_with_output()?;
    let _ = writer.join();
    Ok(out)
}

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

fn starting(cmd: &Command) -> String {
    let program = cmd.get_program().to_string_lossy();
    msg!("running {program}", "exécution de {program}")
}

pub fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd.status().with_context(|| starting(cmd))?;
    ensure!(
        status.success(),
        "{} ({status})",
        cmd.get_program().to_string_lossy()
    );
    Ok(())
}

/// Runs a command for at most `limit`. `stop` must make the command end, for
/// example by removing its container. It runs once before a grace period and
/// once more after the child has been killed. Returns false on timeout.
pub fn run_within(cmd: &mut Command, limit: Duration, stop: impl Fn()) -> Result<bool> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .spawn()
        .with_context(|| msg!("running {program}", "exécution de {program}"))?;
    let mut deadline = Instant::now() + limit;
    let mut expired = false;
    loop {
        if let Some(status) = child.try_wait()? {
            if expired {
                return Ok(false);
            }
            ensure!(status.success(), "{program} ({status})");
            return Ok(true);
        }
        if Instant::now() >= deadline {
            if expired {
                child.kill()?;
                child.wait()?;
                stop();
                return Ok(false);
            }
            expired = true;
            stop();
            deadline = Instant::now() + Duration::from_secs(10);
        }
        thread::sleep(Duration::from_millis(100));
    }
}

pub fn output(cmd: &mut Command) -> Result<Vec<u8>> {
    let out = cmd
        .stderr(Stdio::inherit())
        .output()
        .with_context(|| starting(cmd))?;
    ensure!(
        out.status.success(),
        "{} ({})",
        cmd.get_program().to_string_lossy(),
        out.status
    );
    Ok(out.stdout)
}

/// Runs a command without showing its output. A failure reports what the
/// command wrote on its standard error.
pub fn captured(cmd: &mut Command) -> Result<String> {
    let out = cmd
        .stdin(Stdio::null())
        .output()
        .with_context(|| starting(cmd))?;
    let program = cmd.get_program().to_string_lossy();
    let said = String::from_utf8_lossy(&out.stderr);
    let said = said.trim();
    let separator = if said.is_empty() { "" } else { ": " };
    ensure!(
        out.status.success(),
        "{program} ({}){separator}{said}",
        out.status
    );
    Ok(String::from_utf8_lossy(&out.stdout)
        .trim_end_matches(['\n', '\r'])
        .to_owned())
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
