#!/bin/sh
# Run inside Linux with Rust, libasound2-dev, pkg-config and ffmpeg installed.
# Usage: sh scripts/dist-linux.sh <amd64|arm64> <new-output-directory>
# Archive naming rule (shared with dist.sh and install.sh):
#   yamusiq-<version>-<os>-<arch>.tar.gz.
set -eu
arch=${1:?expected amd64 or arm64}
out=${2:?expected output directory}
case "$arch:$(uname -m)" in amd64:x86_64|arm64:aarch64) ;; *) echo 'architecture mismatch' >&2; exit 1 ;; esac
root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
mkdir -p "$out"
out=$(CDPATH= cd -- "$out" && pwd)
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$root/Cargo.toml" | head -1)
archive="yamusiq-$version-linux-$arch.tar.gz"
test ! -e "$out/$archive"
cd "$root"
cargo build --release --locked
cargo test --locked
sh scripts/test-linux-launcher.sh
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/libexec"
cp "${CARGO_TARGET_DIR:-target}/release/yamusiq" "$stage/libexec/yamusiq"
cp scripts/linux-launcher.sh "$stage/yamusiq"
chmod 755 "$stage/yamusiq" "$stage/libexec/yamusiq"
cp docs/linux.md "$stage/README.md"
"$stage/yamusiq" --version
"$stage/yamusiq" --help
ldd "$stage/libexec/yamusiq"
file "$stage/libexec/yamusiq"
# Exercise the packaged launcher with a real missing ffmpeg.
mkdir "$stage/no-ffmpeg"
for cmd in readlink dirname ldd cat; do ln -s "$(command -v "$cmd")" "$stage/no-ffmpeg/$cmd"; done
if PATH="$stage/no-ffmpeg" "$stage/yamusiq" --version > "$stage/missing.log" 2>&1; then
    echo 'missing ffmpeg was not detected' >&2; exit 1
fi
grep -q 'ffmpeg is missing' "$stage/missing.log"
tar -czf "$out/$archive" -C "$stage" yamusiq libexec README.md
# Unpack and execute exactly the shipped bytes.
mkdir "$stage/unpacked"
tar -xzf "$out/$archive" -C "$stage/unpacked"
"$stage/unpacked/yamusiq" --version
(cd "$out" && sha256sum "$archive" > "$archive.sha256" && sha256sum -c "$archive.sha256")
echo "Verified Linux $arch archive: $out/$archive"
