# Zenkumo

A self-hosted cloud aggregator that pools many storage accounts across different cloud platforms into one drive, with redundancy so that losing any one account loses no data.

## Language

### Storage

**Provider**:
A cloud platform type that can hold blobs, such as Google Drive, Mega, Dropbox or Discord, with a fixed capability profile (size limits, upload limits, quirks).
_Avoid_: Backend, platform, service

**Storage Account**:
One authenticated account on one Provider, contributing its capacity to the pool; several may exist per Provider. Each belongs to exactly one Zenkumo Instance.
_Avoid_: Virtual drive, remote, account (unqualified)

**Zenkumo Instance**:
One installation of Zenkumo; it owns exactly one Virtual Drive.
_Avoid_: Server, node, install

**Owner Marker**:
A small record on a Storage Account naming the Zenkumo Instance that owns it; another Instance may only use the account by explicitly taking it over.
_Avoid_: Lock, claim, lease

**Virtual Drive**:
The single unified namespace of files the user sees, independent of which Storage Accounts physically hold the data.
_Avoid_: Pool, volume, storage account

### People

**User**:
A person with their own sign-in to a Zenkumo Instance; every User reaches the same one Virtual Drive, and what they may do is set by their Role.
_Avoid_: Account, member, device

**Role**:
What a User may do on their Zenkumo Instance; today the Roles are Owner and Admin.
_Avoid_: Permission, group, level

**Owner**:
The one User above every Admin: the first User of a Zenkumo Instance, who can do everything and whom no Admin can remove, demote or change. The Owner can hand ownership to another User, and only someone on the box itself can reset the Owner's Password.
_Avoid_: Super admin, root, primary admin

**Admin**:
A User who can do everything on their Zenkumo Instance except change the Owner: look after Storage Accounts, Users, Sign-ins, App Passwords, the Passphrase and upkeep.
_Avoid_: Administrator, operator, superuser

**Password**:
The secret a User signs in with; it identifies the User and has nothing to do with the Master Key.
_Avoid_: Passphrase, credential

**Sign-in**:
One machine where a User is signed in, with its own revocable secret given when they signed in; signing it out shuts out that machine alone.
_Avoid_: Session, device, login, token

**App Password**:
A revocable secret a User makes for a file manager that reaches the Virtual Drive over WebDAV; it reaches the files only, never administration, and the User's Password is never given to the file manager.
_Avoid_: API key, token, device token

**Setup Code**:
The one-time code a new Zenkumo Instance, one with no Users yet, shows when it is set up; whoever signs in with it chooses a name, a Password and the Passphrase, creating the Virtual Drive, and becomes the Owner.
_Avoid_: Pairing code, invite, PIN

### Data

**Chunk**:
A fixed-size, client-side-encrypted piece of a file's content, stored as an opaque blob on a Storage Account; the unit of placement and redundancy.
_Avoid_: Block, part, fragment, shard

**Replica**:
One stored copy of a Chunk on one Storage Account; a Chunk's Replicas always live on distinct Storage Accounts, preferably on distinct Providers.
_Avoid_: Copy, mirror, shard

**Replication Factor**:
The number of Replicas every Chunk in the Virtual Drive is meant to have; a single value for the whole drive.
_Avoid_: Redundancy level, copies

**Catalog**:
The authoritative record of the Virtual Drive: every file's path, its Chunks, where each Replica lives, and the Storage Accounts with their logins; the only state that cannot be recovered from the Providers themselves.
_Avoid_: Index, metadata DB, manifest

**Catalog Snapshot**:
An encrypted copy of the Catalog kept on every Storage Account, used to restore the Virtual Drive after the local Catalog is lost.
_Avoid_: Backup, metadata backup

**Master Key**:
The random secret that encrypts all Chunks and Catalog Snapshots; it is itself locked by the Passphrase.
_Avoid_: Encryption key, data key

**Passphrase**:
The secret the user chooses to unlock the Master Key; it can be changed, but if forgotten there is no way to recover it.
_Avoid_: Password, master password

### Capacity

**Capacity Cap**:
An optional user-set limit on how many bytes Zenkumo may store on a Storage Account; without one, a Storage Account on an unmetered Provider (Discord) is treated as unlimited.
_Avoid_: Quota, limit (unqualified)

**Reserve**:
Space on a Storage Account that Zenkumo leaves free for the user's own non-Zenkumo use of that account. Zenkumo chooses it: on a disk, a tenth of the disk and at least 2 GiB; on a Provider that reports no free space, none.
_Avoid_: Headroom, buffer, margin

**Room**:
How many more bytes Zenkumo may place on a Storage Account right now: the lesser of what the Capacity Cap still allows and the Provider's current free space minus the Reserve.
_Avoid_: Free space, available space, quota

### Health

**Available Storage Account**:
A Storage Account that is responding and has Room; the normal state.
_Avoid_: Healthy, online, active

**Full Storage Account**:
A Storage Account with no Room; its Replicas still count and stay readable, but no new Replicas are placed on it.
_Avoid_: Read-only account, exhausted

**Unavailable Storage Account**:
A Storage Account that is currently not responding but is presumed to come back; its Replicas still count.
_Avoid_: Offline, down, degraded account

**Taken Over Storage Account**:
A Storage Account whose Owner Marker now names a different Zenkumo Instance; this Instance never writes to it again, but its Replicas still count until the user declares it Lost or removes it.
_Avoid_: Stolen, revoked, foreign account

**Lost Storage Account**:
A Storage Account the user has declared permanently gone (banned, deleted, revoked, wiped); its Replicas no longer count. Being Unavailable never makes an account Lost automatically.
_Avoid_: Dead account, failed backend

**Under-replicated**:
A Chunk with fewer counted Replicas than the Replication Factor; a file is under-replicated if any of its Chunks is.
_Avoid_: Degraded, at risk

**Repair**:
Creating new Replicas so that every Chunk again meets the Replication Factor, and removing any beyond it.
_Avoid_: Rebuild, resync, heal

**Scrub**:
Checking that the Replicas recorded in the Catalog still exist and are intact on their Storage Accounts.
_Avoid_: Verify, audit, fsck

**Drain**:
Moving every Replica off a Storage Account onto others, done before the account is removed.
_Avoid_: Evacuate, migrate, decommission

**Garbage**:
Blobs the Catalog no longer uses (a deleted or replaced file's, an abandoned upload's), recorded until they are deleted from their Storage Accounts; a capped account's Room counts them until then.
_Avoid_: Trash (the drive has none), orphans, leftovers

**Purge**:
Deleting everything another Virtual Drive left on a Storage Account (its Chunks, Catalog Snapshots and Owner Marker) when taking the account over; nothing Zenkumo did not write is touched, and the other drive's files on that account are gone for good.
_Avoid_: Wipe, clear, clean up (deleting this drive's own Garbage is not a Purge)

**Restore**:
Rebuilding one whole Virtual Drive on a Zenkumo Instance from its Catalog Snapshot and Passphrase, replacing the drive that Instance had; the Instance then takes over every Storage Account of the restored drive. The most recent Restore of a drive wins.
_Avoid_: Recover, import, merge (bringing another drive's files into this one is not a Restore)
