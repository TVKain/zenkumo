# Discord

A Discord Storage Account is a bot that posts Replicas, as attachments, into one channel of a server you own.

1. **Make the bot.** In the [Discord Developer Portal](https://discord.com/developers/applications), choose New Application, then Bot, then Reset Token. Copy the token and keep it secret: it is the account's login.
2. **Make a channel** for it, in a server of your own. Turn on Developer Mode (User Settings → Advanced), then right-click the channel and choose Copy Channel ID.
3. **Invite the bot.** In the Developer Portal, OAuth2 → URL Generator, choose the `bot` scope. Give it these permissions in the channel: View Channel, Send Messages, Attach Files, Read Message History and Pin Messages. Open the URL and add the bot to your server.
4. **Add the account:**
   - **Desktop app:** Storage Accounts → Add Storage Account → Discord, with the bot token and the Channel ID.
   - **Command line:** `zenkumo account add <name> discord --channel <channel ID>`. It asks for the bot token, or reads it from `ZENKUMO_DISCORD_TOKEN`.

If the bot is missing a permission, adding the account says which ones it needs.

Discord doesn't say how much it holds, so a Discord account counts as unlimited unless you give it a Capacity Cap. See [Storage Accounts](storage-accounts.md).

Leave the channel to the bot. Deleting its messages deletes Replicas, and the next [Scrub](upkeep.md) finds them gone.
