# Zenkumo

A single-user, self-hosted cloud aggregator. It pools many storage accounts, across different cloud platforms, into one Virtual Drive, keeping Replicas of each file on several of them so that losing any one account loses no data. The Instance encrypts every file before any of it reaches a storage account.

A **Zenkumo Instance** runs on a machine you own and serves the Virtual Drive over WebDAV. Your other computers are **Devices**: each reaches the Instance with its own revocable Device Token, from the `zenkumo` command line or the desktop app. The words used here are defined in [GLOSSARY.md](GLOSSARY.md).

## Install

Every [GitHub Release](https://github.com/TVKain/zenkumo/releases) has these files, all listed in `SHA256SUMS`:

| | |
|---|---|
| `zenkumo-<version>-<target>` | The `zenkumo` binary: the Instance (`zenkumo serve`) and the command line. Linux (static, x86_64 and aarch64), macOS (Apple Silicon), Windows (x86_64). |
| `zenkumo-desktop-<version>-x86_64.AppImage` | The desktop app for Linux. |
| `zenkumo-desktop-<version>-aarch64-apple-darwin.dmg` | The desktop app for macOS (Apple Silicon). |
| `zenkumo-desktop-<version>-x86_64-pc-windows-msvc.zip` | The desktop app for Windows. |

The Instance also ships as a container image, `ghcr.io/tvkain/zenkumo`; to run it with Docker Compose, see [`packaging/compose.yaml`](packaging/compose.yaml). To run it under systemd, see [`packaging/zenkumo.service`](packaging/zenkumo.service).

Check a download against `SHA256SUMS`:

```sh
sha256sum --ignore-missing -c SHA256SUMS
```

### The desktop app

The desktop app is a Device. It needs the Instance's address, and one of:

- **A Setup Code,** for a new Instance's first Device. The Instance prints it at startup, in its log (`docker compose logs zenkumo`), and it works once.
- **A Device Token,** for every Device after that. Make one on the Devices page of a Device that's already signed in, or with `zenkumo device add <name>` on the Instance.

The builds are **not signed** yet (#136), so each OS warns about them the first time:

- **macOS:** open the `.dmg` and drag Zenkumo to Applications. The first time you open it, macOS says it can't check the app for malicious software. Choose Done, then go to System Settings → Privacy & Security and choose Open Anyway.
- **Windows:** unzip it and run `Zenkumo\zenkumo-desktop.exe`. SmartScreen says "Windows protected your PC". Choose More info, then Run anyway.
- **Linux:** make the AppImage executable and run it:

  ```sh
  chmod +x zenkumo-desktop-*.AppImage
  ./zenkumo-desktop-*.AppImage
  ```

  It needs Vulkan, `libxkbcommon-x11` and FUSE. On Debian or Ubuntu: `sudo apt install libvulkan1 mesa-vulkan-drivers libxkbcommon-x11-0 fuse3`. Without FUSE, run it with `--appimage-extract-and-run`. The Device Token is kept in the Secret Service keyring, such as GNOME Keyring or KWallet.

Closing the window leaves the app in the tray, where it says how the Instance is and tells you when a Storage Account becomes Unavailable, the Instance can't be reached for over a minute, or a Scrub finds problems. Quit it from the tray's menu. Settings → Start at login starts it in the tray when you log in. On GNOME the tray needs the AppIndicator extension; without a tray, closing the window quits the app as before.

## Documentation

- [docs/adr/](docs/adr/): the decisions behind the design, and why.
- [docs/webdav-clients.md](docs/webdav-clients.md): how Finder, Explorer and other WebDAV clients get on with the Instance.
- [docs/benchmarks.md](docs/benchmarks.md): how fast it is.
