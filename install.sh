#!/bin/sh
set -eu
base=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
bin_dir="${HOME}/.local/bin"
case "$#" in
  0) ;;
  1) if [ "$1" = "--help" ]; then echo 'Usage: ./install.sh [--bin-dir RÉPERTOIRE]'; exit 0; fi; exit 2 ;;
  2) if [ "$1" != "--bin-dir" ] || [ -z "$2" ]; then exit 2; fi; bin_dir=$2 ;;
  *) exit 2 ;;
esac
tmp=$(mktemp -d)
target=""
cleanup() { rm -rf -- "$tmp"; if [ -n "$target" ]; then rm -f -- "$target"; fi; }
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
if [ -f "$base/deploykit" ] && [ -x "$base/deploykit" ]; then
    binary="$base/deploykit"
else
    version=$(cat "$base/VERSION")
    case "$(uname -s)" in Linux) os=linux ;; Darwin) os=darwin ;; *) echo "Système non pris en charge" >&2; exit 1 ;; esac
    case "$(uname -m)" in arm64|aarch64) arch=arm64 ;; amd64|x86_64) arch=amd64 ;; *) echo "Architecture non prise en charge" >&2; exit 1 ;; esac
    archive="deploykit_${version}_${os}_${arch}.tar.gz"
    if [ -f "$base/dist/$archive" ]; then
        (cd "$base/dist" && if command -v sha256sum >/dev/null; then sha256sum -c "$archive.sha256"; else shasum -a 256 -c "$archive.sha256"; fi)
        tar -xzf "$base/dist/$archive" -C "$tmp" deploykit
        binary="$tmp/deploykit"
    elif command -v cargo >/dev/null; then
        cargo install --locked --path "$base" --root "$tmp" --target-dir "${CARGO_TARGET_DIR:-$base/target}"
        binary="$tmp/bin/deploykit"
    else
        echo "Extraire l’archive de sa plateforme, ou installer Rust et Cargo pour compiler les sources." >&2
        exit 1
    fi
fi
mkdir -p -- "$bin_dir"
target=$(mktemp "$bin_dir/.deploykit.XXXXXX")
install -m 755 "$binary" "$target"
mv -f -- "$target" "$bin_dir/deploykit"
target=""
echo "Installé dans $bin_dir/deploykit"
