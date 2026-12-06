# The desktop app is a Device, built on gpui-kit

The desktop app is one more Device: it reaches one Zenkumo Instance with a Device Token through the same API as the CLI, and the Instance keeps the Master Key (ADR 0007). We rejected embedding the core so that the app is the Instance itself: it would give the desktop a second way to hold the Master Key and write the Catalog, and a machine that serves the Instance already reaches it on this machine. Running an Instance from the app can come later on top of this.

The app is a control panel, not a file browser. Finder, Explorer and the Linux file managers already browse the Virtual Drive over WebDAV, so the app mounts it there with each OS's own WebDAV mount and spends its screens on what WebDAV cannot show: Storage Account health, Room and Reserve, Under-replicated files, Scrub, Repair, Drain, Devices, the Replication Factor and the Passphrase.

It is built on GPUI through gpui-kit, in Rust like the rest (ADR 0004), so it shares the API types and the client with the CLI rather than a second implementation in another language. gpui-kit pins an exact GPUI version, so the app moves with gpui-kit's releases rather than Zed's.

The app keeps the Device Token in the OS keychain, never in a file; where there is none it asks at each launch (amended by ADR 0017: a file only the user can read). It follows ADR 0011 the same way the CLI does: plain HTTP only on this machine, or with an explicit "allow plain HTTP" choice for a private network.

GPUI pulls in GPU and windowing libraries, so it lives in its own crate that neither the CLI nor the Instance depend on, with its own CI job.
