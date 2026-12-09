#!/bin/sh
# Deploykit installer: installs the `depkit` command.
#
# Latest release, in one line:
#   curl -fsSL https://raw.githubusercontent.com/Kimmyungetouh/deploykit/main/install.sh | sh
# With options:
#   curl -fsSL https://raw.githubusercontent.com/Kimmyungetouh/deploykit/main/install.sh |
#       sh -s -- --version 0.5.0 --bin-dir /usr/local/bin
#
# Run from an extracted release archive or from a source checkout, it installs
# the local copy and downloads nothing.
set -eu

repository="Kimmyungetouh/deploykit"
releases="${DEPLOYKIT_RELEASES_URL:-https://github.com/$repository/releases}"
tmp=""
staged=""
spinner=""
label=""

usage() {
    cat <<'EOF'
Usage: install.sh [--version VERSION] [--bin-dir DIRECTORY]

Installs the depkit command, in ~/.local/bin by default.

  --version VERSION     release to download instead of the latest one
  --bin-dir DIRECTORY   directory that receives the command

DEPLOYKIT_VERSION sets the release as well. From an extracted release archive
or a source checkout, the local copy is installed unless a release is named.
EOF
}

# Starts a step. In a terminal, a spinner turns next to its label until
# finish is called; elsewhere the label is printed once.
begin() {
    label=$1
    if [ -t 2 ]; then
        (
            while :; do
                for frame in ⠋ ⠙ ⠹ ⠸ ⠼ ⠴ ⠦ ⠧ ⠇ ⠏; do
                    printf '\r%s %s' "$frame" "$label" >&2
                    sleep 0.1 2>/dev/null || sleep 1
                done
            done
        ) &
        spinner=$!
    else
        echo "$label"
    fi
}

# Ends the current step and replaces the spinner with the mark $1.
finish() {
    if [ -n "$spinner" ]; then
        kill "$spinner" 2>/dev/null || true
        wait "$spinner" 2>/dev/null || true
        spinner=""
        printf '\r%s %s\n' "$1" "$label" >&2
    fi
}

fail() {
    finish "✗"
    echo "install.sh: $*" >&2
    exit 1
}

# Runs curl on the URL given last. Its messages are kept out of the terminal,
# where they would mix with the spinner, and reported on failure.
fetch() {
    for url in "$@"; do :; done
    if ! curl -fsSL --retry 3 "$@" 2>"$tmp/curl.err"; then
        fail "cannot download $url ($(cat "$tmp/curl.err"))"
    fi
}

cleanup() {
    if [ -n "$spinner" ]; then
        kill "$spinner" 2>/dev/null || true
        printf '\n' >&2
    fi
    if [ -n "$staged" ]; then rm -f -- "$staged"; fi
    if [ -n "$tmp" ]; then rm -rf -- "$tmp"; fi
}

platform() {
    case "$(uname -s)" in
        Linux) os=linux ;;
        Darwin) os=darwin ;;
        *) fail "unsupported operating system: $(uname -s)" ;;
    esac
    case "$(uname -m)" in
        arm64 | aarch64) arch=arm64 ;;
        amd64 | x86_64) arch=amd64 ;;
        *) fail "unsupported architecture: $(uname -m)" ;;
    esac
}

# Checks the archive $2 of directory $1 against its .sha256 file.
verify() {
    if command -v sha256sum >/dev/null 2>&1; then
        (cd "$1" && sha256sum -c "$2.sha256" >/dev/null 2>&1) || fail "checksum mismatch for $2"
    elif command -v shasum >/dev/null 2>&1; then
        (cd "$1" && shasum -a 256 -c "$2.sha256" >/dev/null 2>&1) || fail "checksum mismatch for $2"
    else
        fail "sha256sum or shasum is required to verify the download"
    fi
}

# Takes the command out of the archive $1 into $tmp.
unpack() {
    tar -xzf "$1" -C "$tmp" depkit 2>/dev/null || fail "this release does not provide the depkit command"
    binary="$tmp/depkit"
}

