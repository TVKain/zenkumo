# The desktop app

Sign in with the Instance's address, your name and your Password. See [Signing in](signing-in.md). If the Instance is locked, the app asks for the Passphrase to unlock it.

## Its pages

Each page has a key: Ctrl+1 to Ctrl+6, or ⌘1 to ⌘6 on macOS.

1. **Files:** browse the Virtual Drive. Upload files or a folder, download, make a New folder, rename, Move to…, and Delete. The Transfers panel shows each upload and download as it goes, and you can cancel one.
2. **Overview:** the drive's health, how many files are Under-replicated, the last Scrub, and the Room left. Run Scrub and Run Repair from here. See [Upkeep](upkeep.md).
3. **Storage Accounts:** each one, with its state and how much it holds. Add, Edit, or Drain and remove. See [Storage Accounts](storage-accounts.md).
4. **Sign-ins:** the computers you are signed in on, and your App Passwords. Sign out or revoke any of them.
5. **Users:** each User and their Role. Add a User, reset a Password, or remove a User. See [Users](../operation/users.md).
6. **Settings:** the Replication Factor, your Password, the Passphrase, the theme, and Start at login.

## Several Instances

The app can stay signed in to more than one Instance. "Add an Instance" at the foot of the sidebar signs in to another; each Instance signed in to is listed there, and clicking one switches to it. Its pages and drive stay with it, and the Transfers panel shows every Instance's transfers. Signing out of one keeps the others. The app opens on the Instance shown last.

## Opening the drive in your file manager

The toolbar's "Open in Finder", "Open in Explorer" or "Open in Files" mounts the drive with your computer's own file manager. The app makes an App Password for it the first time. Unmount it from the same place. See [WebDAV clients](webdav-clients.md).

## The tray and notifications

Closing the window leaves the app in the tray, which shows how the Instance is doing, or each one when there are several. Its menu opens any of them, or any one's drive. Quit from the tray's menu. Settings → Start at login starts the app in the tray when you log in.

The app notifies you when:

- a Storage Account becomes Unavailable;
- the Instance can't be reached for over a minute;
- a Scrub finds problems.

On GNOME, the tray needs the AppIndicator extension. Without a tray, closing the window quits the app.

For keyboard and screen reader use, see [Accessibility](desktop-accessibility.md).
