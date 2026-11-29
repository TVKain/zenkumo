//! Signed-in machines reaching the Virtual Drive over WebDAV, through `zenkumo serve` (#49).

mod common;

use std::io::Write;
use std::net::TcpStream;
use std::path::Path;
use std::time::{Duration, Instant};

use base64::Engine;
use common::{Instance, drive_with_an_owner, on_the_box, signed_in};
use tempfile::TempDir;
use ureq::Agent;
use ureq::http::{Request, Response};

/// A WebDAV client on a signed-in machine, signing in with `token`.
struct Dav {
    agent: Agent,
    root: String,
    authorization: Option<String>,
}

impl Dav {
    fn new(instance: &Instance, token: Option<&str>) -> Dav {
        let agent = Agent::config_builder()
            .http_status_as_error(false)
            .allow_non_standard_methods(true)
            .build()
            .into();
        // WebDAV clients sign in with Basic auth; the Sign-in secret is the password.
        let authorization = token.map(|t| {
            let pair = format!("laptop:{t}");
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(pair)
            )
        });
        Dav {
            agent,
            root: format!("{}/dav", instance.url),
            authorization,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.root)
    }

    fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Reply {
        let mut request = Request::builder().method(method).uri(self.url(path));
        if let Some(auth) = &self.authorization {
            request = request.header("Authorization", auth);
        }
        for (k, v) in headers {
            request = request.header(*k, *v);
        }
        let response: Response<ureq::Body> = self
            .agent
            .run(request.body(body.to_vec()).unwrap())
            .unwrap();
        Reply::from(response)
    }

    fn put(&self, path: &str, body: &[u8]) -> Reply {
        self.send("PUT", path, &[], body)
    }

    fn get(&self, path: &str) -> Reply {
        self.send("GET", path, &[], b"")
    }

    fn mkcol(&self, path: &str) -> Reply {
        self.send("MKCOL", path, &[], b"")
    }

    fn mv(&self, from: &str, to: &str) -> Reply {
        let destination = self.url(to);
        self.send("MOVE", from, &[("Destination", &destination)], b"")
    }

    fn delete(&self, path: &str) -> Reply {
        self.send("DELETE", path, &[], b"")
    }

    /// The names directly inside the folder at `path`.
    fn ls(&self, path: &str) -> Vec<String> {
        let reply = self.send("PROPFIND", path, &[("Depth", "1")], b"");
        assert_eq!(reply.status, 207, "{}", reply.text());
        let text = reply.text();
        let mut names: Vec<String> = text
            // One href per response, not those inside a lock's details.
            .split("<D:response>")
            .skip(1)
            .filter_map(|s| s.split("<D:href>").nth(1)?.split("</D:href>").next())
            .map(|href| {
                href.trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect();
        // The first response is the folder itself.
        names.remove(0);
        names.sort();
        names
    }
}

/// Starts a PUT of `size` bytes to `path`, sends only `sent`, and hangs up,
/// as a client does when its connection drops or it is closed mid-upload.
fn put_and_hang_up(instance: &Instance, token: &str, path: &str, size: usize, sent: &[u8]) {
    let address = instance.url.trim_start_matches("http://");
    let mut stream = TcpStream::connect(address).unwrap();
    let auth = base64::engine::general_purpose::STANDARD.encode(format!("laptop:{token}"));
    write!(
        stream,
        "PUT /dav{path} HTTP/1.1\r\nHost: {address}\r\n\
         Authorization: Basic {auth}\r\nContent-Length: {size}\r\n\r\n"
    )
    .unwrap();
    stream.write_all(sent).unwrap();
    stream.flush().unwrap();
    // Let the Instance read what came, then hang up.
    std::thread::sleep(Duration::from_millis(200));
    drop(stream);
    std::thread::sleep(Duration::from_millis(500));
}

/// Waits for the Chunk blobs in `dir` to be `wanted`: the Instance deletes
/// the Chunks of a cut-off upload once it notices the hang-up, which on a
/// busy machine takes a while.
fn assert_chunks_become(dir: &Path, wanted: &[String]) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let blobs = chunk_blobs(dir);
        if blobs == wanted {
            return;
        }
        assert!(Instant::now() < deadline, "{blobs:?} != {wanted:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The blobs of Chunks in a local-dir Storage Account: everything but
/// Zenkumo's own Owner Marker and Catalog Snapshots.
fn chunk_blobs(dir: &Path) -> Vec<String> {
    let mut blobs = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            blobs.extend(chunk_blobs(&path));
        } else {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if !name.starts_with("zenkumo-") {
                blobs.push(name);
            }
        }
    }
    blobs.sort();
    blobs
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl From<Response<ureq::Body>> for Reply {
    fn from(mut response: Response<ureq::Body>) -> Reply {
        Reply {
            status: response.status().as_u16(),
            headers: response
                .headers()
                .iter()
                .map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
                .collect(),
            body: response
                .body_mut()
                .with_config()
                .limit(u64::MAX)
                .read_to_vec()
                .unwrap(),
        }
    }
}

impl Reply {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// A drive with its Owner signed in on one machine and, if `storage`, somewhere to keep Chunks;
/// served and unlocked. Returns the Instance and the Sign-in secret.
fn unlocked_instance(tmp: &TempDir, storage: bool) -> (Instance, String) {
    let token = drive_with_an_owner(tmp);
    if storage {
        on_the_box(tmp)
            .args(["account", "add", "disk", "local-dir", "--path", "blobs"])
            .assert()
            .success();
    }
    let instance = Instance::start(tmp);
    signed_in(tmp, &instance.url, &token, "pw")
        .arg("unlock")
        .assert()
        .success();
    (instance, token)
}

#[test]
fn a_signed_in_machine_puts_gets_lists_moves_and_deletes_over_webdav() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let dav = Dav::new(&instance, Some(&token));

    assert_eq!(dav.mkcol("/docs").status, 201);
    assert_eq!(dav.ls("/docs"), Vec::<String>::new());
    assert_eq!(dav.put("/docs/hello.txt", b"hello over dav").status, 201);
    assert_eq!(dav.put("/docs/hello.txt", b"hello again").status, 204);
    assert_eq!(dav.put("/nowhere/file", b"x").status, 409);

    let got = dav.get("/docs/hello.txt");
    assert_eq!(got.status, 200);
    assert_eq!(got.body, b"hello again");
    assert_eq!(dav.ls("/"), ["docs"]);
    assert_eq!(dav.ls("/docs"), ["hello.txt"]);

    assert_eq!(dav.mv("/docs/hello.txt", "/hi.txt").status, 201);
    assert_eq!(dav.get("/docs/hello.txt").status, 404);
    assert_eq!(dav.get("/hi.txt").body, b"hello again");
    assert_eq!(dav.ls("/"), ["docs", "hi.txt"]);

    assert_eq!(dav.mv("/docs", "/papers").status, 201);
    assert_eq!(dav.ls("/"), ["hi.txt", "papers"]);

    assert_eq!(dav.delete("/papers").status, 204);
    assert_eq!(dav.delete("/hi.txt").status, 204);
    assert_eq!(dav.ls("/"), Vec::<String>::new());
}

#[test]
fn a_get_with_a_range_answers_with_just_those_bytes() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let dav = Dav::new(&instance, Some(&token));
    assert_eq!(
        dav.put("/alphabet", b"abcdefghijklmnopqrstuvwxyz").status,
        201
    );

    let part = dav.send("GET", "/alphabet", &[("Range", "bytes=2-5")], b"");
    assert_eq!(part.status, 206);
    assert_eq!(part.body, b"cdef");
    assert_eq!(part.header("Content-Range"), Some("bytes 2-5/26"));

    let tail = dav.send("GET", "/alphabet", &[("Range", "bytes=-3")], b"");
    assert_eq!(tail.status, 206);
    assert_eq!(tail.body, b"xyz");
}

