# Catalog is local, with encrypted Catalog Snapshots on the Storage Accounts

The Catalog lives in a local database, and encrypted Catalog Snapshots are stored as Chunks on the Storage Accounts after every change. Chunks are opaque, so without the Catalog the data is unrecoverable. The Catalog also holds every Storage Account's login, encrypted, so recovering after losing the machine needs only the Passphrase and one Storage Account's credentials.

A random Master Key encrypts all data; the Passphrase only locks the Master Key, so changing the Passphrase doesn't mean re-uploading every Chunk. There is deliberately no recovery path for a forgotten Passphrase.
