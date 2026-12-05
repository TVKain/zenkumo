//! File names with spaces, Unicode and reserved characters, from the CLI
//! and over WebDAV, where they are percent-encoded (#75). Names that differ
//! only in Unicode normalisation name one file, kept in NFC (ADR 0010).

mod common;

use assert_cmd::assert::Assert;
use common::{Instance, app_password, dav_auth, drive_with_an_owner, on_the_box, signed_in};
use tempfile::TempDir;
use ureq::Agent;
use ureq::http::{Request, Response};

/// Names that are awkward somewhere: in a URL, a shell or a file system.
const NAMES: &[&str] = &[
    "a file.txt",
    "100% sure.txt",
    "#hash.txt",
    "what?.txt",
    "a+b=c&d.txt",
    "caf\u{e9}.txt",
    "\u{65e5}\u{672c}\u{8a9e}.txt",
    "\u{1f389} party.txt",
    "'quotes' \"and\" [brackets].txt",
];
const FOLDER: &str = "my docs \u{fc}";

/// "café" spelt two ways: one code point for é, or e and a combining accent.
const CAFE_NFC: &str = "caf\u{e9}";
const CAFE_NFD: &str = "cafe\u{301}";

fn content(name: &str) -> Vec<u8> {
    format!("the file called {name}").into_bytes()
}

fn ok(tmp: &TempDir, args: &[&str]) -> Assert {
    on_the_box(tmp).args(args).assert().success()
}

fn stdout(assert: &Assert) -> String {
    String::from_utf8(assert.get_output().stdout.clone()).unwrap()
}

/// The names `zenkumo ls` gives for `folder`, folders ending in `/`.
fn cli_ls(tmp: &TempDir, folder: &str) -> Vec<String> {
    let listing = stdout(&ok(tmp, &["ls", folder]));
    let mut names: Vec<String> = listing
        .lines()
        .map(|l| l.split('\t').next().unwrap().to_owned())
        .collect();
    names.sort();
    names
}

fn sorted(names: impl IntoIterator<Item = impl Into<String>>) -> Vec<String> {
    let mut names: Vec<String> = names.into_iter().map(Into::into).collect();
    names.sort();
    names
}

/// Puts each of NAMES into FOLDER from the CLI.
fn cli_put_all(tmp: &TempDir) {
    for (i, name) in NAMES.iter().enumerate() {
        let source = tmp.path().join(format!("source-{i}"));
        std::fs::write(&source, content(name)).unwrap();
        ok(
            tmp,
            &[
                "put",
                source.to_str().unwrap(),
                &format!("/{FOLDER}/{name}"),
            ],
        );
    }
}

#[test]
fn unusual_names_put_list_move_get_and_delete_from_the_cli() {
    let tmp = TempDir::new().unwrap();
    ok(&tmp, &["init", "--replication-factor", "1"]);
    ok(
        &tmp,
        &["account", "add", "disk", "local-dir", "--path", "blobs"],
    );
    cli_put_all(&tmp);

    assert_eq!(cli_ls(&tmp, "/"), [format!("{FOLDER}/")]);
    assert_eq!(
        cli_ls(&tmp, &format!("/{FOLDER}")),
        sorted(NAMES.iter().copied())
    );
    for name in NAMES {
        let path = format!("/{FOLDER}/{name}");
        ok(&tmp, &["get", &path, "-"]).stdout(content(name));
        let moved = format!("/{name} moved");
        ok(&tmp, &["mv", &path, &moved]);
        ok(&tmp, &["get", &moved, "-"]).stdout(content(name));
        ok(&tmp, &["rm", &moved]);
    }
    assert_eq!(cli_ls(&tmp, &format!("/{FOLDER}")), Vec::<String>::new());
    assert_eq!(cli_ls(&tmp, "/"), [format!("{FOLDER}/")]);
}

#[test]
fn a_restored_drive_keeps_the_names_exactly() {
    let tmp = TempDir::new().unwrap();
    ok(&tmp, &["init", "--replication-factor", "1"]);
    ok(
        &tmp,
        &["account", "add", "disk", "local-dir", "--path", "blobs"],
    );
    cli_put_all(&tmp);
    ok(&tmp, &["snapshot"]);

    std::fs::remove_dir_all(tmp.path().join("home")).unwrap();
    ok(&tmp, &["restore", "local-dir", "--path", "blobs"]);
    assert_eq!(
        cli_ls(&tmp, &format!("/{FOLDER}")),
        sorted(NAMES.iter().copied())
    );
    for name in NAMES {
        ok(&tmp, &["get", &format!("/{FOLDER}/{name}"), "-"]).stdout(content(name));
    }
}

