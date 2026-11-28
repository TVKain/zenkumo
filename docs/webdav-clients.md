# WebDAV clients

How file managers and other WebDAV clients get on with the Instance (#74).

## Checked in CI

`.github/scripts/dav-clients-test.sh` runs these against the container image:

- **rclone** copies a folder tree in, lists it, syncs a change (one file changed, one deleted, one added) and copies it back out. The tree has nested and empty folders, spaces and non-ASCII names, a 0-byte file, a 1-byte file and a file of several Chunks. Every file comes back byte-identical.
- **An upload with chunked transfer encoding**, with no Content-Length (as Finder sends), is stored whole.
- **litmus**, the WebDAV compliance suite. `basic`, `copymove` and `http` pass in full. The only failures are the ones listed in `.github/scripts/dav-known-failures.txt`, and the script fails if one of those starts passing.

## What the Instance does and doesn't do

| | |
|---|---|
| GET, HEAD, Range, PUT, MKCOL, DELETE, MOVE | Yes |
| COPY of a file or a folder | Yes. The copy is a file of its own: it is read back and Put again, so copying a large file takes as long as uploading it. |
| LOCK and UNLOCK | Yes, enforced (ADR 0009). Other clients get 423 Locked until the lock is released or times out, at most an hour after it was taken or last refreshed. A LOCK on a path with no file makes an empty file there. Locks are gone when the Instance restarts. |
| PROPPATCH, dead properties | No: answers 501 Not Implemented. A client can't store its own properties on a file. |

## Finder (macOS)

Expected, to be confirmed by hand:

- Finder mounts a WebDAV server read-only unless the server supports LOCK (DAV class 2). The Instance advertises it, and locks are real.
- Finder writes `._name` (AppleDouble) and `.DS_Store` files next to the user's files. They are ordinary files on the Virtual Drive, each with its own Chunk.
- Finder uploads with chunked transfer encoding and no Content-Length. CI checks that this is stored whole.
- Finder creates a new file by locking its name before writing it. A LOCK on a new path makes an empty file.

## Windows Explorer

Expected, to be confirmed by hand:

- Windows' WebClient service sends Basic auth only over HTTPS by default. Serve the Instance behind a TLS reverse proxy (ADR 0007), or set `BasicAuthLevel` to 2 under `HKLM\SYSTEM\CurrentControlSet\Services\WebClient\Parameters`.
- WebClient refuses downloads of files over 50 MB by default (`FileSizeLimitInBytes` in the same key).
- Explorer sets Win32 timestamps with PROPPATCH after it copies a file in. The Instance answers 501. Whether Explorer reports that as an error is for the hand check to find out.

## From the desktop app

The toolbar's "Open in Finder / Explorer / Files" mounts `/dav/` with the OS's own client and opens it:

- **Windows:** `net use * <url>/dav/ <token> /user:zenkumo /persistent:no` takes a free drive letter. The token is an argument of `net`, so other processes of the same user can see it while `net` runs.
- **Linux:** `gio mount davs://zenkumo@<host>/dav/`, with the token written to its input.
- **macOS:** `mount volume` through `osascript`, which shows Finder's Connect to Server prompt. The app puts the token on the clipboard for it, and clears it after 60 seconds if it is still there.

Unmount, and signing out, unmount it again.

## Hand check

To be filled in once, by hand. Mount `http(s)://<instance>/dav/` with the Device's name as the user and its Device Token as the password, then try each of these:

| | Finder | Windows Explorer |
|---|---|---|
| Mounts and lists | | |
| Opens a file | | |
| Copies a file in (one Chunk; several Chunks) | | |
| Copies a folder in | | |
| Renames and moves | | |
| Duplicates a file (COPY) | | |
| Deletes | | |
| Edits a file in place and saves | | |
| A file open on one Device can't be saved over from another | | |
| Errors or warnings shown | | |
