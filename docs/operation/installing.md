# Installing an Instance

On Linux with systemd, one line sets up the Instance as a service:

```sh
curl -fsSL https://github.com/TVKain/zenkumo/releases/latest/download/install.sh | sh
```

[`install.sh`](../../packaging/install.sh) is short enough to read first. It picks the `zenkumo` binary for this box (x86_64 or aarch64 Linux), checks it against the release's `SHA256SUMS`, and runs `zenkumo install`, which makes every decision. Arguments after `sh -s --` are passed to it, and `ZENKUMO_VERSION` pins a version:

```sh
curl -fsSL https://github.com/TVKain/zenkumo/releases/latest/download/install.sh | sh -s -- --user
curl -fsSL https://github.com/TVKain/zenkumo/releases/latest/download/install.sh | ZENKUMO_VERSION=1.5.0 sh
```

With a `zenkumo` binary already downloaded, `sudo zenkumo install` does the same.

Without systemd, or to keep it in a container, use Docker Compose: see [`packaging/compose.yaml`](../../packaging/compose.yaml).

## What it sets up

| | A system service (the default) | `--user`: a service of your own |
|---|---|---|
| Needs | sudo; it asks for it | nothing |
| The binary | `/usr/local/bin/zenkumo` | `~/.local/bin/zenkumo` |
| The unit | `/etc/systemd/system/zenkumo.service` | `~/.config/systemd/user/zenkumo.service` |
| The Instance folder | `/var/lib/zenkumo` | `~/.local/share/zenkumo` |
| Runs as | the `zenkumo` system user | you |
| Runs | from boot | while you're logged in, unless lingering is on (`loginctl enable-linger`) |

The system unit is [`packaging/zenkumo.service`](../../packaging/zenkumo.service). The Instance listens on `127.0.0.1:7878`, this machine only; `--listen` gives another address. Reach it from elsewhere through a private network such as Tailscale, or a TLS reverse proxy.

When it is done, it says the address and the Setup Code:

```text
Zenkumo 1.5.0, as a system service
Address: http://127.0.0.1:7878
Instance folder: /var/lib/zenkumo
State: waiting for its Owner
Setup Code: …
Next: Open the desktop app and sign in to http://127.0.0.1:7878
```

Sign in from the desktop app with that address and the Setup Code. You choose your name, your Password, and the drive's Passphrase, which creates the drive. See [Users](users.md#making-the-owner).

There is nothing to run before it: no `zenkumo init`, no Passphrase file. A folder made earlier with `zenkumo init` is picked up as it is.

### Tailscale

When the box is on Tailscale, `zenkumo install` asks whether to listen on its Tailscale address, so your other devices on the tailnet reach it. Say no, and it listens on this machine only. The desktop app reaches a Tailscale address over plain HTTP once "Allow plain HTTP" is ticked: the tailnet encrypts the traffic.

### Questions it asks

It asks only at a terminal. `--yes` takes the default answer to each: listen on this machine only, and upgrade. With no terminal and no `--yes`, it changes nothing that needs an answer.

When it finds more than one Instance folder, say `/var/lib/zenkumo` and the one in `ZENKUMO_HOME`, it asks which the service keeps, and leaves the others as they are. `--home` chooses one up front. A system service can't use a folder under `/home` or `/root`; `--user` can.

## Its state: zenkumo status

Run again, `zenkumo install` changes nothing: it says what is there. So does `zenkumo status` with no `--home`, on a box with the service:

```sh
sudo zenkumo status
```

```text
Zenkumo 1.5.0, as a system service
Address: http://127.0.0.1:7878
Instance folder: /var/lib/zenkumo
State: locked
Next: Open the desktop app and sign in to http://127.0.0.1:7878 to unlock it
```

The State is one of:

- **waiting for its Owner**: no one has signed in with the Setup Code yet; it is shown again.
- **locked**: it was restarted, and a User unlocks it with the Passphrase from the desktop app, or with `zenkumo unlock`. An Instance set to unlock automatically never stays here.
- **unlocked**: it serves the files.
- **not answering**: see its log, `journalctl -u zenkumo` (`journalctl --user -u zenkumo` for `--user`).

## Upgrading

Run the one-liner again, or a newer `zenkumo install`. When the service runs an older version, it asks, then:

1. checks that the new version reads the Instance folder as it is;
2. stops the service;
3. keeps the old binary beside it, as `zenkumo-<old version>`, and a copy of the Instance folder, as `<folder>.before-<new version>`;
4. puts the new binary in place and starts the service again.

Only the binary changes: the folder, the address and the unit's settings stay. The drive is locked after the restart, as after any restart, unless it unlocks automatically.

If the new version doesn't answer within 30 seconds, it puts the old binary and the folder back and starts the old version again. The folder as the new version left it is kept as `<folder>.failed-<new version>`, for a bug report.

Once the new version has run a while, the copies can go:

```sh
sudo rm -r /var/lib/zenkumo.before-1.5.0 /usr/local/bin/zenkumo-1.4.0
```

### When it refuses

It changes nothing, and says why, when:

- **the service runs a newer version** than the binary given. Downgrading isn't supported.
- **the new version can't read the Instance folder**: it would need the data converted, which Zenkumo doesn't do yet.
- **Zenkumo runs in Docker** on this box. Upgrade it with Compose instead: `docker compose pull && docker compose up -d`.
- **the box has no systemd**. Use Docker Compose.
- **something else listens on the address**. Stop it, or pass `--listen` with another.

## Uninstalling

```sh
sudo zenkumo uninstall
```

stops the service and removes its unit and the binary. The Instance folder is kept: `zenkumo install` picks it up again, with the drive, its Users and its Storage Accounts as they were. `--user` removes a service of your own.

```sh
sudo zenkumo uninstall --purge
```

also removes the Instance folder, with the drive's Catalog, once you type its path. The files on the Storage Accounts stay, and can be brought back only with `zenkumo restore` and the Passphrase. See [Keeping files safe](../user/keeping-files-safe.md).

A unit that doesn't run `zenkumo serve` is not removed: remove it by hand. For Docker, `docker compose down`.
