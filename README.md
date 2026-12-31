# Slintfin

A [Jellyfin](https://jellyfin.org) client for the desktop, made with Rust,
[Slint](https://slint.dev) and [mpv](https://mpv.io).

# Requests with Seerr
Enter the address of your [Seerr](https://seerr.dev) server in the settings. The search then
also shows movies and shows that you can request. The app signs you in with Quick Connect,
or asks for your Jellyfin password if the server doesn't have that.

Posters of those titles are loaded from TMDB directly.

# Building

## Windows
Install Rust and the Visual Studio C++ build tools. Then download libmpv into `libs\`
and build:
```powershell
powershell -ExecutionPolicy Bypass -File packaging\get-libmpv.ps1
cargo build --release
```
To run it, `libmpv-2.dll` has to be next to the `.exe` or in the `PATH`.

## Linux
Install Rust and the development packages of libmpv (2.0 or newer), fontconfig and
OpenSSL. On Ubuntu 24.04 or Debian 12, or newer:
```sh
sudo apt install build-essential pkg-config libmpv-dev libfontconfig-dev libssl-dev zsync
cargo build --release
```
`sh packaging/appimage.sh` then makes an AppImage of it in `target/`.

## Releases
Push a tag like `v0.2.0`. GitHub Actions then builds a zip for Windows and an AppImage,
and adds them to a draft release. The version in `Cargo.toml` should be the same.

The app checks GitHub Releases for newer versions. Windows installs updates after the app
closes; other platforms show a notice and link to the release. Change this in Settings.
Build without update support with `cargo build --no-default-features`.

# Finding problems
The settings page can open the log file, and set how much is written to it. For most
problems, choose "Debug" and make the problem happen again. If the app doesn't get that
far, start it with the environment variable `SLINTFIN_LOG` set to `debug` or `trace`.

Access tokens are removed from the log, but it has the names of videos and, in some
messages, the address of the server.

The file is `log.txt`, next to the settings. The log from the run before is `log.old.txt`.
- Windows: `%LOCALAPPDATA%\Slintfin\data\`
- Linux: `~/.local/share/slintfin/`
- macOS: `~/Library/Application Support/Slintfin/`

# License
Slintfin is under the [MIT license](LICENSE). The downloads also contain software under
other licenses, see [packaging/licenses](packaging/licenses/README.txt).

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)
