# How your files are kept safe

**Pieces.** Each file is cut into **Chunks** of 8 MiB. Each Chunk is encrypted on the Instance before any of it leaves.

**Copies.** Each Chunk is kept as several **Replicas**, each on a different [Storage Account](storage-accounts.md), and on different Providers when it can.

**How many copies.** The **Replication Factor** says how many Replicas each Chunk should have. It starts at 2. Change it with `zenkumo config replication-factor <n>`, or in the desktop app's Settings. New files use it at once; existing ones catch up at the next Repair.

**The Passphrase.** Everything is encrypted with a random **Master Key**, and your **Passphrase** locks that key.

- The Owner chooses it at the first sign-in, which creates the drive.
- The Instance starts locked. Unlocking it needs the Passphrase, unless it was told to unlock automatically, at the first sign-in or later in Settings. That keeps the Passphrase on the Instance's computer for anyone who takes it.
- You can change the Passphrase with `zenkumo passphrase change`, or in Settings. Nothing is uploaded again.
- **A forgotten Passphrase can't be recovered,** by anyone. Keep it somewhere safe.

Your Password is a different secret: it says who you are, and doesn't unlock files. See [Signing in](signing-in.md).

**The Catalog.** The Instance keeps a record of every file and where its Replicas are. An encrypted copy of it, a **Catalog Snapshot**, is kept on every Storage Account. If the Instance's machine is lost, `zenkumo restore` rebuilds the drive from any one of them, with the Passphrase.
