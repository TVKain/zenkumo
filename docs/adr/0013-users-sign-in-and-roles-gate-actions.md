# Users sign in, and Roles gate actions

A Zenkumo Instance has Users, who sign in with a name and Password from any machine, instead of Devices that are each set up first. Signing in gives that machine a Sign-in, its own revocable secret, so a lost phone is still shut out on its own, as a Device Token was. The desktop app and CLI keep the Sign-in's secret in the OS keychain, never the Password. This amends ADR 0007, 0011 and 0012 wherever they say Device and Device Token.

Every User reaches the same one Virtual Drive under the one Master Key (ADR 0007): a Role sets what a User may do, not which files they own. We rejected private per-User files for now, because each User would need their own keys and the Instance's single Master Key would no longer fit. Real tenants, each with their own drive, would be a later decision built on Users.

The Roles today are Owner and Admin. The Owner is the first User, made with the Setup Code, and no Admin can remove, demote or change them; only the Owner can hand ownership on. We chose a fixed Owner over "never fewer than one Admin" so that someone always holds the Instance when Admins disagree or one is compromised. The cost is that a leaked Owner Password can't be shut out by an Admin, only on the box, where `zenkumo user reset-password` resets any User's Password and signs out their Sign-ins. As in ADR 0007, the box is the root of trust.

File managers reach the drive over WebDAV with an App Password, never the User's Password. They send their secret with every request, so checking a properly hashed Password each time would be too slow, and on a private network with plain HTTP (ADR 0011) a reused Password would cross the wire on every request. An App Password reaches files only, never administration, even when its User is an Admin.

The Password and the Passphrase stay separate secrets. The Password says who a User is; the Passphrase still unlocks the Master Key, and unlocking also needs the Admin Role. A box stolen powered off still reveals nothing.

Passwords need at least 12 characters and no other rules, are hashed with Argon2, and wrong ones are slowed as wrong Passphrases are. Sign-ins don't expire for now; each shows when it was last used.