#[test]
fn an_upload_whose_client_hangs_up_leaves_no_file_and_no_chunks() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let blobs = tmp.path().join("blobs");
    let before = chunk_blobs(&blobs);

    // Past the first Chunk, so some of it could have been stored already.
    let sent = vec![7u8; 9 * 1024 * 1024];
    put_and_hang_up(&instance, &token, "/half.bin", 20 * 1024 * 1024, &sent);

    let dav = Dav::new(&instance, Some(&token));
    assert_eq!(dav.get("/half.bin").status, 404);
    assert_eq!(dav.ls("/"), Vec::<String>::new());
    assert_chunks_become(&blobs, &before);
}

#[test]
fn an_interrupted_upload_over_a_file_keeps_the_old_file() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let dav = Dav::new(&instance, Some(&token));
    assert_eq!(dav.put("/notes.txt", b"the old notes").status, 201);
    let blobs = tmp.path().join("blobs");
    let before = chunk_blobs(&blobs);

    put_and_hang_up(&instance, &token, "/notes.txt", 1000, b"the new no");

    let got = dav.get("/notes.txt");
    assert_eq!(got.status, 200);
    assert_eq!(got.body, b"the old notes");
    assert_chunks_become(&blobs, &before);
}

#[test]
fn an_upload_of_several_chunks_cut_off_over_a_file_keeps_the_old_file_and_no_new_chunks() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let dav = Dav::new(&instance, Some(&token));
    assert_eq!(dav.put("/notes.txt", b"the old notes").status, 201);
    let blobs = tmp.path().join("blobs");
    let before = chunk_blobs(&blobs);

    // Two whole Chunks and some, each stored as it arrives.
    let sent = vec![7u8; 17 * 1024 * 1024];
    put_and_hang_up(&instance, &token, "/notes.txt", 40 * 1024 * 1024, &sent);

    assert_eq!(dav.get("/notes.txt").body, b"the old notes");
    assert_eq!(dav.ls("/"), ["notes.txt"]);
    assert_chunks_become(&blobs, &before);
}

