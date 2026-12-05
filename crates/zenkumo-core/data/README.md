# common-passwords.txt

The common passwords of 12 characters or more that a new Password or
Passphrase may not be (#240), lowercased, one per line, sorted.

Built from [SecLists](https://github.com/danielmiessler/SecLists) (MIT
License, Copyright (c) 2018 Daniel Miessler):
`Passwords/Common-Credentials/xato-net-10-million-passwords-1000000.txt`
(its first 100,000) and `100k-most-used-passwords-NCSC.txt`, keeping
lines of 12 characters or more, ASCII only:

```sh
cat xato100k.txt ncsc.txt | tr -d '\r' | awk 'length($0)>=12' \
  | tr 'A-Z' 'a-z' | grep -v '[^ -~]' | LC_ALL=C sort -u
```
