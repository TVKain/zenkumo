# Every file is stored as uniform encrypted Chunks on every Provider

All file content is split into fixed 8 MiB Chunks, encrypted client-side, and stored as opaque blobs, even on Providers like Google Drive that could hold whole files natively. This lets one file's Replicas span any mix of Providers and lets small accounts (e.g. 2 GB Dropbox) contribute capacity, at the cost of files being unreadable through the Providers' own UIs. 8 MiB was chosen to fit under Discord's 10 MB free attachment limit with room for encryption overhead.
