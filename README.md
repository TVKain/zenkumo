# Zenkumo

A self-hosted cloud aggregator. It pools many storage accounts, across different cloud platforms, into one Virtual Drive, keeping Replicas of each file on several of them so that losing any one account loses no data. The Instance encrypts every file before any of it reaches a storage account.

A **Zenkumo Instance** runs on a machine you own and serves the Virtual Drive over WebDAV. You reach it from any computer, with the `zenkumo` command line or the desktop app, by signing in with your name and **Password**. The first **User** is the **Owner**; every User added after is an **Admin**. Each computer's **Sign-in** can be signed out on its own. File managers and other WebDAV clients sign in with your name and an **App Password**, which you can revoke on its own. The words used here are defined in [GLOSSARY.md](GLOSSARY.md).

## Install

On Linux with systemd, one line sets up the Instance as a service:

```sh
curl -fsSL https://github.com/TVKain/zenkumo/releases/latest/download/install.sh | sh
```

It fetches the `zenkumo` binary for this box, checks it against `SHA256SUMS`, and runs `zenkumo install`, which asks for sudo, starts the Instance, and says its address and a one-time **Setup Code**. `sh -s -- --user` sets up a service of your own instead, without sudo. Run it again to upgrade. See [Installing an Instance](docs/operation/installing.md) for upgrading, `zenkumo status`, uninstalling and Tailscale.

Without systemd, or in a container, run the image `ghcr.io/tvkain/zenkumo` with Docker Compose: see [`packaging/compose.yaml`](packaging/compose.yaml). Its log has the Setup Code: `docker compose logs zenkumo`.

### The first sign-in

Open the [desktop app](#the-desktop-app) and sign in with the Instance's address and the Setup Code. You choose your name and Password, and become the **Owner**. You also choose the drive's **Passphrase**, which creates the drive and unlocks it. Tick "Unlock automatically when the Instance starts" to have it unlock itself after a restart: the Instance then keeps the Passphrase, and whoever takes its computer gets every file. From the command line instead:

```sh
zenkumo --instance http://127.0.0.1:7878 setup
```

Then add Storage Accounts, at least two, since each file is kept on two. See [Storage Accounts](docs/user/storage-accounts.md).

### Downloads

Every [GitHub Release](https://github.com/TVKain/zenkumo/releases) has these files, all listed in `SHA256SUMS`:

| | |
|---|---|
| `install.sh` | The one-liner above. |
| `zenkumo-<version>-<target>` | The `zenkumo` binary: the Instance (`zenkumo serve`) and the command line. Linux (static, x86_64 and aarch64), macOS (Apple Silicon), Windows (x86_64). |
| `zenkumo-desktop-<version>-x86_64.AppImage` | The desktop app for Linux. |
| `zenkumo-desktop-<version>-aarch64-apple-darwin.dmg` | The desktop app for macOS (Apple Silicon). |
| `zenkumo-desktop-<version>-x86_64-pc-windows-msvc.zip` | The desktop app for Windows. |

Check a download against `SHA256SUMS`:

```sh
sha256sum --ignore-missing -c SHA256SUMS
```

### Users

Each later User is added by an Admin, with their first Password, and then signs in with `login`. Setting `ZENKUMO_INSTANCE` saves passing `--instance` each time:

```sh
export ZENKUMO_INSTANCE=https://zenkumo.example
zenkumo user add alice    # an Admin, adding Alice
zenkumo login             # Alice, on their own computer
```

For a file manager or other WebDAV client, make an App Password and sign in with your name and it. See [WebDAV clients](docs/user/webdav-clients.md).

```sh
zenkumo app-password add laptop-files
```

`zenkumo sign-in list` lists your Sign-ins, `sign-in sign-out` signs one out, and `app-password revoke` revokes an App Password. See [Signing in](docs/user/signing-in.md) and [Users](docs/operation/users.md).

### The desktop app

The desktop app signs in with the Instance's address, your name and your Password. On a new Instance, the first sign-in also takes the Setup Code, and makes you the Owner.

The app can stay signed in to several Instances: "Add an Instance" at the foot of the sidebar signs in to another, and the list there switches between them. Signing out of one keeps the others.

Each Sign-in's secret is kept in the OS keychain: Keychain on macOS, Credential Manager on Windows, and the Secret Service keyring, such as GNOME Keyring or KWallet, on Linux. Where there is no keychain, it is kept in a file only you can read: see [Signing in](docs/user/signing-in.md).

The builds are **not signed** yet (#136), so each OS warns about them the first time:

- **macOS:** open the `.dmg` and drag Zenkumo to Applications. The first time you open it, macOS says it can't check the app for malicious software. Choose Done, then go to System Settings → Privacy & Security and choose Open Anyway.
- **Windows:** unzip it and run `Zenkumo\zenkumo-desktop.exe`. SmartScreen says "Windows protected your PC". Choose More info, then Run anyway.
- **Linux:** make the AppImage executable and run it:

  ```sh
  chmod +x zenkumo-desktop-*.AppImage
  ./zenkumo-desktop-*.AppImage
  ```

  It needs Vulkan, `libxkbcommon-x11` and FUSE. On Debian or Ubuntu: `sudo apt install libvulkan1 mesa-vulkan-drivers libxkbcommon-x11-0 fuse3`. Without FUSE, run it with `--appimage-extract-and-run`.

Closing the window leaves the app in the tray, where it says how each Instance is and tells you when a Storage Account becomes Unavailable, the Instance can't be reached for over a minute, or a Scrub finds problems. Quit it from the tray's menu. Settings → Start at login starts it in the tray when you log in. On GNOME the tray needs the AppIndicator extension; without a tray, closing the window quits the app as before.

## Documentation

- [docs/adr/](docs/adr/): the decisions behind the design, and why.

### Using Zenkumo

- [docs/user/what-zenkumo-is.md](docs/user/what-zenkumo-is.md): the Virtual Drive, the Instance, Storage Accounts and Users, in one page.
- [docs/user/storage-accounts.md](docs/user/storage-accounts.md): Providers, the Capacity Cap and Reserve, and how an account is doing.
- [docs/user/keeping-files-safe.md](docs/user/keeping-files-safe.md): Chunks, Replicas, the Replication Factor, and the Passphrase.
- [docs/user/upkeep.md](docs/user/upkeep.md): Scrub, Repair and Drain, and Under-replicated files.
- [docs/user/signing-in.md](docs/user/signing-in.md): your Password, the Setup Code, Sign-ins and App Passwords.
- [docs/user/desktop-app.md](docs/user/desktop-app.md): the desktop app's pages, the tray and notifications.
- [docs/user/discord.md](docs/user/discord.md): setting up a Discord Storage Account.
- [docs/user/webdav-clients.md](docs/user/webdav-clients.md): how Finder, Explorer and other WebDAV clients get on with the Instance.
- [docs/user/desktop-accessibility.md](docs/user/desktop-accessibility.md): using the desktop app with a keyboard and a screen reader.

### Running an Instance

- [docs/operation/installing.md](docs/operation/installing.md): installing, upgrading and uninstalling the Instance service, and `zenkumo status`.
- [docs/operation/users.md](docs/operation/users.md): the Owner and Admins, Sign-ins, App Passwords, and a forgotten Password.
- [docs/operation/benchmarks.md](docs/operation/benchmarks.md): how fast it is.
