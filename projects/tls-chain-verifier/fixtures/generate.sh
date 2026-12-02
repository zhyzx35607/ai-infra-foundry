#!/bin/sh
set -eu
cd "$(dirname "$0")"
umask 077
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
openssl genrsa -out "$tmp/root.key" 2048 >/dev/null 2>&1
openssl req -x509 -new -key "$tmp/root.key" -sha256 -days 3650 -subj '/CN=Verifier Test Root' -addext 'basicConstraints=critical,CA:TRUE' -addext 'keyUsage=critical,keyCertSign,cRLSign' -out root.crt
openssl genrsa -out "$tmp/leaf.key" 2048 >/dev/null 2>&1
openssl req -new -key "$tmp/leaf.key" -subj '/CN=service.example' -out "$tmp/leaf.csr"
printf '%s\n' 'basicConstraints=critical,CA:FALSE' 'keyUsage=critical,digitalSignature,keyEncipherment' 'extendedKeyUsage=serverAuth' 'subjectAltName=DNS:service.example' > "$tmp/leaf.ext"
openssl x509 -req -in "$tmp/leaf.csr" -CA root.crt -CAkey "$tmp/root.key" -CAcreateserial -days 3000 -sha256 -extfile "$tmp/leaf.ext" -out leaf.crt >/dev/null 2>&1
openssl x509 -req -in "$tmp/leaf.csr" -CA root.crt -CAkey "$tmp/root.key" -CAcreateserial -days 1 -sha256 -extfile "$tmp/leaf.ext" -out expired.crt >/dev/null 2>&1
openssl genrsa -out "$tmp/bad.key" 2048 >/dev/null 2>&1
openssl req -new -key "$tmp/bad.key" -subj '/CN=Not a CA' -out "$tmp/bad.csr"
printf '%s\n' 'basicConstraints=critical,CA:FALSE' 'keyUsage=critical,digitalSignature' > "$tmp/bad.ext"
openssl x509 -req -in "$tmp/bad.csr" -CA root.crt -CAkey "$tmp/root.key" -CAcreateserial -days 3000 -sha256 -extfile "$tmp/bad.ext" -out bad-issuer.crt >/dev/null 2>&1
openssl x509 -req -in "$tmp/leaf.csr" -CA bad-issuer.crt -CAkey "$tmp/bad.key" -CAcreateserial -days 3000 -sha256 -extfile "$tmp/leaf.ext" -out bad-constraints.crt >/dev/null 2>&1
rm -f ./*.srl
