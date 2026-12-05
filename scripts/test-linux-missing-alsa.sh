#!/bin/sh
# Destructive to the container's runtime, NOT for use on the host.
# Run ONLY in a fresh disposable Docker container, with an extracted archive.
set -eu
app=${1:?expected extracted archive directory}
test -e /.dockerenv || { echo 'requires a disposable Docker container' >&2; exit 1; }
test "$(id -u)" = 0
"$app/yamusiq" --version
library=$(ldd "$app/libexec/yamusiq" | awk '$1 == "libasound.so.2" { print $3 }')
test -n "$library" && test -e "$library"
# Temporarily hide only the ALSA runtime inside this throw-away container.
test ! -e "$library.yamusiq-test"
mv "$library" "$library.yamusiq-test"
trap 'mv "$library.yamusiq-test" "$library"' EXIT
if "$app/yamusiq" --version > /tmp/yamusiq-missing-alsa.log 2>&1; then
    echo 'launcher failed to block missing ALSA' >&2; exit 1
fi
cat /tmp/yamusiq-missing-alsa.log
grep -q 'ALSA (libasound.so.2) is missing' /tmp/yamusiq-missing-alsa.log
grep -q libasound2t64 /tmp/yamusiq-missing-alsa.log
! grep -q '^yamusiq 1' /tmp/yamusiq-missing-alsa.log
mv "$library.yamusiq-test" "$library"
trap - EXIT
"$app/yamusiq" --version
echo 'Real missing-ALSA check passed'
