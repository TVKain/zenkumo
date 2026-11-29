//! The commands that mount the Virtual Drive with each OS's own WebDAV
//! client, open it, and unmount it (#181), signing in with the User's name
//! and an App Password (#210).

use std::sync::Arc;

use zenkumo_desktop::mount::{
    Command, DavLogin, MountError, Os, Runner, mount, mount_command, mounted,
};

const APP_PASSWORD: &str = "abc123";
const LOGIN: DavLogin = DavLogin {
    user: "Khanh",
    app_password: APP_PASSWORD,
};

fn cmd(program: &str, args: &[&str], stdin: Option<&str>) -> Command {
    Command {
        program: program.to_owned(),
        args: args.iter().map(|&a| a.to_owned()).collect(),
        stdin: stdin.map(str::to_owned),
    }
}

#[test]
fn windows_maps_a_free_drive_letter_with_the_name_and_app_password() {
    assert_eq!(
        mount_command(Os::Windows, "https://drive.example:8443", &LOGIN),
        cmd(
            "net",
            &[
                "use",
                "*",
                "https://drive.example:8443/dav/",
                APP_PASSWORD,
                "/user:Khanh",
                "/persistent:no"
            ],
            None,
        )
    );
}

#[test]
fn windows_opens_and_unmounts_the_letter_net_use_gave() {
    let m = mounted(
        Os::Windows,
        "https://drive.example",
        "Khanh",
        "Drive Z: is now connected to https://drive.example/dav/.\r\n\r\nThe command completed successfully.\r\n",
    );
    assert_eq!(m.at, "Z:");
    assert_eq!(m.open, cmd("explorer", &["Z:\\"], None));
    assert_eq!(m.unmount, cmd("net", &["use", "Z:", "/delete", "/y"], None));
}

#[test]
fn linux_mounts_with_gio_giving_the_app_password_on_stdin_not_in_the_arguments() {
    let https = mount_command(Os::Linux, "https://drive.example/zk/", &LOGIN);
    assert_eq!(
        https,
        cmd(
            "gio",
            &["mount", "davs://Khanh@drive.example/zk/dav/"],
            Some("abc123\n")
        )
    );
    assert!(!https.args.iter().any(|a| a.contains(APP_PASSWORD)));
    assert_eq!(
        mount_command(Os::Linux, "http://localhost:7070", &LOGIN).args[1],
        "dav://Khanh@localhost:7070/dav/"
    );
}

#[test]
fn linux_opens_and_unmounts_the_same_location() {
    let m = mounted(Os::Linux, "http://localhost:7070", "Khanh", "");
    assert_eq!(m.at, "dav://Khanh@localhost:7070/dav/");
    assert_eq!(
        m.open,
        cmd("gio", &["open", "dav://Khanh@localhost:7070/dav/"], None)
    );
    assert_eq!(
        m.unmount,
        cmd(
            "gio",
            &["mount", "-u", "dav://Khanh@localhost:7070/dav/"],
            None
        )
    );
}

#[test]
fn macos_asks_finder_to_connect_and_leaves_the_app_password_out() {
    let c = mount_command(Os::MacOs, "https://drive.example", &LOGIN);
    assert_eq!(
        c,
        cmd(
            "osascript",
            &["-e", "mount volume \"https://Khanh@drive.example/dav/\""],
            None,
        )
    );
}

#[test]
fn macos_opens_and_unmounts_the_volume_finder_made() {
    let m = mounted(Os::MacOs, "https://drive.example", "Khanh", "file dav:\n");
    assert_eq!(m.at, "/Volumes/dav");
    assert_eq!(m.open, cmd("open", &["/Volumes/dav"], None));
    assert_eq!(
        m.unmount,
        cmd("diskutil", &["unmount", "/Volumes/dav"], None)
    );
}

const ERROR_67: &str =
    "net failed: System error 67 has occurred.\r\n\r\nThe network name cannot be found.";

fn failing(said: &'static str) -> Runner {
    Arc::new(move |_: &Command| Err(said.to_owned()))
}

#[test]
fn windows_refusing_a_plain_http_drive_is_told_apart() {
    assert_eq!(
        mount(
            Os::Windows,
            "http://127.0.0.1:7878",
            &LOGIN,
            &failing(ERROR_67)
        ),
        Err(MountError::PlainHttpOnWindows)
    );
}

#[test]
fn other_mount_failures_say_what_the_os_said() {
    for (os, url) in [
        (Os::Windows, "https://drive.example"),
        (Os::Linux, "http://127.0.0.1:7878"),
    ] {
        assert_eq!(
            mount(os, url, &LOGIN, &failing(ERROR_67)),
            Err(MountError::Failed(ERROR_67.to_owned()))
        );
    }
    assert_eq!(
        mount(
            Os::Windows,
            "http://127.0.0.1:7878",
            &LOGIN,
            &failing("net failed: System error 85 has occurred.")
        ),
        Err(MountError::Failed(
            "net failed: System error 85 has occurred.".to_owned()
        ))
    );
}

#[test]
fn a_name_with_spaces_or_accents_is_spelled_out_in_the_location_and_given_as_is_to_windows() {
    let login = DavLogin {
        user: "Ané Lê",
        app_password: APP_PASSWORD,
    };

    assert_eq!(
        mount_command(Os::Linux, "http://localhost:7070", &login).args[1],
        "dav://An%C3%A9%20L%C3%AA@localhost:7070/dav/"
    );
    assert_eq!(
        mounted(Os::Linux, "http://localhost:7070", login.user, "").at,
        "dav://An%C3%A9%20L%C3%AA@localhost:7070/dav/"
    );
    assert!(
        mount_command(Os::Windows, "https://drive.example", &login)
            .args
            .contains(&"/user:Ané Lê".to_owned())
    );
}
