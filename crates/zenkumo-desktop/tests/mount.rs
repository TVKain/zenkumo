//! The commands that mount the Virtual Drive with each OS's own WebDAV
//! client, open it, and unmount it.

use zenkumo_desktop::mount::{Command, Os, mount_command, mounted};

const TOKEN: &str = "abc123";

fn cmd(program: &str, args: &[&str], stdin: Option<&str>) -> Command {
    Command {
        program: program.to_owned(),
        args: args.iter().map(|&a| a.to_owned()).collect(),
        stdin: stdin.map(str::to_owned),
    }
}

#[test]
fn windows_maps_a_free_drive_letter_with_the_device_token() {
    assert_eq!(
        mount_command(Os::Windows, "https://drive.example:8443", TOKEN),
        cmd(
            "net",
            &[
                "use",
                "*",
                "https://drive.example:8443/dav/",
                TOKEN,
                "/user:zenkumo",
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
        "Drive Z: is now connected to https://drive.example/dav/.\r\n\r\nThe command completed successfully.\r\n",
    );
    assert_eq!(m.at, "Z:");
    assert_eq!(m.open, cmd("explorer", &["Z:\\"], None));
    assert_eq!(m.unmount, cmd("net", &["use", "Z:", "/delete", "/y"], None));
}

#[test]
fn linux_mounts_with_gio_giving_the_token_on_stdin_not_in_the_arguments() {
    let https = mount_command(Os::Linux, "https://drive.example/zk/", TOKEN);
    assert_eq!(
        https,
        cmd(
            "gio",
            &["mount", "davs://zenkumo@drive.example/zk/dav/"],
            Some("abc123\n")
        )
    );
    assert!(!https.args.iter().any(|a| a.contains(TOKEN)));
    assert_eq!(
        mount_command(Os::Linux, "http://localhost:7070", TOKEN).args[1],
        "dav://zenkumo@localhost:7070/dav/"
    );
}

#[test]
fn linux_opens_and_unmounts_the_same_location() {
    let m = mounted(Os::Linux, "http://localhost:7070", "");
    assert_eq!(m.at, "dav://zenkumo@localhost:7070/dav/");
    assert_eq!(
        m.open,
        cmd("gio", &["open", "dav://zenkumo@localhost:7070/dav/"], None)
    );
    assert_eq!(
        m.unmount,
        cmd(
            "gio",
            &["mount", "-u", "dav://zenkumo@localhost:7070/dav/"],
            None
        )
    );
}

#[test]
fn macos_asks_finder_to_connect_and_leaves_the_token_out() {
    let c = mount_command(Os::MacOs, "https://drive.example", TOKEN);
    assert_eq!(
        c,
        cmd(
            "osascript",
            &["-e", "mount volume \"https://zenkumo@drive.example/dav/\""],
            None,
        )
    );
}

#[test]
fn macos_opens_and_unmounts_the_volume_finder_made() {
    let m = mounted(Os::MacOs, "https://drive.example", "file dav:\n");
    assert_eq!(m.at, "/Volumes/dav");
    assert_eq!(m.open, cmd("open", &["/Volumes/dav"], None));
    assert_eq!(
        m.unmount,
        cmd("diskutil", &["unmount", "/Volumes/dav"], None)
    );
}