#[test]
fn a_chunked_upload_cut_off_over_a_file_keeps_the_old_file_and_no_new_chunks() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let dav = Dav::new(&instance, Some(&token));
    assert_eq!(dav.put("/notes.txt", b"the old notes").status, 201);
    let blobs = tmp.path().join("blobs");
    let before = chunk_blobs(&blobs);

    // As curl sends from a pipe, and Finder does: no Content-Length, so
    // only the missing last chunk tells that the upload was cut off.
    let address = instance.url.trim_start_matches("http://");
    let mut stream = TcpStream::connect(address).unwrap();
    let auth = base64::engine::general_purpose::STANDARD.encode(format!("laptop:{token}"));
    write!(
        stream,
        "PUT /dav/notes.txt HTTP/1.1\r\nHost: {address}\r\n\
         Authorization: Basic {auth}\r\nTransfer-Encoding: chunked\r\n\r\n"
    )
    .unwrap();
    let part = vec![7u8; 1024 * 1024];
    for _ in 0..9 {
        write!(stream, "{:x}\r\n", part.len()).unwrap();
        stream.write_all(&part).unwrap();
        stream.write_all(b"\r\n").unwrap();
    }
    stream.flush().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    drop(stream);
    std::thread::sleep(Duration::from_millis(1000));

    assert_eq!(dav.get("/notes.txt").body, b"the old notes");
    assert_chunks_become(&blobs, &before);
}

#[test]
fn an_upload_stores_each_chunk_as_it_arrives_not_once_it_ends() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let blobs = tmp.path().join("blobs");
    let before = chunk_blobs(&blobs).len();
    let address = instance.url.trim_start_matches("http://");
    let mut stream = TcpStream::connect(address).unwrap();
    let auth = base64::engine::general_purpose::STANDARD.encode(format!("laptop:{token}"));
    write!(
        stream,
        "PUT /dav/big.bin HTTP/1.1\r\nHost: {address}\r\n\
         Authorization: Basic {auth}\r\nContent-Length: {}\r\n\r\n",
        40 * 1024 * 1024
    )
    .unwrap();
    stream.write_all(&pattern(5, 17 * 1024 * 1024)).unwrap();
    stream.flush().unwrap();

    // Two whole Chunks have come; the upload is still open.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while chunk_blobs(&blobs).len() < before + 2 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(chunk_blobs(&blobs).len(), before + 2);

    drop(stream);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while chunk_blobs(&blobs).len() > before && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(chunk_blobs(&blobs).len(), before);
}

#[test]
fn an_upload_of_exactly_two_chunks_reads_back_whole_as_two_chunks() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let dav = Dav::new(&instance, Some(&token));
    let data = pattern(3, 2 * zenkumo_core::CHUNK_SIZE);

    assert_eq!(dav.put("/two.bin", &data).status, 201);
    assert_eq!(dav.get("/two.bin").body, data);
    assert_eq!(chunk_blobs(&tmp.path().join("blobs")).len(), 2);
}

