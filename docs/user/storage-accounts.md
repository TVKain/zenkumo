# Storage Accounts

A **Storage Account** is one account on one **Provider** that lends its space to the [Virtual Drive](what-zenkumo-is.md). There are two Providers today:

- **Local folder:** a folder on the Instance's machine. Leave the folder out and the Instance picks one in its home.
- **Discord:** a bot that posts into a channel of a server you own. See [Discord](discord.md).

Each file is kept on two Storage Accounts at first, so add at least two.

```sh
zenkumo account add <name> local-dir [--path <folder>]
zenkumo account ls
```

In the desktop app, use Storage Accounts → Add Storage Account.

## An account another Instance uses

An account another Zenkumo Instance already uses is refused at first. Taking it over lets this Instance use it instead: the other Instance can never write to it again, and it no longer looks after the files it keeps there.

```sh
zenkumo account add <name> discord … --take-over
```

In the desktop app, the Add Storage Account form says the account is in use and offers **Take over…**.

If the account holds another drive's files, you're warned first: taking it over won't bring them here, and the account can then no longer restore that drive. The CLI asks you to confirm, or pass `--yes`.

### Purging what the other Instance left

Taking an account over keeps what the other Instance stored there, so it still takes up space. To delete it, Purge the account as you take it over:

```sh
zenkumo account add <name> discord … --take-over --purge
```

In the desktop app, choose **Take over and purge** instead of **Take over, keep its files**.

A Purge deletes the other Instance's Chunks and Catalog Snapshots, in the background, as upkeep. It leaves alone anything Zenkumo didn't write, and this Instance's own files. If you restart, it carries on where it left off. On Discord, deleting is slow: thousands of Chunks can take hours.

If the account holds another drive's files, that drive can never be restored from it once it's Purged, so you type the account's name to confirm. `--yes` doesn't skip this, and with no terminal to type on, the CLI refuses.

## How much Zenkumo stores

- A **Capacity Cap** is the most Zenkumo may store on an account, such as `--cap 15GB`. Without one, Discord counts as unlimited.
- The **Reserve** is space Zenkumo leaves free for your own use of the account. On a disk, it's a tenth of the disk and at least 2 GiB.
- **Room** is how much more Zenkumo may store there right now.

Change the cap with `zenkumo account edit <name> --cap <size>`, or remove it with `--no-cap`.

## How an account is doing

- **Available:** it answers, and has Room. This is normal.
- **Full:** it has no Room. Its files can still be read, but nothing new goes there.
- **Unavailable:** it doesn't answer right now. Its copies still count, and the Instance tries it again every few minutes.
- **Lost:** you said it's gone for good, with `zenkumo account lost <name> --yes`. Its copies stop counting, and this can't be undone. Being Unavailable never makes an account Lost.

## Removing one

`zenkumo account rm <name>` first **Drains** the account: it moves everything on it to the others. It refuses if they don't have the Room. See [Upkeep](upkeep.md).
