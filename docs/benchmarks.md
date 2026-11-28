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
