# Sourced by the CI scripts: makes a new Instance's Owner with the Setup Code
# it logs, as the desktop app does, signs the Owner in on more machines
# (ADR 0013), and makes the Owner App Passwords for WebDAV clients (#210).
# Needs curl.
#
#   secret=$(make_owner URL COMMAND...)   # COMMAND prints the Instance's log;
#                                         # the drive's Passphrase is
#                                         # $ZENKUMO_PASSPHRASE, and it unlocks
#                                         # itself if UNLOCK_ITSELF=true
#   secret=$(sign_in_as_owner URL MACHINE)
#   app=$(app_password URL SECRET NAME)   # then "$OWNER:$app" over WebDAV

OWNER=owner
OWNER_PASSWORD="correct horse battery"

# The "secret" of a JSON answer from /api/setup, /api/sign-in or
# /api/app-passwords.
_owner_secret() { sed -n 's/.*"secret":"\([0-9a-f]*\)".*/\1/p'; }

make_owner() {
  local url=$1 code= secret
  shift
  for _ in $(seq 100); do
    code=$("$@" 2>&1 | sed -n 's/.*Setup Code: \([A-Za-z0-9-]*\).*/\1/p' | tail -1)
    [ -n "$code" ] && break
    sleep 0.2
  done
  [ -n "$code" ] || { echo "no Setup Code in the Instance's log" >&2; return 1; }
  secret=$(curl -sS -X POST -H 'Content-Type: application/json' \
    -d "{\"code\":\"$code\",\"user\":\"$OWNER\",\"password\":\"$OWNER_PASSWORD\",\"machine\":\"laptop\",\"passphrase\":\"$ZENKUMO_PASSPHRASE\",\"unlock_itself\":${UNLOCK_ITSELF:-false}}" \
    "$url/api/setup" | _owner_secret)
  [ -n "$secret" ] || { echo "making the Owner with the Setup Code failed" >&2; return 1; }
  echo "$secret"
}

sign_in_as_owner() {
  local url=$1 machine=$2 secret
  secret=$(curl -sS -X POST -H 'Content-Type: application/json' \
    -d "{\"user\":\"$OWNER\",\"password\":\"$OWNER_PASSWORD\",\"machine\":\"$machine\"}" \
    "$url/api/sign-in" | _owner_secret)
  [ -n "$secret" ] || { echo "signing in as the Owner on $machine failed" >&2; return 1; }
  echo "$secret"
}

app_password() {
  local url=$1 secret=$2 name=$3 app
  app=$(curl -sS -X POST -H 'Content-Type: application/json' -H "Authorization: Bearer $secret" \
    -d "{\"name\":\"$name\"}" "$url/api/app-passwords" | _owner_secret)
  [ -n "$app" ] || { echo "making the Owner an App Password for $name failed" >&2; return 1; }
  echo "$app"
}
