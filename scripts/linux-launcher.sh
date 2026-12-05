#!/bin/sh
# The ELF executable links ALSA, so dependencies must be checked before exec.
set -eu
self=$(readlink -f -- "$0")
binary="$(dirname -- "$self")/libexec/yamusiq"
if [ ! -x "$binary" ]; then
    echo "yamusiq: executable missing: $binary. Extract the complete archive." >&2
    exit 1
fi
failed=false
if ! command -v ffmpeg >/dev/null 2>&1 || ! ffmpeg -version >/dev/null 2>&1; then
    echo 'yamusiq: ffmpeg is missing or cannot run.' >&2
    failed=true
fi
if ! dependencies=$(LC_ALL=C ldd "$binary" 2>&1); then
    echo "yamusiq: cannot check runtime libraries: $dependencies" >&2
    exit 1
fi
case "$dependencies" in
    *'libasound.so.2 => not found'*)
        echo 'yamusiq: ALSA (libasound.so.2) is missing: install libasound2 or libasound2t64.' >&2
        failed=true ;;
esac
case "$dependencies" in
    *'not found'*)
        printf '%s\n' "$dependencies" >&2
        failed=true ;;
esac
if "$failed"; then
    cat >&2 <<'HELP'
Debian / Ubuntu:
  sudo apt-get update
  sudo apt-get install ffmpeg libasound2
Ubuntu 24.04+ / newer Debian releases: use libasound2t64 instead of libasound2.
Fedora: install ffmpeg and alsa-lib; Arch Linux: ffmpeg and alsa-lib.
Install the packages for your system and then run yamusiq again.
HELP
    exit 1
fi
exec "$binary" "$@"