#[test]
fn a_put_that_cannot_be_fully_replicated_fails_and_leaves_no_file() {
    let tmp = TempDir::new().unwrap();
    // No Storage Account to hold the one Replica each Chunk needs.
    let (instance, token) = unlocked_instance(&tmp, false);
    let dav = Dav::new(&instance, Some(&token));

    let put = dav.put("/report", b"important");
    assert_eq!(put.status, 507, "{}", put.text());
    assert_eq!(dav.get("/report").status, 404);
    assert_eq!(dav.ls("/"), Vec::<String>::new());
}

#[test]
fn webdav_needs_a_sign_in_of_this_instance_and_an_unlocked_drive() {
    let tmp = TempDir::new().unwrap();
    let token = drive_with_an_owner(&tmp);
    let instance = Instance::start(&tmp);

    for dav in [
        Dav::new(&instance, None),
        Dav::new(&instance, Some("not-a-real-token")),
    ] {
        let reply = dav.get("/");
        assert_eq!(reply.status, 401);
        // So a WebDAV client knows to ask for the Sign-in secret.
        assert!(
            reply
                .header("WWW-Authenticate")
                .is_some_and(|v| v.starts_with("Basic"))
        );
    }

    let dav = Dav::new(&instance, Some(&token));
    let locked = dav.send("PROPFIND", "/", &[("Depth", "1")], b"");
    assert_eq!(locked.status, 423);
    assert!(
        locked.text().contains("zenkumo unlock"),
        "{}",
        locked.text()
    );
}

#[cfg(unix)]
#[test]
fn changes_are_in_a_catalog_snapshot_once_the_instance_stops() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let dav = Dav::new(&instance, Some(&token));
    assert_eq!(dav.mkcol("/docs").status, 201);
    assert_eq!(dav.put("/docs/a.txt", b"one").status, 201);
    assert_eq!(dav.put("/docs/b.txt", b"two").status, 201);

    // Well within the quiet time, so only stopping takes the snapshot.
    assert!(instance.terminate().success());

    // The Catalog is lost; the snapshot on the Storage Account has it all.
    std::fs::remove_dir_all(tmp.path().join("home")).unwrap();
    on_the_box(&tmp)
        .args(["restore", "local-dir", "--path", "blobs"])
        .assert()
        .success();
    on_the_box(&tmp)
        .args(["ls", "/docs"])
        .assert()
        .success()
        .stdout("a.txt\t3\nb.txt\t3\n");
}

/// `len` bytes that differ from those of any other `seed`, Chunk by Chunk.
fn pattern(seed: usize, len: usize) -> Vec<u8> {
    (0..=250u8).cycle().skip(seed).take(len).collect()
}

/// Three Chunks' worth.
const BIG: usize = 20 * 1024 * 1024;

#[test]
fn two_machines_putting_different_files_at_once_both_succeed() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    std::thread::scope(|s| {
        for (name, seed) in [("/a.bin", 1), ("/b.bin", 2)] {
            let dav = Dav::new(&instance, Some(&token));
            s.spawn(move || assert_eq!(dav.put(name, &pattern(seed, BIG)).status, 201));
        }
    });
    let dav = Dav::new(&instance, Some(&token));
    for (name, seed) in [("/a.bin", 1), ("/b.bin", 2)] {
        let got = dav.get(name);
        assert_eq!(got.status, 200);
        assert!(
            got.body == pattern(seed, BIG),
            "{name} read back other bytes"
        );
    }
}

#[test]
fn two_machines_putting_one_path_at_once_leave_one_whole_file_and_no_extra_chunks() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    std::thread::scope(|s| {
        for seed in [1, 2] {
            let dav = Dav::new(&instance, Some(&token));
            s.spawn(move || {
                let status = dav.put("/same.bin", &pattern(seed, BIG)).status;
                assert!(status == 201 || status == 204, "PUT gave {status}");
            });
        }
    });
    let got = Dav::new(&instance, Some(&token)).get("/same.bin");
    assert_eq!(got.status, 200);
    assert!(
        got.body == pattern(1, BIG) || got.body == pattern(2, BIG),
        "same.bin is neither upload whole"
    );
    assert_eq!(chunk_blobs(&tmp.path().join("blobs")).len(), 3);
}

