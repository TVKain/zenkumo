# Desktop app accessibility

What a screen reader can read in the desktop app, and how to get around it from the keyboard (#137).

GPUI exposes the app to screen readers through AccessKit: UI Automation on Windows, NSAccessibility on macOS, and AT-SPI on Linux. Only the elements the app gives a role and a name are exposed.

## Checked in CI

`.github/scripts/desktop-a11y-test.sh` runs the app on Linux against a real Instance, with the AT-SPI bus that Orca reads. `desktop-a11y.py` signs in and unlocks, visits every page and runs a Scrub. It types and changes page with the keyboard, and presses buttons through the action a screen reader uses. It fails if any of these is missing:

- The window is named Zenkumo.
- Every button, field, list item and notice has a name.
- Each screen has a heading: "Sign in to your Instance", "The drive is locked", then the page's title.
- A wrong Password, a wrong Passphrase and the end of a Scrub are said.
- The sidebar says which page is shown.
- Each Storage Account and Sign-in is a list item named with what its row shows, including which Sign-in is this computer. Each row's buttons name it: "Edit home-disk", "More for home-disk", "Sign out phone…".
- The Replication Factor being set is said next to its − and + buttons.

Every screen as read is uploaded as `desktop-a11y-tree`.

## Keyboard

- Tab and Shift+Tab move between controls. Enter or Space presses the focused button.
- Ctrl+1 to Ctrl+6 (⌘1 to ⌘6 on macOS) open Files, Overview, Storage Accounts, Sign-ins, Users and Settings. The sidebar's items can't take focus (#156).
- Escape closes a dialog.

## Known gaps

- **A disabled button isn't said to be disabled.** GPUI 0.3.14 has no way to expose it, so "Apply" before a change, for example, is read as an ordinary button. It can't be focused, and pressing it does nothing.
- **Notices aren't announced when they appear** unless the screen reader is focused nearby. They are alerts, or statuses for something done, and how quickly each screen reader reads a new one differs.

## Hand check

To be filled in once, by hand: VoiceOver on macOS, Narrator on Windows, and Orca on Linux for what CI doesn't hear. Sign in, unlock, and go through each page with the screen reader running.

| | VoiceOver | Narrator | Orca |
|---|---|---|---|
| The window is announced as Zenkumo | | | |
| Sign in: each field is read with its label; a wrong Password is said | | | |
| Unlock: a wrong Passphrase, and having to wait, is said | | | |
| Ctrl+1 to Ctrl+6 (⌘ on macOS) change page, and the new page's heading is read | | | |
| Overview: health and each figure are read; Needs attention is said | | | |
| Run Scrub and Run Repair: the result is announced when done | | | |
| Storage Accounts: each row and its Edit and ⋯ buttons are read with the account's name | | | |
| Add Storage Account dialog: each field, its help text and its error are read | | | |
| Sign-ins: each Sign-in, and which one is this computer, is read; Sign out names the computer | | | |
| Users: each User and their Role is read, and which one is you; Reset Password and Remove name the User | | | |
| Settings: the Replication Factor and its − and + buttons are read | | | |
| Change Passphrase: each field and its error are read | | | |
| Open in Finder / Explorer / Files: success or the problem is said | | | |
| Focus is always visible | | | |