#[test]
fn names_that_differ_only_in_unicode_normalisation_are_one_file_from_the_cli() {
    let tmp = TempDir::new().unwrap();
    ok(&tmp, &["init", "--replication-factor", "1"]);
    ok(
        &tmp,
        &["account", "add", "disk", "local-dir", "--path", "blobs"],
    );
    std::fs::write(tmp.path().join("one"), "one").unwrap();
    std::fs::write(tmp.path().join("two"), "two").unwrap();

    ok(&tmp, &["put", "one", &format!("/{CAFE_NFD}")]);
    assert_eq!(cli_ls(&tmp, "/"), [CAFE_NFC]);
    ok(&tmp, &["put", "two", &format!("/{CAFE_NFC}")]);
    assert_eq!(cli_ls(&tmp, "/"), [CAFE_NFC]);
    ok(&tmp, &["get", &format!("/{CAFE_NFD}"), "-"]).stdout("two");

    // A folder named one way, reached the other.
    ok(&tmp, &["put", "one", &format!("/{CAFE_NFD} folder/one")]);
    ok(
        &tmp,
        &[
            "mv",
            &format!("/{CAFE_NFC}"),
            &format!("/{CAFE_NFC} folder/{CAFE_NFD}"),
        ],
    );
    assert_eq!(
        cli_ls(&tmp, &format!("/{CAFE_NFD} folder")),
        [CAFE_NFC, "one"]
    );
    ok(&tmp, &["rm", &format!("/{CAFE_NFD} folder/{CAFE_NFD}")]);
    assert_eq!(cli_ls(&tmp, &format!("/{CAFE_NFC} folder")), ["one"]);
}

/// A WebDAV client, which percent-encodes every name it sends.
struct Dav {
    agent: Agent,
    root: String,
    authorization: String,
}

impl Dav {
    fn new(instance: &Instance, app_password: &str) -> Dav {
        Dav {
            agent: Agent::config_builder()
                .http_status_as_error(false)
                .allow_non_standard_methods(true)
                .build()
                .into(),
            root: format!("{}/dav", instance.url),
            authorization: dav_auth(app_password),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.root, encode(path))
    }

