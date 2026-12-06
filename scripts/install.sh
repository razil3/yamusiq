#!/bin/sh
# One installer for macOS (Apple Silicon/Intel) and Linux (amd64/arm64).
# curl -fsSL https://raw.githubusercontent.com/razil3/yamusiq/master/scripts/install.sh | sh
# Options: YAMUSIQ_VERSION, YAMUSIQ_BIN_DIR, YAMUSIQ_APP_DIR, REPO.
# Missing dependencies: ask on /dev/tty, or YAMUSIQ_INSTALL_DEPS=1 to consent
# explicitly in noninteractive runs (0 refuses package-manager changes).
set -eu
fail() { echo "yamusiq: $*" >&2; exit 1; }
for tool in curl tar; do command -v "$tool" >/dev/null 2>&1 || fail "install $tool first"; done
os=$(uname -s)
arch=$(uname -m)
case "$os" in
    Darwin)
        if [ "$arch" = x86_64 ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = 1 ]; then arch=arm64; fi
        case "$arch" in arm64|x86_64) ;; *) fail "unsupported architecture: $arch" ;; esac
        suffix="macos-$arch"
        ;;
    Linux)
        case "$arch" in x86_64) arch=amd64 ;; aarch64|arm64) arch=arm64 ;; *) fail "unsupported architecture: $arch" ;; esac
        glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null) || fail 'Linux builds require glibc 2.36+ (not musl)'
        printf '%s\n' "$glibc" | awk '{split($2,v,"."); exit !(v[1]>2 || (v[1]==2 && v[2]>=36))}' || fail "glibc 2.36+ required; found $glibc"
        suffix="linux-$arch"
        ;;
    *) fail "unsupported system: $os" ;;
esac

REPO="${REPO:-razil3/yamusiq}"
VERSION="${YAMUSIQ_VERSION:-latest}"
BASE="https://github.com/$REPO/releases"
if [ "$VERSION" = latest ]; then
    VERSION=$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -1)
    [ -n "$VERSION" ] || fail 'cannot determine the latest release; set YAMUSIQ_VERSION=v1.3.0'
    tag="$VERSION"
else
    # Preserve releases whose tag is spelled without the conventional v prefix.
    tag=$(curl -fsSL "https://api.github.com/repos/$REPO/tags?per_page=100" \
        | grep -o '"name": *"[^"]*"' | sed 's/.*"\([^"]*\)"$/\1/' \
        | while read -r t; do [ "${t#v}" = "${VERSION#v}" ] && echo "$t" && break; done)
    tag="${tag:-$VERSION}"
fi
file="yamusiq-${VERSION#v}-$suffix.tar.gz"
tmp=$(mktemp -d "${TMPDIR:-/tmp}/yamusiq-install.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' HUP INT TERM
mkdir "$tmp/download" "$tmp/unpacked"
echo "yamusiq: $os / $arch — downloading $file"
curl -fsSL "$BASE/download/$tag/$file" -o "$tmp/download/$file" || fail "cannot download $file from release $tag"
curl -fsSL "$BASE/download/$tag/SHA256SUMS" -o "$tmp/download/SHA256SUMS" || fail 'SHA256SUMS is unavailable; refusing an unverified installation'
# Verify exactly one archive, never unrelated filenames from the manifest.
expected=$(awk -v name="$file" '$2 == name {print $1}' "$tmp/download/SHA256SUMS")
[ "${#expected}" = 64 ] && ! printf '%s' "$expected" | grep -q '[^0-9a-fA-F]' || fail "missing or invalid checksum for $file"
if command -v sha256sum >/dev/null 2>&1; then
    actual=$(sha256sum "$tmp/download/$file" | awk '{print $1}')
else
    command -v shasum >/dev/null 2>&1 || fail 'install sha256sum or shasum first'
    actual=$(shasum -a 256 "$tmp/download/$file" | awk '{print $1}')
fi
[ "$actual" = "$expected" ] || fail "checksum mismatch for $file; not installing"
echo 'yamusiq: SHA256 verified'
tar -xzf "$tmp/download/$file" -C "$tmp/unpacked" || fail 'cannot unpack release archive'

consent_dependencies() {
    case "${YAMUSIQ_INSTALL_DEPS:-ask}" in
        1) return 0 ;;
        0) fail 'dependencies missing; install them manually or rerun with YAMUSIQ_INSTALL_DEPS=1' ;;
        ask)
            # stdin carries this script when invoked through curl | sh.
            if ! ( : < /dev/tty ) 2>/dev/null; then
                fail 'dependencies missing; rerun in a terminal or set YAMUSIQ_INSTALL_DEPS=1 to allow installation'
            fi
            printf 'yamusiq: install the missing dependencies using your package manager? [y/N] ' > /dev/tty
            read -r answer < /dev/tty || fail 'no dependency-installation confirmation received'
            case "$answer" in y|Y|yes|YES) ;; *) fail 'dependency installation cancelled' ;; esac
            ;;
        *) fail 'YAMUSIQ_INSTALL_DEPS must be 1, 0, or ask' ;;
    esac
}
as_root() {
    if [ "$(id -u)" = 0 ]; then "$@"; else
        command -v sudo >/dev/null 2>&1 || fail 'sudo is required to install dependencies'
        sudo "$@"
    fi
}
need_ffmpeg=false
if ! command -v ffmpeg >/dev/null 2>&1 || ! ffmpeg -version >/dev/null 2>&1; then
    need_ffmpeg=true
    echo 'yamusiq: FFmpeg is missing or cannot run'
