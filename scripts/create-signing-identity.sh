#!/bin/sh
# Creates a self-signed certificate, so macOS keeps an app's permissions across builds.
# It lives in its own keychain, outside the repository and the login keychain.
# Any program running as this user can sign with it, and so reuse the permissions
# granted to these test apps. Use it for local development only.
# To remove it: security delete-keychain "$keychain", then delete "$dir".
set -eu
umask 077
dir="$HOME/.local/share/extendisplay"
keychain="$dir/extendisplay-dev.keychain-db"
[ ! -e "$keychain" ] || { echo "already exists: $keychain"; exit 0; }
mkdir -p "$dir"
/usr/bin/openssl rand -hex 24 > "$dir/keychain-password"
password=$(cat "$dir/keychain-password")
work=$(mktemp -d)
finished=
cleanup() {
    rm -rf "$work"
    # A half-made keychain would look like a finished setup on the next run.
    if [ -z "$finished" ]; then
        security delete-keychain "$keychain" 2>/dev/null || true
        rm -f "$dir/keychain-password"
    fi
}
trap cleanup EXIT

cat > "$work/config" <<'CONFIG'
[req]
distinguished_name = name
x509_extensions = extensions
prompt = no
[name]
CN = Extendisplay Local Signing
[extensions]
basicConstraints = critical,CA:false
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
CONFIG
# The private key goes through the pipe and is only stored encrypted.
/usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -config "$work/config" \
    -keyout /dev/stdout 2>/dev/null |
    /usr/bin/openssl pkcs12 -export -name "Extendisplay Local Signing" \
        -passout "file:$dir/keychain-password" -out "$work/identity.p12"

security create-keychain -p "$password" "$keychain"
security set-keychain-settings "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$work/identity.p12" -k "$keychain" -P "$password" -T /usr/bin/codesign >/dev/null
security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" >/dev/null
finished=yes
echo "created: $keychain"
