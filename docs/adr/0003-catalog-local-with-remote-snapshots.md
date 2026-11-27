# Catalog is local, with encrypted Catalog Snapshots on the Storage Accounts

The Catalog lives in a local database, and an encrypted Catalog Snapshot is stored on every Storage Account after every change. Chunks are opaque, so without the Catalog the data is unrecoverable. The Catalog also holds every Storage Account's login, encrypted, so recovering after losing the machine needs only the Passphrase and one Storage Account's credentials.

A random Master Key encrypts all data; the Passphrase only locks the Master Key, so changing the Passphrase doesn't mean re-uploading every Chunk. There is deliberately no recovery path for a forgotten Passphrase.

Each Catalog Snapshot goes whole to every Storage Account this Instance owns, under well-known names, rather than being placed at the Replication Factor like a file's Chunks: recovery has to start from whichever single account the user still has a login for, and until the Catalog is back there is no record of where anything else is. Snapshots are small, so the extra copies cost little. Each account keeps the last three, so one corrupt or half-written snapshot falls back to the one before. A snapshot carries the Master Key, still locked by the Passphrase, so nothing in it is readable without the Passphrase.

Restoring makes the machine a new Zenkumo Instance that takes over every Storage Account, so a lost machine that comes back stops writing instead of corrupting the restored drive. An account that cannot be reached during the restore is taken over the next time it can be. Taking an account over clears the snapshots the old Instance left there, and a restore follows the snapshot it finds to any other account holding a newer one, so restoring from an account that missed recent changes does not roll the drive back.
