# Benchmarks

`.github/scripts/bench.sh` puts a large file and builds a large drive, checks they come back whole, and times each step:

- **A large file** (4 GiB by default) is put and got back from the CLI. Its SHA-256 must match. The put's peak memory must be no more than 32 MiB above a 64 MiB file's, so memory stays flat as files grow.
- **A large drive** (50,000 files by default, a thousand to a folder) is put over WebDAV, eight uploads at a time. It is then listed over WebDAV and from the CLI, a Catalog Snapshot is taken, and the drive is restored from it. Every file must still be there.

The **Bench** workflow runs it weekly, and by hand with any sizes. Each run's numbers are in its summary, and in a `bench.json` artifact kept for 90 days. Compare them with earlier runs to spot a slowdown. CI's image job runs the same script small, with a 128 MiB file and 1,000 files, so it keeps working.

To run it yourself:

```sh
cargo build --release --bin zenkumo
BIG_FILE=4G FILES=50000 .github/scripts/bench.sh target/release/zenkumo
```

It needs curl, rclone and GNU time, plus room in the temp folder for the large file's Chunks.

The uploads use one `curl --parallel` run rather than rclone. rclone's WebDAV backend waits at least 10 ms between requests and makes several per file, so it held uploads to about 30 files a second and would have timed itself, not the Instance.

## First numbers

Release build, local-dir Storage Account on a tmpfs, 20-core WSL2 machine, 2026-11-28:

| Measure | Value |
|---|---|
| large file put, 4 GiB | 9.8 s |
| large file get, 4 GiB | 6.8 s |
| put peak memory, 64 MiB file | 39 MiB |
| put peak memory, 4 GiB file | 39 MiB |
| get peak memory, 4 GiB file | 26 MiB |
| put 50,000 files over WebDAV | 46 s |
| list them over WebDAV, recursively | 0.8 s |
| list a folder of 1,000 from the CLI | 0.02 s |
| Catalog, and Catalog Snapshot size | 14.5 MiB |
| Catalog Snapshot | 0.04 s |
| restore | 0.06 s |

Putting a file takes about 0.9 ms however big the drive is. Before #96, finding room on a Storage Account added up every Replica on it, on every put. That made a put into a drive of 50,000 files take 2.7 ms, and the whole run 86 s.

## On Discord

`.github/scripts/bench-discord.sh` does the same on Discord Storage Accounts, against the real bot, over WebDAV:

- **A large file** (256 MiB by default) on one channel is put and got back, with its throughput and time to first byte. Its SHA-256 must match. While it uploads, a file is renamed, a folder listed and a small file downloaded, each timed. The file is then deleted, timed until the Instance answers and until its Chunks are gone from the channel.
- **The same file at a Replication Factor of 2**, over two channels, is put and got back.
- **A drive of small files** (200 by default) is put one after another, listed, given a Catalog Snapshot, and restored from the channel alone. Every file must still be there.

It also counts the pins left in the channel, how many requests Discord answered 429, and how long the Instance waited for rate limits in all. The Instance logs the last two when it stops: `Discord rate limited N request(s); waited Xs in all`.

The **Bench** workflow runs it in its `discord` job, weekly and by hand, in the `discord-live` environment: the bot is `ZENKUMO_DISCORD_TOKEN`, and the channels are the `ZENKUMO_DISCORD_BENCH_CHANNEL` and `ZENKUMO_DISCORD_BENCH_CHANNEL_2` variables. It shares the `discord-live` concurrency group with the live Discord tests, so they never run at once. It empties both channels of the bot's messages at the start and at the end. The numbers are in a `bench-discord.json` artifact.

### Before and after 1.6

On the real bot, with a 256 MiB file and 200 small files, from GitHub's runners. The **Before** column is [`1023a3a`](https://github.com/TVKain/zenkumo/commit/1023a3a), before the slow renames (#261), parallel uploads (#262) and slow deletes (#267) were fixed. The **After** column is [`556ee3f`](https://github.com/TVKain/zenkumo/commit/556ee3f), with all three.

| | Before | After |
|---|---:|---:|
| Put, large file | 3.77 MiB/s | 3.79 MiB/s |
| Get, large file | 7.42 MiB/s | 6.72 MiB/s |
| Get, time to first byte | 681 ms | 547 ms |
| Rename during the upload | 342 ms | 2 ms |
| Folder listing during the upload | 1579 ms | 1 ms |
| Small download during the upload | 2219 ms | 5623 ms |
| Delete large file, until the Instance answers | 31.94 s | 0.00 s |
| Delete large file, until its Chunks are gone | 32.64 s | 30.82 s |
| Put, large file, Replication Factor 2 | 1.86 MiB/s | 4.23 MiB/s |
| Get, large file, Replication Factor 2 | 6.49 MiB/s | 6.58 MiB/s |
| Put, 200 small files one after another | 207.72 s | 213.14 s |
| Catalog Snapshot, 200 files | 4.34 s | 2.89 s |
| Restore, 200 files | 8.97 s | 8.87 s |
| Pins left in the channel | 2 | 2 |
| Requests rate limited (429) | 5 | 4 |
| Waited for rate limits | 44.8 s | 123.1 s |

What it shows:

- **Renames and folder listings** no longer wait for an upload to finish.
- **A delete answers at once.** Its Chunks are deleted in the background, about as fast as before.
- **A Replication Factor of 2 uploads as fast as 1**: a Chunk's Replicas go to both channels at once, so the put more than doubles.
- **On one channel the put is no faster.** Discord's rate limit on a channel is what holds it back, not waiting for one Chunk at a time. Several Chunks in flight mean more time waiting for rate limits.
- **A small download during a large upload is slower**: it waits behind the Chunks in flight on the same channel (#280).

Each is one run, so differences of a few percent are noise.

CI runs it small against two fake Discords (the `fake-discord` example of `zenkumo-core`), with latency and rate limits, so it keeps working without secrets. Those numbers mean nothing.

To run it yourself, with a bot and two channels of your own:

```sh
cargo build --release --bin zenkumo
ZENKUMO_DISCORD_TOKEN=… ZENKUMO_DISCORD_BENCH_CHANNEL=… ZENKUMO_DISCORD_BENCH_CHANNEL_2=… \
  .github/scripts/bench-discord.sh target/release/zenkumo
```

or against the fakes:

```sh
cargo build -p zenkumo-cli --bin zenkumo --features zenkumo-core/test-providers
cargo build -p zenkumo-core --features test-providers --example fake-discord
FAKE_DISCORD=target/debug/examples/fake-discord BIG_FILE=48M FILES=30 \
  .github/scripts/bench-discord.sh target/debug/zenkumo
```