fi
if [ "$os" = Linux ]; then
    [ -x "$tmp/unpacked/yamusiq" ] && [ -x "$tmp/unpacked/libexec/yamusiq" ] || fail 'Linux archive is missing its launcher or libexec/yamusiq'
    command -v ldd >/dev/null 2>&1 || fail 'ldd is required to check Linux runtime libraries'
    libs=$(LC_ALL=C ldd "$tmp/unpacked/libexec/yamusiq" 2>&1) || fail "cannot inspect runtime libraries: $libs"
    need_alsa=false
    case "$libs" in *'libasound.so.2 => not found'*) need_alsa=true; echo 'yamusiq: ALSA is missing (libasound2 / libasound2t64)' ;; esac
    if "$need_ffmpeg" || "$need_alsa"; then
        consent_dependencies
        if command -v apt-get >/dev/null 2>&1; then
            as_root apt-get update
            set --
            if "$need_ffmpeg"; then set -- "$@" ffmpeg; fi
            if "$need_alsa"; then
                if LC_ALL=C apt-cache policy libasound2t64 | grep -Eq 'Candidate: [0-9]'; then
                    set -- "$@" libasound2t64
                else set -- "$@" libasound2; fi
            fi
            as_root apt-get install -y "$@"
        elif command -v dnf >/dev/null 2>&1; then
            set --
            if "$need_ffmpeg"; then set -- "$@" ffmpeg; fi
            if "$need_alsa"; then set -- "$@" alsa-lib; fi
            as_root dnf install -y "$@"
        elif command -v pacman >/dev/null 2>&1; then
            set --
            if "$need_ffmpeg"; then set -- "$@" ffmpeg; fi
            if "$need_alsa"; then set -- "$@" alsa-lib; fi
            as_root pacman -S --needed --noconfirm "$@"
        else fail 'no supported package manager; install FFmpeg and libasound.so.2 manually'; fi
    fi
    # Verify dependencies and executable before touching an existing install.
    "$tmp/unpacked/yamusiq" --version
elif "$need_ffmpeg"; then
    command -v brew >/dev/null 2>&1 || fail 'install Homebrew from https://brew.sh, then rerun this installer for FFmpeg'
    consent_dependencies
    brew install ffmpeg
    ffmpeg -version >/dev/null 2>&1 || fail 'FFmpeg still cannot run'
fi

bin_dir="${YAMUSIQ_BIN_DIR:-}"
if [ -z "$bin_dir" ]; then
    if [ -w /usr/local/bin ]; then bin_dir=/usr/local/bin; else bin_dir="$HOME/.local/bin"; fi
fi
mkdir -p "$bin_dir"
bin_dir=$(CDPATH= cd -- "$bin_dir" && pwd)
[ ! -d "$bin_dir/yamusiq" ] || fail "refusing to replace a directory: $bin_dir/yamusiq"
if [ "$os" = Linux ]; then
    app_dir="${YAMUSIQ_APP_DIR:-$HOME/.local/opt/yamusiq}"
    mkdir -p "$app_dir"
    app_dir=$(CDPATH= cd -- "$app_dir" && pwd)
    # Each install gets a fresh directory. Previous versions stay intact;
    # only the command symlink is replaced, after all checks have succeeded.
    installed=$(mktemp -d "$app_dir/${VERSION#v}-$arch.XXXXXX")
    cp -R "$tmp/unpacked/." "$installed/"
    ln -sfnT "$installed/yamusiq" "$bin_dir/yamusiq"
    echo "yamusiq: player installed to $installed"
elif [ -d "$tmp/unpacked/yamusiq.app" ]; then
    app_dir="${YAMUSIQ_APP_DIR:-$HOME/Applications}"
    mkdir -p "$app_dir"
    app_dir=$(CDPATH= cd -- "$app_dir" && pwd)
    app="$app_dir/yamusiq.app"
    /usr/bin/codesign --verify --deep --strict "$tmp/unpacked/yamusiq.app"
    if [ -e "$app" ] || [ -L "$app" ]; then
        if [ -L "$app" ] || [ "$(/usr/bin/plutil -extract CFBundleIdentifier raw -o - "$app/Contents/Info.plist" 2>/dev/null || true)" != io.github.razil3.yamusiq ]; then
            fail "refusing to replace an unrelated app: $app"
        fi
        mv "$app" "$tmp/previous.app"
    fi
    if ! /usr/bin/ditto "$tmp/unpacked/yamusiq.app" "$app"; then
        if [ -d "$tmp/previous.app" ]; then
            rm -rf "$app"
            /usr/bin/ditto "$tmp/previous.app" "$app"
        fi
        exit 1
    fi
    ln -sf "$app/Contents/MacOS/yamusiq" "$bin_dir/yamusiq"
    echo "yamusiq: application installed to $app (no Dock icon)"
else
    # Older macOS single-binary releases remain installable.
    [ ! -L "$bin_dir/yamusiq" ] || fail 'refusing to overwrite a symlink with a legacy binary'
    install -m 755 "$tmp/unpacked/yamusiq" "$bin_dir/yamusiq"
fi

echo "yamusiq: installed to $bin_dir/yamusiq"
case ":$PATH:" in
    *":$bin_dir:"*) echo 'yamusiq: ready — run yamusiq' ;;
    *) echo "yamusiq: run $bin_dir/yamusiq"
       echo "yamusiq: add to your shell profile: export PATH=\"$bin_dir:\$PATH\"" ;;
esac
"$bin_dir/yamusiq" --version
