# Chunks on Google Drive live in the hidden appDataFolder

Storage Accounts are often personal accounts the user also browses, so Chunks on Google Drive go in the app-private appDataFolder rather than a visible folder, making accidental deletion impossible from the Drive UI. The trade-off is that the user cannot see or clean up Zenkumo's data from Drive itself; Zenkumo is the only way to manage it. The space still counts against the account's quota, which is why Room is re-read live and a Reserve is held back for the user.

Dropbox and Mega offer no hidden equivalent: Dropbox's app-folder permission creates a user-visible `/Apps/<app>/` folder, and we found no app-scoped or hidden storage for Mega. On those Providers Chunks live in a visible folder, and accidental deletion is caught by Scrub and fixed by Repair.
