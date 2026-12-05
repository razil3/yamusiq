#!/bin/sh
# Isolated launcher contract tests; no account or audio hardware required.
set -eu
root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/app/libexec" "$work/bin"
cp "$root/scripts/linux-launcher.sh" "$work/app/yamusiq"
chmod +x "$work/app/yamusiq"
cat > "$work/app/libexec/yamusiq" <<'EOF'
#!/bin/sh
printf 'EXEC'
printf ' <%s>' "$@"
printf '\n'
EOF
cat > "$work/bin/ffmpeg" <<'EOF'
#!/bin/sh
exit "${FFMPEG_STATUS:-0}"
EOF
cat > "$work/bin/ldd" <<'EOF'
#!/bin/sh
printf '%s\n' "${LIBRARIES:-libasound.so.2 => /lib/libasound.so.2}"
exit "${LDD_STATUS:-0}"
EOF
chmod +x "$work/bin/ffmpeg" "$work/bin/ldd" "$work/app/libexec/yamusiq"
export PATH="$work/bin:$PATH"
expect_failure() {
    if "$work/app/yamusiq" > "$work/output" 2>&1; then
        echo 'launcher unexpectedly succeeded' >&2; exit 1
    fi
    ! grep -q EXEC "$work/output"
    grep -q "$1" "$work/output"
}
"$work/app/yamusiq" --help 'two words' > "$work/output"
grep -q 'EXEC <--help> <two words>' "$work/output"
export FFMPEG_STATUS=127
expect_failure 'ffmpeg is missing'
export FFMPEG_STATUS=0 LIBRARIES='libasound.so.2 => not found'
expect_failure 'libasound2t64'
export FFMPEG_STATUS=127
expect_failure 'ffmpeg is missing'
grep -q libasound2t64 "$work/output"
export FFMPEG_STATUS=0 LIBRARIES='libother.so => not found'
expect_failure libother
export LDD_STATUS=1
expect_failure 'cannot check runtime libraries'
unset LDD_STATUS LIBRARIES
ln -s "$work/app/yamusiq" "$work/bin/yamusiq"
yamusiq --version | grep -q 'EXEC <--version>'
echo 'Linux launcher tests passed'