    fn send(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> (u16, Vec<u8>) {
        let mut request = Request::builder()
            .method(method)
            .uri(self.url(path))
            .header("Authorization", &self.authorization);
        for (k, v) in headers {
            request = request.header(*k, *v);
        }
        let mut response: Response<ureq::Body> = self
            .agent
            .run(request.body(body.to_vec()).unwrap())
            .unwrap();
        let body = response.body_mut().read_to_vec().unwrap();
        (response.status().as_u16(), body)
    }

    fn put(&self, path: &str, body: &[u8]) -> u16 {
        self.send("PUT", path, &[], body).0
    }

    fn get(&self, path: &str) -> (u16, Vec<u8>) {
        self.send("GET", path, &[], b"")
    }

    fn mv(&self, from: &str, to: &str) -> u16 {
        let destination = self.url(to);
        self.send("MOVE", from, &[("Destination", &destination)], b"")
            .0
    }

    /// The names directly inside the folder at `path`, decoded, folders
    /// ending in `/`.
    fn ls(&self, path: &str) -> Vec<String> {
        let (status, body) = self.send("PROPFIND", path, &[("Depth", "1")], b"");
        assert_eq!(status, 207);
        let text = String::from_utf8(body).unwrap();
        let mut names: Vec<String> = text
            .split("<D:response>")
            .skip(1)
            .filter_map(|s| s.split("<D:href>").nth(1)?.split("</D:href>").next())
            .map(|href| {
                let href = decode(href);
                let folder = href.ends_with('/');
                let name = href
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap()
                    .to_owned();
                if folder { format!("{name}/") } else { name }
            })
            .collect();
        // The first response is the folder itself.
        names.remove(0);
        names.sort();
        names
    }
}

/// Percent-encodes every byte of `path` but unreserved ones and `/`.
fn encode(path: &str) -> String {
    path.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn decode(href: &str) -> String {
    let bytes = href.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            out.push(u8::from_str_radix(&href[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

/// A drive with somewhere to keep Chunks, served and unlocked. Returns
/// the Instance and an App Password of its Owner.
fn unlocked_instance(tmp: &TempDir) -> (Instance, String) {
    let token = drive_with_an_owner(tmp);
    ok(
        tmp,
        &["account", "add", "disk", "local-dir", "--path", "blobs"],
    );
    let app = app_password(tmp);
    let instance = Instance::start(tmp);
    signed_in(tmp, &instance.url, &token, "pw for the tests")
        .arg("unlock")
        .assert()
        .success();
    (instance, app)
}

#[test]
fn unusual_names_put_list_move_get_and_delete_over_webdav() {
    let tmp = TempDir::new().unwrap();
    let (instance, app) = unlocked_instance(&tmp);
    let dav = Dav::new(&instance, &app);
    assert_eq!(dav.send("MKCOL", &format!("/{FOLDER}"), &[], b"").0, 201);
    for name in NAMES {
        assert_eq!(
            dav.put(&format!("/{FOLDER}/{name}"), &content(name)),
            201,
            "{name}"
        );
    }

    assert_eq!(dav.ls("/"), [format!("{FOLDER}/")]);
    assert_eq!(dav.ls(&format!("/{FOLDER}")), sorted(NAMES.iter().copied()));
    for name in NAMES {
        let path = format!("/{FOLDER}/{name}");
        assert_eq!(dav.get(&path), (200, content(name)), "{name}");
        let moved = format!("/{name} moved");
        assert_eq!(dav.mv(&path, &moved), 201, "{name}");
        assert_eq!(dav.get(&moved), (200, content(name)), "{name}");
        assert_eq!(dav.send("DELETE", &moved, &[], b"").0, 204, "{name}");
    }
    assert_eq!(dav.ls(&format!("/{FOLDER}")), Vec::<String>::new());
}

#[cfg(unix)]
#[test]
fn a_name_from_the_cli_shows_up_the_same_over_webdav_and_the_other_way_round() {
    let tmp = TempDir::new().unwrap();
    let token = drive_with_an_owner(&tmp);
    ok(
        &tmp,
        &["account", "add", "disk", "local-dir", "--path", "blobs"],
    );
    cli_put_all(&tmp);

    let app = app_password(&tmp);
    let instance = Instance::start(&tmp);
    signed_in(&tmp, &instance.url, &token, "pw for the tests")
        .arg("unlock")
        .assert()
        .success();
    let dav = Dav::new(&instance, &app);
    assert_eq!(dav.ls(&format!("/{FOLDER}")), sorted(NAMES.iter().copied()));
    for name in NAMES {
        assert_eq!(
            dav.get(&format!("/{FOLDER}/{name}")),
            (200, content(name)),
            "{name}"
        );
        assert_eq!(
            dav.put(&format!("/{name} over dav"), &content(name)),
            201,
            "{name}"
        );
    }
    assert!(instance.terminate().success());

    let over_dav: Vec<String> = NAMES.iter().map(|n| format!("{n} over dav")).collect();
    let mut expected = over_dav.clone();
    expected.push(format!("{FOLDER}/"));
    assert_eq!(cli_ls(&tmp, "/"), sorted(expected));
    for (name, path) in NAMES.iter().zip(&over_dav) {
        ok(&tmp, &["get", &format!("/{path}"), "-"]).stdout(content(name));
    }
}

#[test]
fn names_that_differ_only_in_unicode_normalisation_are_one_file_over_webdav() {
    let tmp = TempDir::new().unwrap();
    let (instance, app) = unlocked_instance(&tmp);
    let dav = Dav::new(&instance, &app);

    assert_eq!(dav.put(&format!("/{CAFE_NFD}"), b"one"), 201);
    assert_eq!(dav.ls("/"), [CAFE_NFC]);
    assert_eq!(dav.put(&format!("/{CAFE_NFC}"), b"two"), 204);
    assert_eq!(dav.ls("/"), [CAFE_NFC]);
    assert_eq!(dav.get(&format!("/{CAFE_NFD}")), (200, b"two".to_vec()));
    assert_eq!(dav.get(&format!("/{CAFE_NFC}")), (200, b"two".to_vec()));
    assert_eq!(dav.send("DELETE", &format!("/{CAFE_NFD}"), &[], b"").0, 204);
    assert_eq!(dav.ls("/"), Vec::<String>::new());
}
