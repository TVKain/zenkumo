# An async web stack around a synchronous core

The Instance serves Devices over HTTP with `tokio` and `axum`, and serves files over WebDAV with the `dav-server` crate. The core library stays synchronous: a single Drive sits behind a lock and each request uses it in turn on a blocking thread. With one user, requests taking turns costs little, and the core keeps its simple `&mut self` API over SQLite. A long request takes its turns a Chunk at a time, as Gets and Puts of large files do, so it never keeps the others waiting for all of it (#118).

We rejected writing the WebDAV ourselves on the small synchronous `tiny_http` already used by the fake Discord. That would have meant fewer dependencies, but every file manager (Finder, Explorer, phones) expects its own corner of WebDAV (PROPFIND, LOCK, MOVE), and `dav-server` already handles them. The async runtime lives only in the `zenkumo-instance` crate; the core and the one-shot CLI never start it.