download() {
    command -v curl >/dev/null 2>&1 || fail "curl is required to download a release"
    if [ -z "$version" ]; then
        begin "Looking for the latest release"
        fetch -I -o /dev/null -w '%{url_effective}' "$releases/latest" >"$tmp/latest"
        latest=$(cat "$tmp/latest")
        case "$latest" in
            */tag/v*) version=${latest##*/tag/v} ;;
            *) fail "no published release at $releases" ;;
        esac
        finish "✓"
    fi
    case "$version" in
        "" | *[!0-9A-Za-z.+-]*) fail "invalid version: $version" ;;
    esac
    platform
    archive="deploykit_${version}_${os}_${arch}.tar.gz"
    begin "Downloading Deploykit $version for $os/$arch"
    for file in "$archive" "$archive.sha256"; do
        fetch -o "$tmp/$file" "$releases/download/v$version/$file"
    done
    verify "$tmp" "$archive"
    unpack "$tmp/$archive"
    finish "✓"
}

# Builds from the checkout $1, or uses the archive that `make dist` left there.
from_sources() {
    local_version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$1/Cargo.toml" | head -n 1)
    platform
    archive="deploykit_${local_version}_${os}_${arch}.tar.gz"
    if [ -f "$1/dist/$archive" ]; then
        verify "$1/dist" "$archive"
        unpack "$1/dist/$archive"
    elif command -v cargo >/dev/null 2>&1; then
        cargo install --locked --path "$1" --root "$tmp" --target-dir "${CARGO_TARGET_DIR:-$1/target}"
        binary="$tmp/bin/depkit"
    else
        fail "install Rust and Cargo to compile the sources, or name a release with --version"
    fi
}

report() {
    installed=$("$bin_dir/depkit" --version 2>/dev/null) || installed=depkit
    echo "Installed $installed in $bin_dir/depkit"
    case ":${PATH:-}:" in
        *":$bin_dir:"*) ;;
        *) echo "Add this directory to your PATH: export PATH=\"$bin_dir:\$PATH\"" ;;
    esac
    if [ -e "$bin_dir/deploykit" ]; then
        echo "The former command $bin_dir/deploykit is still there; it is no longer updated and can be deleted."
    fi
    missing=""
    command -v git >/dev/null 2>&1 || missing="Git"
    docker=""
    if ! command -v docker >/dev/null 2>&1; then
        docker="Docker with its Compose plugin"
    elif ! docker compose version >/dev/null 2>&1; then
        docker="the Docker Compose plugin"
    fi
    if [ -n "$docker" ]; then
        missing="${missing:+$missing and }$docker (https://docs.docker.com/engine/install/)"
    fi
    if [ -n "$missing" ]; then echo "depkit also needs $missing on this machine."; fi
}

main() {
    bin_dir="${HOME}/.local/bin"
    version="${DEPLOYKIT_VERSION:-}"
    while [ "$#" -gt 0 ]; do
        case "$1" in
            -h | --help)
                usage
                exit 0
                ;;
            --bin-dir | --version)
                if [ "$#" -lt 2 ] || [ -z "$2" ]; then
                    usage >&2
                    exit 2
                fi
                if [ "$1" = --bin-dir ]; then bin_dir=$2; else version=$2; fi
                shift 2
                ;;
            *)
                usage >&2
                exit 2
                ;;
        esac
    done
    version=${version#v}

    # Piped into a shell, $0 names the shell and there is no local copy.
    base=""
    case "$0" in
        install.sh | */install.sh)
            if [ -f "$0" ]; then base=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P); fi
            ;;
    esac

    tmp=$(mktemp -d)
    trap cleanup EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM

    if [ -n "$version" ] || [ -z "$base" ]; then
        download
    elif [ -f "$base/depkit" ] && [ -x "$base/depkit" ]; then
        binary="$base/depkit"
    elif [ -f "$base/Cargo.toml" ]; then
        from_sources "$base"
    else
        download
    fi

    mkdir -p -- "$bin_dir"
    bin_dir=$(CDPATH='' cd -- "$bin_dir" && pwd)
    staged=$(mktemp "$bin_dir/.depkit.XXXXXX")
    cp -- "$binary" "$staged"
    chmod 755 "$staged"
    mv -f -- "$staged" "$bin_dir/depkit"
    staged=""
    report
}

# The whole script is read before anything runs, so that a truncated download
# does nothing.
main "$@"