#[test]
fn a_drain_and_a_scrub_while_files_are_put_leave_every_file_readable_and_replicated() {
    let tmp = TempDir::new().unwrap();
    let token = drive_with_an_owner(&tmp);
    for (name, path) in [("disk", "blobs"), ("spare", "spare")] {
        on_the_box(&tmp)
            .args(["account", "add", name, "local-dir", "--path", path])
            .assert()
            .success();
    }
    let instance = Instance::start(&tmp);
    let device = || signed_in(&tmp, &instance.url, &token, "pw");
    device().arg("unlock").assert().success();
    let files: Vec<(String, Vec<u8>)> = (0..6)
        .map(|i| (format!("/f{i}.bin"), pattern(i, 9 * 1024 * 1024)))
        .collect();

    std::thread::scope(|s| {
        let dav = Dav::new(&instance, Some(&token));
        let files = &files;
        s.spawn(move || {
            for (name, body) in files {
                assert_eq!(dav.put(name, body).status, 201, "PUT {name}");
            }
        });
        std::thread::sleep(Duration::from_millis(300));
        device().args(["account", "rm", "disk"]).assert().success();
        device().arg("scrub").assert().success();
    });

    let dav = Dav::new(&instance, Some(&token));
    for (name, body) in &files {
        let got = dav.get(name);
        assert_eq!(got.status, 200, "GET {name}");
        assert!(got.body == *body, "{name} read back other bytes");
    }
    device()
        .arg("status")
        .assert()
        .success()
        .stdout(predicates::str::contains("Under-replicated files: 0"));
}

#[test]
fn a_get_while_the_file_is_replaced_gives_the_old_file_or_the_new_whole() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let dav = Dav::new(&instance, Some(&token));
    let (old, new) = (pattern(1, BIG), pattern(2, BIG));
    assert_eq!(dav.put("/f.bin", &old).status, 201);

    // A GET read slowly, as by a client on a slow link: the file is
    // replaced while the first of its Chunks is still on its way.
    let address = instance.url.trim_start_matches("http://");
    let mut stream = TcpStream::connect(address).unwrap();
    let auth = base64::engine::general_purpose::STANDARD.encode(format!("laptop:{token}"));
    write!(
        stream,
        "GET /dav/f.bin HTTP/1.1\r\nHost: {address}\r\nAuthorization: Basic {auth}\r\n\r\n"
    )
    .unwrap();
    let mut response = std::io::BufReader::new(stream);
    let mut length = None;
    loop {
        let mut line = String::new();
        std::io::BufRead::read_line(&mut response, &mut line).unwrap();
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    let mut body = vec![0; 1024 * 1024];
    std::io::Read::read_exact(&mut response, &mut body).unwrap();

    let replaced = dav.put("/f.bin", &new).status;
    assert!(replaced == 204 || replaced == 201, "PUT gave {replaced}");

    std::io::Read::read_to_end(
        &mut std::io::Read::take(&mut response, (BIG - body.len()) as u64),
        &mut body,
    )
    .ok();
    assert_eq!(length, Some(BIG));
    assert!(
        body == old || body == new,
        "the GET gave {} bytes, {}",
        body.len(),
        if body.len() == BIG {
            "a mix of the two"
        } else {
            "cut short"
        }
    );
}

impl Dav {
    fn copy(&self, from: &str, to: &str, headers: &[(&str, &str)]) -> Reply {
        let destination = self.url(to);
        let mut all = vec![("Destination", destination.as_str())];
        all.extend_from_slice(headers);
        self.send("COPY", from, &all, b"")
    }

    /// Takes an exclusive write lock on `path`, returning the reply and the
    /// lock token, as `<opaquelocktoken:…>`.
    fn lock(&self, path: &str, headers: &[(&str, &str)]) -> (Reply, String) {
        let body = br#"<?xml version="1.0" encoding="utf-8"?>
<D:lockinfo xmlns:D="DAV:">
  <D:lockscope><D:exclusive/></D:lockscope>
  <D:locktype><D:write/></D:locktype>
  <D:owner>laptop</D:owner>
</D:lockinfo>"#;
        let reply = self.send("LOCK", path, headers, body);
        let token = reply.header("Lock-Token").unwrap_or_default().to_owned();
        (reply, token)
    }
}

