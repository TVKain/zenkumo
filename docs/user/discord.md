# Discord

A Discord Storage Account is a bot that posts Replicas, as attachments, into a private category of channels in a server you own. The bot makes the category and its channels itself, and spreads its posts over them, since Discord also limits how fast a bot posts in each one.

Discord lets a bot post only about one message a second, however many channels it uses, so Zenkumo posts at most two at once per Storage Account and packs what waits: Replicas waiting to go up are posted as one message of up to 10 attachments and 25 MiB. A folder of small files uploads in far fewer posts, and a large file goes up as much as three Chunks to a message. A message is deleted once nothing in it is still needed.

1. **Make the bot.** In the [Discord Developer Portal](https://discord.com/developers/applications), choose New Application, then Bot, then Reset Token. Copy the token and keep it secret: it is the account's login.
2. **Invite the bot.** In the Developer Portal, OAuth2 → URL Generator, choose the `bot` scope. Give it these permissions: Manage Channels, View Channels, Send Messages, Attach Files, Read Message History and Pin Messages. Open the URL and add the bot to your server.
3. **Copy the server's ID.** Turn on Developer Mode (User Settings → Advanced), then right-click the server and choose Copy Server ID.
4. **Add the account:**
   - **Desktop app:** Storage Accounts → Add Storage Account → Discord, with the bot token and the Server ID.
   - **Command line:** `zenkumo account add <name> discord --server <server ID>`. It asks for the bot token, or reads it from `ZENKUMO_DISCORD_TOKEN`. `--channels <n>` sets how many channels to make; the default is 4.

The bot makes a category named after the account, which only the bot and the server's administrators can see, with channels `zenkumo-1`, `zenkumo-2` and so on. The first holds the pinned [Catalog Snapshots](keeping-files-safe.md). If a category of that name is there already, the bot takes it over and uses its channels. Removing the account leaves the category and its channels; delete them by hand if you like.

If the bot is missing a permission, adding the account says which ones it needs.

## Changing how many channels

Edit the account in the app and change **Channels**, or run `zenkumo account channels <name> <n>`. It is 1 to 500, the most a Discord server holds. Zenkumo never changes it by itself.

- **More channels** are made at once, and new Chunks spread over them.
- **Fewer channels**: the newest go first, never `zenkumo-1`. They take no new Chunks straight away. Zenkumo then moves the Chunks on them onto the channels left, one at a time, and deletes those channels once nothing of the drive is on them. The command line waits and says what it moved; the app does it in the background. Either way it shows how far it has got, such as "Moving Chunks off 2 channel(s) of discord: 120 of 400 Chunks moved", and carries on after a restart.

## One channel of your own

Instead of a server, the account can use one channel you made: give its Channel ID in the app, or `--channel <channel ID>` on the command line. The bot then needs no Manage Channels, but uploads are slower.

## Restoring

To restore the drive, give the bot token and the ID of the channel holding the pins: the category's first channel, `zenkumo-1`. The restored drive uses the whole category again.

## Limits

Discord doesn't say how much it holds, so a Discord account counts as unlimited unless you give it a Capacity Cap. See [Storage Accounts](storage-accounts.md).

Leave the channels to the bot. Deleting its messages deletes Replicas, sometimes of several files at once, and the next [Scrub](upkeep.md) finds them gone.
