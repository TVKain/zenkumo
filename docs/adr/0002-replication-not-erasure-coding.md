# Redundancy by whole-Chunk replication, not erasure coding

Each Chunk has a Replication Factor (default 2) of full Replicas on distinct Storage Accounts, preferring distinct Providers because a Provider tends to ban all of one person's accounts together. Erasure coding (e.g. Reed-Solomon 4+2) would use less space on small free accounts, but replication keeps repair, reads and the Catalog's shape simple, and Discord's unlimited capacity makes space cheap. Erasure coding remains a possible future scheme; switching would change the Catalog's shape.
