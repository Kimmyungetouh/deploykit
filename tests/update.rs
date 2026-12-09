use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

// Stands in for curl: `latest` redirects to the tag named by the test, and a
// download copies the file of the same name from the directory of the test.
const CURL: &str = r#"#!/bin/sh
out=""
url=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        -o) out=$2; shift ;;
        -w | --retry) shift ;;
        -*) ;;
        *) url=$1 ;;
    esac
    shift
done
case "$url" in
    */latest) printf '%s' "${url%/latest}/tag/v$DEPLOYKIT_TEST_LATEST" ;;
    *)
        if ! cp "$DEPLOYKIT_TEST_RELEASES/${url##*/}" "$out" 2>/dev/null; then
            echo "curl: (22) The requested URL returned error: 404" >&2
            exit 22
        fi
        ;;
esac
"#;

fn executable(path: &Path, content: &[u8]) -> Result<()> {
    fs::write(path, content)?;
    Ok(fs::set_permissions(
        path,
        fs::Permissions::from_mode(0o755),
    )?)
}

/// Publishes a release whose command only prints its version.
fn publish(releases: &Path, version: &str, valid_checksum: bool) -> Result<()> {
    let os = if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    };
    let content = tempdir()?;
    executable(
        &content.path().join("depkit"),
        format!("#!/bin/sh\necho 'depkit {version}'\n").as_bytes(),
    )?;
    let name = format!("deploykit_{version}_{os}_{arch}.tar.gz");
    let archive = releases.join(&name);
    let packed = Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(content.path())
        .arg("depkit")
        .status()?;
    ensure!(packed.success(), "tar");
    let mut sum: String = Sha256::digest(fs::read(&archive)?)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if !valid_checksum {
        sum = "0".repeat(64);
    }
    fs::write(
        releases.join(format!("{name}.sha256")),
        format!("{sum}  {name}\n"),
    )?;
    Ok(())
}

#[test]
fn update_replaces_the_command_with_a_verified_release() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path().canonicalize()?;
    let (bin, installed, releases) = (root.join("bin"), root.join("installed"), root.join("rel"));
    for directory in [&bin, &installed, &releases] {
        fs::create_dir(directory)?;
    }
    executable(&bin.join("curl"), CURL.as_bytes())?;
    let original = fs::read(env!("CARGO_BIN_EXE_depkit"))?;
    let command = installed.join("depkit");
    executable(&command, &original)?;
    publish(&releases, "9.9.9", true)?;
    publish(&releases, "9.9.8", false)?;
    let path = std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))?;
    let run = |latest: &str, args: &[&str]| -> Result<Output> {
        Ok(Command::new(&command)
            .current_dir(&root)
            .env("PATH", &path)
            .env("DEPLOYKIT_RELEASES_URL", "https://releases.invalid/")
            .env("DEPLOYKIT_TEST_LATEST", latest)
            .env("DEPLOYKIT_TEST_RELEASES", &releases)
            .env_remove("DEPLOYKIT_LANG")
            .args(args)
            .output()?)
    };
    let stdout = |output: &Output| String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = |output: &Output| String::from_utf8_lossy(&output.stderr).into_owned();
    let untouched = || -> Result<bool> {
        let names: Vec<_> = fs::read_dir(&installed)?
            .map(|entry| Ok(entry?.file_name()))
            .collect::<Result<_>>()?;
        Ok(names == ["depkit"] && fs::read(&command)? == original)
    };
    let current = env!("CARGO_PKG_VERSION");

    // Nothing to do when the latest release is the running one or an older one.
    let same = run(current, &["update"])?;
    assert!(same.status.success(), "{}", stderr(&same));
    assert!(
        stdout(&same).contains("is already installed"),
        "{}",
        stdout(&same)
    );
    let older = run("0.0.1", &["update"])?;
    assert!(older.status.success(), "{}", stderr(&older));
    assert!(
        stdout(&older).contains("is up to date"),
        "{}",
        stdout(&older)
    );

    // A simulation names the release and writes nothing.
    let preview = run("9.9.9", &["update", "--dry-run"])?;
    assert!(preview.status.success(), "{}", stderr(&preview));
    assert!(
        stdout(&preview).contains(&format!("from {current} to 9.9.9")),
        "{}",
        stdout(&preview)
    );
    assert!(untouched()?);

    // A release that is missing or fails its checksum leaves the command as it was.
    let missing = run("9.9.9", &["update", "7.7.7"])?;
    assert!(!missing.status.success());
    assert!(
        stderr(&missing).contains("cannot download") && stderr(&missing).contains("404"),
        "{}",
        stderr(&missing)
    );
    let corrupted = run("9.9.9", &["update", "v9.9.8"])?;
    assert!(!corrupted.status.success());
    assert!(
        stderr(&corrupted).contains("checksum"),
        "{}",
        stderr(&corrupted)
    );
    let invalid = run("9.9.9", &["update", "../9.9.9"])?;
    assert!(!invalid.status.success());
    assert!(untouched()?);

    let updated = run("9.9.9", &["update"])?;
    assert!(updated.status.success(), "{}", stderr(&updated));
    assert!(
        stdout(&updated).contains(&format!("from {current} to 9.9.9")),
        "{}",
        stdout(&updated)
    );
    let version = Command::new(&command).arg("--version").output()?;
    assert_eq!(stdout(&version), "depkit 9.9.9\n");
    assert_eq!(fs::metadata(&command)?.permissions().mode() & 0o777, 0o755);
    assert_eq!(fs::read_dir(&installed)?.count(), 1);
    Ok(())
}