#[test]
fn a_copy_of_a_file_or_a_folder_reads_back_and_leaves_the_original() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let dav = Dav::new(&instance, Some(&token));
    assert_eq!(dav.mkcol("/docs").status, 201);
    assert_eq!(dav.mkcol("/docs/deep").status, 201);
    assert_eq!(dav.put("/docs/deep/big.bin", &pattern(3, BIG)).status, 201);
    assert_eq!(dav.put("/hello.txt", b"hello").status, 201);

    assert_eq!(dav.copy("/hello.txt", "/hello%20copy.txt", &[]).status, 201);
    assert_eq!(dav.copy("/docs", "/docs%20copy", &[]).status, 201);
    assert_eq!(dav.get("/hello%20copy.txt").body, b"hello");
    assert!(
        dav.get("/docs%20copy/deep/big.bin").body == pattern(3, BIG),
        "the copy read back other bytes"
    );

    // The copies are files of their own.
    assert_eq!(dav.delete("/docs").status, 204);
    assert_eq!(dav.put("/hello.txt", b"changed").status, 204);
    assert!(
        dav.get("/docs%20copy/deep/big.bin").body == pattern(3, BIG),
        "the copy read back other bytes"
    );
    assert_eq!(dav.get("/hello%20copy.txt").body, b"hello");

    let refused = dav.copy("/hello.txt", "/hello%20copy.txt", &[("Overwrite", "F")]);
    assert_eq!(refused.status, 412);
    assert_eq!(dav.copy("/hello.txt", "/hello%20copy.txt", &[]).status, 204);
    assert_eq!(dav.get("/hello%20copy.txt").body, b"changed");
}

#[test]
fn a_lock_on_a_new_path_makes_an_empty_file() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let dav = Dav::new(&instance, Some(&token));

    let (reply, lock) = dav.lock("/new.txt", &[]);
    assert_eq!(reply.status, 201, "{}", reply.text());
    let got = dav.get("/new.txt");
    assert_eq!(got.status, 200);
    assert_eq!(got.body, b"");
    assert_eq!(dav.ls("/"), ["new.txt"]);

    // Its locker then writes it, as Finder and Office do.
    let held = format!("({lock})");
    let put = dav.send("PUT", "/new.txt", &[("If", &held)], b"written");
    assert_eq!(put.status, 204);
    assert_eq!(dav.get("/new.txt").body, b"written");
}

#[test]
fn a_locked_file_is_changed_only_with_its_lock_token_until_unlocked() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let (mine, theirs) = (
        Dav::new(&instance, Some(&token)),
        Dav::new(&instance, Some(&token)),
    );
    assert_eq!(mine.put("/notes.txt", b"mine").status, 201);
    let (reply, lock) = mine.lock("/notes.txt", &[]);
    assert_eq!(reply.status, 200, "{}", reply.text());

    assert_eq!(theirs.put("/notes.txt", b"theirs").status, 423);
    assert_eq!(theirs.delete("/notes.txt").status, 423);
    assert_eq!(theirs.mv("/notes.txt", "/moved.txt").status, 423);
    assert_eq!(theirs.lock("/notes.txt", &[]).0.status, 423);
    assert_eq!(theirs.get("/notes.txt").body, b"mine");

    let held = format!("({lock})");
    let put = mine.send("PUT", "/notes.txt", &[("If", &held)], b"mine, again");
    assert_eq!(put.status, 204);
    let unlock = mine.send("UNLOCK", "/notes.txt", &[("Lock-Token", &lock)], b"");
    assert_eq!(unlock.status, 204);

    assert_eq!(theirs.put("/notes.txt", b"theirs").status, 204);
    assert_eq!(mine.get("/notes.txt").body, b"theirs");
}

#[test]
fn a_lock_stops_holding_its_file_once_it_times_out() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let dav = Dav::new(&instance, Some(&token));
    assert_eq!(dav.put("/notes.txt", b"old").status, 201);
    let (reply, _) = dav.lock("/notes.txt", &[("Timeout", "Second-1")]);
    assert_eq!(reply.status, 200, "{}", reply.text());
    assert_eq!(dav.put("/notes.txt", b"new").status, 423);

    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert_eq!(dav.put("/notes.txt", b"new").status, 204);
    assert_eq!(dav.get("/notes.txt").body, b"new");
}

