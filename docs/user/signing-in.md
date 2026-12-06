# Signing in

You sign in to the Instance with your name and your **Password**. A Password has at least 12 characters. Names are unique, ignoring case.

**The first User.** A new Instance has no Users. It gives a one-time **Setup Code**: `zenkumo install` prints it, and it is in the Instance's log. Whoever signs in with it chooses a name and Password, and becomes the **Owner**. They also choose the drive's **Passphrase**, which creates the drive and unlocks it. Each User added after that is an **Admin**. See [Users](../operation/users.md) for what each can do.

- **Desktop app:** give the Instance's address, your name and your Password. On a new Instance, also give the Setup Code, then choose the Passphrase, twice. "Unlock automatically when the Instance starts" has the Instance keep the Passphrase, so it unlocks itself after a restart; whoever takes the computer it runs on then gets every file. Leave it unticked, and a User unlocks it after each restart.
- **Command line:** `zenkumo --instance <address> login`, or `setup` on a new Instance, which asks for the Passphrase too (`--unlock-automatically` to keep it). The Sign-in is kept in this computer's keychain. A script can give one in `ZENKUMO_TOKEN` instead.

**With no keychain**, as on a server, or a Linux desktop with no Secret Service running, the Sign-in is kept in a file readable only by you, in your config folder: `cli-sign-ins.json` for the command line and `desktop-sign-ins.json` for the desktop app, such as `~/.config/zenkumo/cli-sign-ins.json` on Linux. Both say where they kept it. If the file can be read by others, it is not used: `chmod 600` it, then sign in again. `ZENKUMO_SIGN_INS_FILE` names a file for the command line to use instead of the keychain.

**Sign-ins.** Each computer you sign in on is a **Sign-in**. The desktop app's Sign-ins page lists yours, and `zenkumo sign-in list` does too. To shut out a lost computer, sign it out from another one. Changing your Password signs out every other Sign-in of yours.

**App Passwords.** A file manager signs in with your name and an **App Password**, never your Password. It reaches the files only.

- The desktop app makes one for this computer's file manager when you open the drive in it.
- `zenkumo app-password add <name>` makes one and prints it once.
- Each can be revoked on its own, from the Sign-ins page or with `zenkumo app-password revoke <name>`. Changing your Password leaves them working.

See [WebDAV clients](webdav-clients.md) for connecting a file manager.

**Forgot your Password?** Another User can reset it for you. For the Owner, it is reset on the Instance's own machine. See [Users](../operation/users.md#a-forgotten-password).
