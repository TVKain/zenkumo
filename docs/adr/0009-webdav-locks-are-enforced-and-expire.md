# WebDAV locks are enforced, and expire

The Instance enforces WebDAV locks. A Device that locks a file, as Finder and Office do while one is open, keeps the other Devices from changing, moving or deleting it until it unlocks: they get 423 Locked. Until #74, locks were granted but not enforced, and the last completed Put won. With several Devices on one Virtual Drive, that silently lost whichever edit was saved first.

Every lock expires at most an hour after it is taken or refreshed, whatever timeout its client asks for, and a lock past its timeout is dropped as soon as it gets in the way. Clients that hold a file open refresh their locks, so the hour only matters for a client that died holding one. Locks are kept in memory, not in the Catalog, so they are gone when the Instance restarts. A restart already ends every Device's session until one unlocks it again.

We rejected keeping locks in the Catalog: they would survive a restart only to shut out Devices on behalf of a client that is gone, and they would end up in Catalog Snapshots. We rejected locks with no time limit, as dav-server's in-memory locks are: a client that crashed could hold a file until the Instance restarts.