#[test]
fn a_put_onto_a_folder_or_a_new_only_put_onto_a_file_is_refused() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let dav = Dav::new(&instance, Some(&token));
    assert_eq!(dav.put("/docs/a", b"abc").status, 409);
    assert_eq!(dav.mkcol("/docs").status, 201);
    assert_eq!(dav.put("/docs/a", b"abc").status, 201);

    // Refused before the body is read, so none is sent: the Instance may
    // close the connection while a body is still on its way.
    assert_eq!(dav.put("/docs", b"").status, 403);
    let new_only = dav.send("PUT", "/docs/a", &[("If-None-Match", "*")], b"");
    assert_eq!(new_only.status, 412);

    assert_eq!(dav.ls("/docs"), ["a"]);
    assert_eq!(dav.get("/docs/a").body, b"abc");
}

#[test]
fn a_folder_is_listed_not_downloaded() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let dav = Dav::new(&instance, Some(&token));
    assert_eq!(dav.mkcol("/docs").status, 201);
    assert_eq!(dav.get("/docs/").status, 405);
}

#[test]
fn a_path_that_is_not_utf8_is_refused() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let dav = Dav::new(&instance, Some(&token));
    // Refused before the body is read, so none is sent: the Instance may
    // close the connection while a body is still on its way.
    assert_eq!(dav.put("/%FF", b"").status, 403);
    assert_eq!(dav.get("/%FF").status, 403);
    assert_eq!(dav.ls("/"), Vec::<String>::new());
}

#[test]
fn a_get_of_a_file_no_storage_account_can_serve_fails_with_bad_gateway() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let dav = Dav::new(&instance, Some(&token));
    assert_eq!(dav.put("/f", b"on the disk").status, 201);
    std::fs::rename(tmp.path().join("blobs"), tmp.path().join("away")).unwrap();

    // Answered before any of the file is sent, so the client is told why
    // rather than seeing the download cut off.
    assert_eq!(dav.get("/f").status, 502);
    std::fs::rename(tmp.path().join("away"), tmp.path().join("blobs")).unwrap();
    assert_eq!(dav.get("/f").body, b"on the disk");
}

/// What Windows sends after each upload (#114).
const WIN32_PROPPATCH: &str = r#"<?xml version="1.0" encoding="utf-8" ?>
<D:propertyupdate xmlns:D="DAV:" xmlns:Z="urn:schemas-microsoft-com:"><D:set><D:prop>
<Z:Win32CreationTime>Sat, 28 Nov 2026 07:00:00 GMT</Z:Win32CreationTime>
<Z:Win32LastAccessTime>Sat, 28 Nov 2026 07:00:01 GMT</Z:Win32LastAccessTime>
<Z:Win32LastModifiedTime>Sat, 28 Nov 2026 07:00:02 GMT</Z:Win32LastModifiedTime>
<Z:Win32FileAttributes>00000020</Z:Win32FileAttributes>
</D:prop></D:set></D:propertyupdate>"#;

#[test]
fn the_win32_properties_explorer_sets_after_an_upload_are_acknowledged() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let dav = Dav::new(&instance, Some(&token));
    assert_eq!(dav.put("/copied.txt", b"from explorer").status, 201);

    let patch = dav.send("PROPPATCH", "/copied.txt", &[], WIN32_PROPPATCH.as_bytes());
    assert_eq!(patch.status, 207, "{}", patch.text());
    assert!(patch.text().contains("200 OK"), "{}", patch.text());
    assert!(!patch.text().contains("403"), "{}", patch.text());
    assert_eq!(dav.get("/copied.txt").body, b"from explorer");
}

#[test]
fn a_property_the_drive_cannot_keep_is_refused_by_itself() {
    let tmp = TempDir::new().unwrap();
    let (instance, token) = unlocked_instance(&tmp, true);
    let dav = Dav::new(&instance, Some(&token));
    assert_eq!(dav.put("/f", b"x").status, 201);

    let patch = dav.send(
        "PROPPATCH",
        "/f",
        &[],
        br#"<?xml version="1.0"?><D:propertyupdate xmlns:D="DAV:" xmlns:X="urn:example:"><D:set><D:prop><X:colour>red</X:colour></D:prop></D:set></D:propertyupdate>"#,
    );
    assert_eq!(patch.status, 207, "{}", patch.text());
    assert!(patch.text().contains("403 Forbidden"), "{}", patch.text());
}
