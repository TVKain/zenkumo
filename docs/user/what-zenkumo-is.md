# What Zenkumo is

Zenkumo pools storage you already have, such as a folder on a disk or a Discord channel, into one drive.

- The **Virtual Drive** is the drive you see: folders and files, wherever their data is kept.
- A **Zenkumo Instance** is Zenkumo running on a machine you own. It has one Virtual Drive, and serves it to your computers.
- A **Storage Account** is one account on one **Provider**, such as one Discord bot and channel. It lends its space to the drive. See [Storage Accounts](storage-accounts.md).
- A **User** is a person who signs in to the Instance, with a name and a Password. See [Signing in](signing-in.md).

Each file is encrypted, cut into pieces, and kept on more than one Storage Account. Losing one account loses no file. See [How your files are kept safe](keeping-files-safe.md).

You reach the drive:

- from the [desktop app](desktop-app.md);
- from your file manager, over WebDAV. See [WebDAV clients](webdav-clients.md);
- with the `zenkumo` command line.

The words used here are defined in [GLOSSARY.md](../../GLOSSARY.md).
