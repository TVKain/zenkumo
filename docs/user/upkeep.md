# Upkeep

While it is unlocked, the Instance looks after the drive by itself. You can also run each step yourself, from the desktop app's Overview or the command line.

- **Under-replicated:** a file with fewer counted Replicas than the Replication Factor. It can still be read, but it has fewer spare copies than it should. `zenkumo status` says how many there are.
- **Scrub** checks that every Replica is still there and intact. A missing or damaged one is dropped, so its file becomes Under-replicated. The Instance runs it once a week. `zenkumo scrub` runs it now.
- **Repair** makes new Replicas until every file has enough, and removes extra ones. The Instance runs it every few minutes when something is Under-replicated. `zenkumo repair` runs it now.
- **Drain** moves every Replica off a Storage Account before it is removed. `zenkumo account rm <name>` drains first. `--force` removes the account at once, leaving its files Under-replicated until Repair.

An Unavailable Storage Account is tried again every few minutes. Its Replicas still count meanwhile, so nothing is copied again just because it is briefly away.
