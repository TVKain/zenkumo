# The Owner's first sign-in creates the drive, and the Instance may unlock itself

A new Zenkumo Instance starts with no Virtual Drive and no Users. The Owner's first sign-in, with the Setup Code, chooses their name and Password and also the Passphrase, and that creates the drive. So setting up an Instance asks for no secrets in a terminal, and every secret is typed once, in one form. `zenkumo init` stays for using Zenkumo on one machine with no service.

The Owner may choose to have the Instance unlock itself: a checkbox on that first form, and later in Settings, that is off by default. When ticked, the Instance keeps the Passphrase in a file in its own folder that only it can read, and unlocks at startup. This amends ADR 0007: the Instance still starts locked unless the Owner opts in, and the warning beside the checkbox says that anyone who takes the box then has every file. It replaces the `--passphrase-file` flag, which hid the same choice from the people who most wanted it.

The Passphrase follows the Password's rules, plus a confirmation field because it can't be recovered: at least 12 characters, and not a common or repeated password. This amends ADR 0013's "no other rules" with the common-password check only. There are still no rules about character types. The Instance enforces the rules, and the desktop app runs the same check as you type.

## Considered Options

- **Encryption chosen per folder.** Rejected. Chunks are 8 MiB pieces either way (ADR 0001), so a plain file still can't be opened in a Provider's own app. Leaving a folder plain gains no speed worth having and lets anyone who gets into one Storage Account rebuild it. What people disliked was typing the Passphrase after every restart, and unlocking automatically fixes that. Catalog Snapshots hold every Storage Account's login, so they are always encrypted.
- **Unlocking automatically by default.** Rejected, so that a box stolen while powered off still reveals nothing unless the Owner decided otherwise.
