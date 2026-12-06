#!/bin/sh
# Isolated installer tests: fake network, package managers and runtime libraries.
# Never installs packages or touches the real user's installation.
set -eu
root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/mock" "$work/releases" "$work/stage/libexec" "$work/state"
cat > "$work/stage/libexec/yamusiq" <<'EOF'
#!/bin/sh
echo 'yamusiq 1.3.0'
EOF
cp "$root/scripts/linux-launcher.sh" "$work/stage/yamusiq"
chmod +x "$work/stage/yamusiq" "$work/stage/libexec/yamusiq"
for arch in amd64 arm64; do
    tar -czf "$work/releases/yamusiq-1.3.0-linux-$arch.tar.gz" -C "$work/stage" yamusiq libexec
done
# Legacy macOS archives exercise architecture/Rosetta selection without codesign.
for arch in arm64 x86_64; do
    tar -czf "$work/releases/yamusiq-1.3.0-macos-$arch.tar.gz" -C "$work/stage/libexec" yamusiq
done
(cd "$work/releases" && shasum -a 256 ./*.tar.gz | sed 's@  ./@  @' > SHA256SUMS)
cat > "$work/mock/curl" <<'EOF'
#!/bin/sh
url=; out=
while [ "$#" -gt 0 ]; do
    case "$1" in -o) out=$2; shift 2 ;; -*) shift ;; *) url=$1; shift ;; esac
done
case "$url" in
    */releases/latest) echo '{"tag_name": "v1.3.0"}'; exit 0 ;;
    *tags*) echo '[{"name": "v1.3.0"}]'; exit 0 ;;
esac
file=${url##*/}
printf '%s\n' "$file" >> "$STATE/downloads"
if [ "$file" = SHA256SUMS ] && [ "${NO_SUMS:-0}" = 1 ]; then exit 22; fi
cp "$RELEASES/$file" "$out"
if [ "${BAD_SUM:-0}" = 1 ] && [ "$file" = SHA256SUMS ]; then
    sed 's/^[0-9a-f]*/0000000000000000000000000000000000000000000000000000000000000000/' "$out" > "$out.new"
    mv "$out.new" "$out"
fi
EOF
cat > "$work/mock/uname" <<'EOF'
#!/bin/sh
case "$1" in -s) echo "${TEST_OS:-Linux}" ;; -m) echo "${TEST_ARCH:-x86_64}" ;; esac
EOF
cat > "$work/mock/getconf" <<'EOF'
#!/bin/sh
echo "glibc ${TEST_GLIBC:-2.36}"
EOF
cat > "$work/mock/sysctl" <<'EOF'
#!/bin/sh
echo "${ROSETTA:-0}"
EOF
cat > "$work/mock/ffmpeg" <<'EOF'
#!/bin/sh
if [ "${NO_FFMPEG:-0}" = 1 ] && [ ! -e "$STATE/ffmpeg" ]; then exit 127; fi
EOF
cat > "$work/mock/ldd" <<'EOF'
#!/bin/sh
if [ "${NO_ALSA:-0}" = 1 ] && [ ! -e "$STATE/alsa" ]; then
    echo 'libasound.so.2 => not found'
else echo 'libasound.so.2 => /lib/libasound.so.2'; fi
EOF
cat > "$work/mock/apt-get" <<'EOF'
#!/bin/sh
echo "apt-get $*" >> "$STATE/packages"
if [ "$1" = install ]; then touch "$STATE/ffmpeg" "$STATE/alsa"; fi
EOF
cat > "$work/mock/apt-cache" <<'EOF'
#!/bin/sh
if [ "${T64:-0}" = 1 ]; then echo 'Candidate: 1.2.11'; else echo 'Candidate: (none)'; fi
EOF
cat > "$work/mock/id" <<'EOF'
#!/bin/sh
echo 0
EOF
cat > "$work/mock/brew" <<'EOF'
#!/bin/sh
echo "brew $*" >> "$STATE/packages"
touch "$STATE/ffmpeg"
EOF
cat > "$work/mock/ln" <<'EOF'
#!/bin/sh
# Allow Linux-only symlink semantics to be exercised on a macOS test host.
if [ "$1" = -sfnT ]; then shift; exec /bin/ln -sfn "$@"; fi
exec /bin/ln "$@"
EOF
chmod +x "$work/mock/"*
export PATH="$work/mock:$PATH" RELEASES="$work/releases" STATE="$work/state"
export HOME="$work/home" YAMUSIQ_APP_DIR="$work/apps" YAMUSIQ_BIN_DIR="$work/bin" YAMUSIQ_INSTALL_DEPS=0
run() { sh "$root/scripts/install.sh" > "$work/log" 2>&1 || { cat "$work/log" >&2; return 1; }; }
reject() {
    if sh "$root/scripts/install.sh" > "$work/log" 2>&1; then echo "unexpected success: $1" >&2; exit 1; fi
    grep -F "$1" "$work/log" >/dev/null || { cat "$work/log" >&2; exit 1; }
}
export TEST_ARCH=x86_64
run
grep -q linux-amd64 "$STATE/downloads"
test -L "$work/bin/yamusiq"
first=$(readlink "$work/bin/yamusiq")
run
test -x "$first"
test "$(readlink "$work/bin/yamusiq")" != "$first"
export TEST_ARCH=aarch64
run
grep -q linux-arm64 "$STATE/downloads"
export YAMUSIQ_VERSION=1.3.0
run
unset YAMUSIQ_VERSION
before=$(readlink "$work/bin/yamusiq")
export BAD_SUM=1
reject 'checksum mismatch'
test "$(readlink "$work/bin/yamusiq")" = "$before"
unset BAD_SUM
export NO_SUMS=1
reject 'refusing an unverified installation'
unset NO_SUMS
export TEST_GLIBC=2.35
reject 'glibc 2.36+ required'
unset TEST_GLIBC
export TEST_ARCH=riscv64
reject 'unsupported architecture'
export TEST_ARCH=aarch64 NO_FFMPEG=1 NO_ALSA=1
reject 'dependencies missing'
test ! -e "$STATE/packages"
export YAMUSIQ_INSTALL_DEPS=1 T64=1
run
grep -q 'install -y ffmpeg libasound2t64' "$STATE/packages"
rm "$STATE/ffmpeg" "$STATE/alsa"
export T64=0
run
grep -q 'install -y ffmpeg libasound2$' "$STATE/packages"
unset NO_FFMPEG NO_ALSA
# Use a fresh command path for legacy macOS single-binary archives.
export TEST_OS=Darwin TEST_ARCH=x86_64 YAMUSIQ_BIN_DIR="$work/mac-intel"
run
grep -q 'yamusiq-1.3.0-macos-x86_64.tar.gz' "$STATE/downloads"
export ROSETTA=1 YAMUSIQ_BIN_DIR="$work/mac-rosetta" NO_FFMPEG=1
rm "$STATE/ffmpeg"
run
grep -q 'yamusiq-1.3.0-macos-arm64.tar.gz' "$STATE/downloads"
grep -q 'brew install ffmpeg' "$STATE/packages"
echo 'Unified installer tests passed'
