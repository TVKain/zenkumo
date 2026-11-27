# Providers may address blobs their own way

Discord cannot store a blob under a name Zenkumo chooses: each blob is an attachment on a message, and Discord assigns the message ID. The one Provider interface therefore lets a Provider hand back an opaque Locator from every upload (on Discord, the message ID). The Catalog keeps it with the Replica, and with the queued deletion once the Replica goes, and passes it back on every read and delete. Providers that can name blobs, like local-dir, return none. We rejected a Discord-only side table and a name index stored on Discord itself: the first leaks Discord's addressing into the Drive, and the second is one more blob that could be lost.

Some blobs must be found with no Catalog at all, to restore from Catalog Snapshots and to read the Owner Marker. On Discord these are pinned, and they are found by listing the channel's pins. A replacement is posted and pinned before the old copy is deleted, and reads take the newest pinned copy. The pins are listed afresh on every read, never cached, because another Zenkumo Instance may have replaced the Owner Marker since. The bot needs permission to pin messages, and the channel's pin limit caps how large a Catalog Snapshot can grow there.

Attachment download links expire after about a day, so the Locator is never a download link: every read fetches the message for a fresh one.
