# Users

Everyone who uses a Zenkumo Instance is a **User**, with a name and a **Password**. Names are unique ignoring case, and can't be changed.

## The Owner and Admins

- The **Owner** is the first User, made with the Setup Code. There is one.
- Every other User is an **Admin**.

An Admin can do everything except change the Owner: add and remove Users, reset their Passwords, see and end their Sign-ins and App Passwords, add Storage Accounts, unlock the Instance and change the Passphrase.

Only the Owner can:

- hand ownership over to another User, becoming an Admin;
- reset the Owner's Password, or sign the Owner out.

No one can remove the Owner; ownership is handed over first.

## Making the Owner

A new Instance, one with no Users yet, logs a one-time **Setup Code** when it starts. Whoever signs in with it chooses a name and a Password, and becomes the Owner. They also choose the drive's **Passphrase**, which creates the Virtual Drive and unlocks it. Once the Owner is made, the code is gone. Wrong codes are slowed down.

Find the code in the Instance's log:

```sh
docker compose logs zenkumo     # Docker Compose
journalctl -u zenkumo           # the systemd unit
sudo zenkumo status             # a service from `zenkumo install`
```

Then make yourself the Owner:

- **Desktop app:** sign in with the Instance's address. A new Instance also asks for the Setup Code.
- **Command line:** `zenkumo --instance https://zenkumo.example setup`, which asks for the code, your name, a Password and the Passphrase.

A Password and a Passphrase each have at least 12 characters.

## Users, Sign-ins and App Passwords

**Users.** Add one in the desktop app's Users page, or with `zenkumo user add <name>`. They start as an Admin, with the Password you give them. `zenkumo user list` shows each User and their Role.

**Sign-ins.** Each computer you sign in on is a **Sign-in**, named after the computer. The desktop app's Sign-ins page lists yours, and `zenkumo sign-in list` does too (`--user <name>` for someone else's).

For a lost or stolen computer, sign it out from another one:

- **Desktop app:** Sign out on its row in Sign-ins.
- **Command line:** `zenkumo sign-in sign-out <computer>`, or `--everywhere` to end every Sign-in.

Changing your Password signs out your other Sign-ins. Resetting a User's Password signs them out everywhere.

**App Passwords.** File managers and other WebDAV clients sign in with your name and an **App Password**, never your Password. An App Password reaches the files only, not administration. Each one can be revoked on its own, and a Password change leaves them working.

- **Desktop app:** it makes one for this computer's file manager. They are listed in Sign-ins, with Revoke.
- **Command line:** `zenkumo app-password add <name>` prints a new one once. `list` and `revoke <name>` work like Sign-ins'.

See [WebDAV clients](../user/webdav-clients.md) for connecting one.

## A forgotten Password

Another User resets it from the Users page, or with `zenkumo user reset-password <name>`. The Owner can reset anyone's; an Admin, anyone's but the Owner's.

When the Owner forgets theirs, no Admin can help. It is reset on the box itself, with the Instance stopped:

```sh
# Docker Compose
docker compose stop zenkumo
docker compose run --rm zenkumo user reset-password <name>
docker compose start zenkumo

# systemd
sudo systemctl stop zenkumo
sudo -u zenkumo ZENKUMO_HOME=/var/lib/zenkumo zenkumo user reset-password <name>
sudo systemctl start zenkumo
```

Without `--instance`, `reset-password` works on the drive directly, for any User, the Owner too. It needs no Password and no Passphrase: whoever can stop the service and read its data already holds the box.

## The Password and the Passphrase

They are different secrets:

- Your **Password** says who you are.
- The **Passphrase** unlocks the files.

The Instance starts locked after every restart. Unlocking needs both: a User signed in, and the Passphrase. The exception is an Instance told to **unlock automatically**: at setup (the desktop app's checkbox, or `setup --unlock-automatically`), or later in the app's Settings or with `zenkumo passphrase unlock-automatically on`. It keeps the Passphrase on the computer it runs on, so whoever takes that computer can read every file. A Password reset doesn't change the Passphrase, and the Passphrase can't be recovered by anyone.
