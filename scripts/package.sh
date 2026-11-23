#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
root=$(pwd -P)
version=$(cat VERSION)
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
cp VERSION LICENSE NOTICE README.md install.sh "$tmp/"
cp -R examples licenses "$tmp/"
mkdir -p dist
if [[ $# -eq 0 ]]; then
    set -- x86_64-unknown-linux-musl aarch64-unknown-linux-musl
    if [[ "$(uname -s)" == Darwin ]]; then
        set -- "$@" x86_64-apple-darwin aarch64-apple-darwin
    fi
fi

# rustup provides both rust-lld and the static C runtime for these musl targets.
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=${CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER:-rust-lld}
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=${CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER:-rust-lld}
# Keep developer directory names out of panic locations in public archives.
# Cargo's separator also works with paths containing spaces.
if [[ -z "${RUSTFLAGS:-}${CARGO_ENCODED_RUSTFLAGS:-}" ]]; then
    export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/builder"$'\x1f'"--remap-path-prefix=$root=/src/deploykit"
fi
target_dir=${CARGO_TARGET_DIR:-target}
for target in "$@"; do
    case "$target" in
        x86_64-unknown-linux-musl) platform=linux_amd64 ;;
        aarch64-unknown-linux-musl) platform=linux_arm64 ;;
        x86_64-apple-darwin) platform=darwin_amd64 ;;
        aarch64-apple-darwin) platform=darwin_arm64 ;;
        *) echo "Cible non prise en charge : $target" >&2; exit 2 ;;
    esac
    "${CARGO:-cargo}" build --locked --release --target "$target" --target-dir "$target_dir"
    install -m 755 "$target_dir/$target/release/deploykit" "$tmp/deploykit"
    archive="deploykit_${version}_${platform}.tar.gz"
    COPYFILE_DISABLE=1 tar -C "$tmp" -czf "$tmp/$archive" deploykit VERSION LICENSE NOTICE README.md install.sh examples licenses
    mv "$tmp/$archive" "$root/dist/$archive"
    (cd dist && if command -v sha256sum >/dev/null; then sha256sum "$archive"; else shasum -a 256 "$archive"; fi) >"dist/$archive.sha256"
    echo "dist/$archive"
done
