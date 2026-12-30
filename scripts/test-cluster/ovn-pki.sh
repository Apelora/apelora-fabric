# shellcheck shell=bash
# SPDX-License-Identifier: AGPL-3.0-only
# The lab's OVN certificates, for ovn-ha.sh and ovn-renew.sh (sourced; needs $DIR, $PKI and eth0).

# issue <file name> <common name> <subject alternative names>
issue() {
  local name=$1 cn=$2 san=$3
  local key="$PKI/$name.key" crt="$PKI/$name.crt"
  # Debian OpenSSL 3 refuses SHA-1 signatures (ca md too weak). macOS LibreSSL's
  # `openssl x509 -req` defaults to SHA-1 unless -sha256 is set.
  if [ -s "$key" ] && [ -s "$crt" ] && openssl x509 -in "$crt" -noout -text | grep -c 'sha256\|SHA256' >/dev/null; then
    return 0
  fi
  rm -f "$key" "$crt"
  openssl ecparam -name secp384r1 -genkey -noout | openssl pkcs8 -topk8 -nocrypt -out "$key"
  openssl req -new -key "$key" -subj "/CN=$cn" -out "$PKI/$name.csr"
  openssl x509 -req -sha256 -in "$PKI/$name.csr" -CA "$PKI/ca.crt" -CAkey "$PKI/ca.key" -CAcreateserial \
    -days 90 -out "$crt" -extfile <(printf 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth,clientAuth\nsubjectAltName=%s\n' "$san")
  rm -f "$PKI/$name.csr"
}

# issue_all <vm>...: the authority, one certificate per server and Incus's own, where missing.
# Servers without a database still run ovn-controller and need a client certificate.
issue_all() {
  local v ip
  mkdir -p "$PKI"
  chmod 700 "$DIR" "$PKI"
  if [ ! -s "$PKI/ca.key" ]; then
    # Each authority has a name of its own. While two are trusted, OpenSSL finds the issuer by its
    # name: with one name for both it takes the wrong one and refuses the certificate.
    openssl ecparam -name secp384r1 -genkey -noout | openssl pkcs8 -topk8 -nocrypt -out "$PKI/ca.key"
    openssl req -new -x509 -key "$PKI/ca.key" -subj "/CN=Apelora lab OVN CA $(date +%Y%m%d%H%M%S)" -days 90 -out "$PKI/ca.crt" \
      -config <(printf '[req]\ndistinguished_name=dn\nx509_extensions=v3\n[dn]\n[v3]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\n')
  fi
  for v in "$@"; do
    ip=$(eth0 "$v")
    [ -n "$ip" ] || { echo "$v has no address on eth0" >&2; return 1; }
    issue "$v" "$v" "IP:$ip,DNS:$v"
  done
  issue incus incus-ovn "DNS:incus"
}
