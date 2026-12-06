# Linux builds

Supports amd64 (x86_64) and arm64 (aarch64). Requires glibc 2.36+
(Debian 12+, Ubuntu 24.04+), FFmpeg and ALSA runtime libraries, plus `xsel`
(X11) or `wl-clipboard` (Wayland) to copy track links.

## Dependencies

Debian 12:

```sh
sudo apt-get update
sudo apt-get install ffmpeg libasound2 xsel wl-clipboard
```

Ubuntu 24.04+ / newer Debian releases: install `libasound2t64` instead.
Fedora / Arch: the ALSA package is `alsa-lib`; install FFmpeg, `xsel` and `wl-clipboard` as well.
The launcher checks that FFmpeg runs and that the executable's shared
libraries (including `libasound.so.2`) resolve before starting the player.
No packages are installed automatically. The check also runs for --help
and --version. Invoke `yamusiq`, not the internal `libexec/yamusiq` binary.

## Install

Use the same installer as macOS; it detects Linux and selects amd64 or arm64:

```sh
curl -fsSL https://raw.githubusercontent.com/razil3/yamusiq/master/scripts/install.sh | sh
yamusiq
```

The installer requires the release's SHA256 manifest, verifies the archive,
and installs the entire launcher + `libexec/` layout under
`~/.local/opt/yamusiq/`. It links `yamusiq` into `/usr/local/bin` if writable,
otherwise `~/.local/bin`. It prints the selected paths and PATH instructions.
Rerun the same command to update; previous Linux installations are preserved.

If dependencies are missing, the installer asks for confirmation on the
terminal before using apt, dnf or pacman (with sudo if needed). To explicitly
allow this in a noninteractive install, pass `YAMUSIQ_INSTALL_DEPS=1` to `sh`;
use `0` to refuse package installation. The launcher itself never installs
packages. Settings and music files are not changed by installation.

### Manual installation

Alternatively, extract the entire archive into a permanent directory and
symlink its launcher into your PATH. Do not copy the launcher on its own:

```sh
mkdir -p ~/.local/opt/yamusiq ~/.local/bin
tar -xzf yamusiq-1.3.1-linux-arm64.tar.gz -C ~/.local/opt/yamusiq
ln -s ~/.local/opt/yamusiq/yamusiq ~/.local/bin/yamusiq
yamusiq --version
yamusiq
```

For amd64 use the `linux-amd64` archive instead. Choose an empty install
directory, or back up an existing installation before replacing files.
Ensure `~/.local/bin` is in PATH. The first interactive launch signs in to
Yandex Music. Config: `~/.config/yamusiq`; library: `~/Library/yamusiq`.
System media controls use MPRIS on Linux (media keys, desktop panels, `playerctl`); macOS uses its own native controls.

## Build and verification

The repository provides `scripts/linux.Dockerfile` (Rust + ALSA development
headers + FFmpeg). In a native Linux environment with these prerequisites:

```sh
CARGO_TARGET_DIR=/tmp/yamusiq-target sh scripts/dist-linux.sh arm64 /tmp/linux-dist
```

Use `amd64` on x86_64. Packaging runs the Rust tests, isolated dependency
failure tests, version/help smoke checks and archive extraction/checksum
verification. Account-dependent live tests remain ignored. These checks
do not replace testing playback on a real Linux audio device.
