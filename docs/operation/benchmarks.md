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

- **A large file** (256 MiB by default) on the account is put and got back, with its throughput and time to first byte. Its SHA-256 must match. While it uploads, a file is renamed, a folder listed and a small file downloaded, each timed. The file is then deleted, timed until the Instance answers and until its Chunks are gone from the account.
- **The same file at a Replication Factor of 2**, over two channels, is put and got back.
- **A drive of small files** (200 by default) is put one after another, listed, given a Catalog Snapshot, and restored from the channel alone. Every file must still be there.
- **The same small files put eight at a time**, as a folder copied in is, on a fresh drive: how long, and how many messages they took.

The account of the large file and the small files is a category of `CHANNELS` channels the bot makes in the first channel's server, 4 in the Bench workflow, deleted again at the end; so the bot needs Manage Channels there. `CHANNELS=1` uses the first channel alone, as 1.6 did.

It also counts the pins left in the channel, how many requests Discord answered 429, and how long the Instance waited for rate limits in all. The Instance logs the last two when it stops: `Discord rate limited N request(s); waited Xs in all`.

The **Bench** workflow runs it in its `discord` job, weekly and by hand, in the `discord-live` environment: the bot is `ZENKUMO_DISCORD_TOKEN`, and the channels are the `ZENKUMO_DISCORD_BENCH_CHANNEL` and `ZENKUMO_DISCORD_BENCH_CHANNEL_2` variables. It shares the `discord-live` concurrency group with the live Discord tests, so they never run at once. It empties both channels of the bot's messages, and deletes its category, at the start and at the end. The numbers are in a `bench-discord.json` artifact.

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

### Before and after 1.7

The same, on the real bot. **Before** is [`v1.6.0`](https://github.com/TVKain/zenkumo/commit/bb59b72), on one channel. **First cut** is [`15be8e9`](https://github.com/TVKain/zenkumo/commit/15be8e9), on a category of 4 channels: rate-limit buckets (#280), kept download links (#284), a category of channels (#285, #286) and Chunks sharing messages (#287). **After** adds the fixes for #295–#297, also on 4 channels: one posting queue per Storage Account, writes sharing an Owner Marker check, and the marker kept while its pin is unchanged.

| | Before | First cut | After |
|---|---:|---:|---:|
| Put, large file | 5.99 MiB/s | 9.26 MiB/s | 10.40 MiB/s |
| Get, large file | 7.17 MiB/s | 14.81 MiB/s | 14.85 MiB/s |
| Get, time to first byte | 928 ms | 594 ms | 478 ms |
| Rename during the upload | 2 ms | 2 ms | 2 ms |
| Folder listing during the upload | 1 ms | 1 ms | 1 ms |
| Small download during the upload | 2881 ms | 200 ms | 210 ms |
| Messages for the large file's Chunks | | | 26 |
| Delete large file, until the Instance answers | 0.00 s | 0.00 s | 0.00 s |
| Delete large file, until its Chunks are gone | 36.13 s | 15.74 s | 7.96 s |
| Put, large file, Replication Factor 2 | 4.85 MiB/s | 9.51 MiB/s | 8.87 MiB/s |
| Get, large file, Replication Factor 2 | 6.60 MiB/s | 14.20 MiB/s | 13.04 MiB/s |
| Put, 200 small files one after another | 213.75 s | 177.13 s | 174.79 s |
| Put, 200 small files eight at a time | | 172.11 s | 74.41 s |
| Messages for 200 small files eight at a time | | 200 | 101 |
| Catalog Snapshot, 200 files | 3.41 s | 2.84 s | 3.38 s |
| Restore, 200 files | 8.20 s | 7.47 s | 11.57 s |
| Pins left in the channel | 2 | 2 | 2 |
| Requests rate limited (429) | 5 | 75 | 0 |
| Waited for rate limits | 100.4 s | 1194.0 s | 74.2 s |

Against the targets of #288:

| Measure | Target | After | |
|---|---|---:|---|
| Small download during the upload | ≤ 2.5 s | 0.21 s | met |
| Get, large file | ≥ 10 MiB/s | 14.85 MiB/s | met |
| Put, large file, 4 channels | ≥ 12 MiB/s | 10.40 MiB/s | missed |
| Put, 200 small files eight at a time | ≤ 60 s | 74.41 s | missed |
| Waited for rate limits | ≤ 45 s | 74.2 s | missed |

What it shows:

- **The limit was the Owner Marker check, not posting.** Every Chunk listed the home channel's pins and downloaded the marker before it went up, and Discord answers a channel's pins about once a second: the first cut put about a Chunk a second however its posts were packed, with 75 requests rate limited. Writes waiting together now share one check, and the marker is downloaded only when its pin changes. No request was rate limited.
- **Posting more at once does not help.** Four posts at once per Storage Account instead of two put the 200 small files in 74 s in 145 messages, against 75 s in 98, and halved the Replication Factor 2 put. Small files are held by something per file other than posting.
- **The large put is held by memory.** With 64 MiB of Chunks in flight instead of 32 it went at 19.4 MiB/s, for about 100 MiB more at the Instance's peak. Discord's speed varies from run to run, so both were run again, alternately: 32 MiB put at 9.77, 11.35 and 10.40 MiB/s, 64 MiB at 21.12, 18.18, 19.39 and once 10.62. The Instance now keeps 64 MiB in flight, and its memory check allows a large upload 192 MiB above a small one, three copies of what is in flight: CI measured from 81 to 145 MiB above (#295).
- **A small file one after another still takes about 0.9 s**: a pins listing, a post, and its round trips.
- **Waiting for rate limits is summed over every request waiting at once**, so it can exceed the run's length. Faster puts meet the buckets Discord reports more often.

CI runs it small against two fake Discords (the `fake-discord` example of `zenkumo-core`), with latency and rate limits, so it keeps working without secrets. Those numbers mean nothing.

To run it yourself, with a bot and two channels of your own:

```sh
cargo build --release --bin zenkumo
ZENKUMO_DISCORD_TOKEN=… ZENKUMO_DISCORD_BENCH_CHANNEL=… ZENKUMO_DISCORD_BENCH_CHANNEL_2=… CHANNELS=4 \
  .github/scripts/bench-discord.sh target/release/zenkumo
```

or against the fakes:

```sh
cargo build -p zenkumo-cli --bin zenkumo --features zenkumo-core/test-providers
cargo build -p zenkumo-core --features test-providers --example fake-discord
FAKE_DISCORD=target/debug/examples/fake-discord BIG_FILE=48M FILES=30 CHANNELS=4 \
  .github/scripts/bench-discord.sh target/debug/zenkumo
```
