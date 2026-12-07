//! What a machine sees when the Instance can't be reached, or the URL is
//! wrong (#79): a clear message, at once, rather than a hang. Timeouts are
//! tested on the client itself, with short ones.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener};
use std::thread;
use std::time::Duration;

use common::{signed_in, zenkumo};
use predicates::prelude::*;
use predicates::str::contains;
use socket2::{Domain, Socket, Type};
use tempfile::TempDir;

/// The CLI on a machine with no Sign-in secret at hand: a run that gets as
/// far as needing one fails, since there is no terminal to ask on.
fn without_a_token(tmp: &TempDir, url: &str) -> assert_cmd::Command {
    let mut cmd = zenkumo();
    cmd.env("ZENKUMO_HOME", tmp.path().join("no-home-here"))
        .env("ZENKUMO_INSTANCE", url)
        .env_remove("ZENKUMO_TOKEN")
        .env_remove("ZENKUMO_ALLOW_PLAIN_HTTP")
        .current_dir(tmp.path());
    cmd
}

#[test]
fn an_instance_that_is_not_running_is_reported_at_once() {
    let tmp = TempDir::new().unwrap();
    // A port held but not listened on, so nothing answers there. Freed
    // instead, Windows may hand it to the CLI's own connection as its local
    // port, which then connects to itself and reads back its own request.
    let held = Socket::new(Domain::IPV4, Type::STREAM, None).unwrap();
    held.bind(&SocketAddr::from(([127, 0, 0, 1], 0)).into())
        .unwrap();
    let port = held.local_addr().unwrap().as_socket().unwrap().port();
    signed_in(
        &tmp,
        &format!("http://127.0.0.1:{port}"),
        "token",
        "pw for the tests",
    )
    .arg("status")
    .timeout(Duration::from_secs(20))
    .assert()
    .failure()
    .stderr(contains(
        "nothing is listening there; is the Instance running?",
    ));
}

#[test]
fn a_server_that_is_not_an_instance_is_reported_as_the_wrong_url() {
    let tmp = TempDir::new().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    // A web server with no such page, as most URLs one gets wrong are.
    thread::spawn(move || {
        for stream in listener.incoming() {
            let stream = stream.unwrap();
            let mut lines = BufReader::new(&stream).lines();
            while lines.next().is_some_and(|l| !l.unwrap().is_empty()) {}
            let page = "<html>Not Found</html>";
            write!(
                &stream,
                "HTTP/1.1 404 Not Found\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{page}",
                page.len()
            )
            .unwrap();
        }
    });
    signed_in(&tmp, &url, "token", "pw for the tests")
        .arg("status")
        .timeout(Duration::from_secs(20))
        .assert()
        .failure()
        .stderr(contains(format!(
            "the server at {url} is not a Zenkumo Instance"
        )))
        .stderr(contains("it answered 404 Not Found"))
        .stderr(contains("is the URL right?"));
}

#[test]
fn a_url_with_no_scheme_is_refused_before_the_sign_in_secret_is_asked_for() {
    let tmp = TempDir::new().unwrap();
    without_a_token(&tmp, "zenkumo.example.com:7878")
        .arg("status")
        .assert()
        .failure()
        .stderr(contains(
            "`zenkumo.example.com:7878` is not the URL of an Instance",
        ))
        .stderr(contains("Sign-in secret").not());
}

#[test]
fn plain_http_to_another_machine_is_refused_unless_allowed() {
    let tmp = TempDir::new().unwrap();
    // A documentation address: nothing is ever there, so a run that tried
    // to reach it would not fail like this.
    let url = "http://192.0.2.1:7878";
    without_a_token(&tmp, url)
        .arg("unlock")
        .assert()
        .failure()
        .stderr(contains(format!(
            "{url} is plain HTTP to another machine, so the Sign-in secret, Password and Passphrase would cross the network unprotected"
        )))
        .stderr(contains("--allow-plain-http"))
        .stderr(contains("Sign-in secret:").not());
    // Allowed, it gets as far as needing the Sign-in secret, and with no
    // terminal to ask on says so at once, rather than wait (#101).
    for allowed in [
        without_a_token(&tmp, url).args(["--allow-plain-http", "status"]),
        without_a_token(&tmp, url)
            .env("ZENKUMO_ALLOW_PLAIN_HTTP", "true")
            .arg("status"),
    ] {
        allowed
            .timeout(Duration::from_secs(20))
            .assert()
            .failure()
            .stderr(contains("plain HTTP").not())
            .stderr(contains(
                "this machine isn't signed in to http://192.0.2.1:7878: sign in with `zenkumo login`, or set ZENKUMO_TOKEN",
            ));
    }
}
