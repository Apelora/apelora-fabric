#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""A read-only container registry that wants a user name and a password, for the disposable test
cluster. It serves two builds of a small public image as `acme/private:1` and `acme/private:2`,
over TLS with a certificate authority made for the run. Started by private-registry.sh.

    REGISTRY_USER=… REGISTRY_PASSWORD=… private-registry.py <directory> <port> <host name>

REGISTRY_DELAY=<seconds> makes the first download of each layer wait: a slow registry.
"""

import base64
import hashlib
import hmac
import http.server
import json
import os
import platform
import ssl
import subprocess
import sys
import time
import urllib.request

SOURCE = "library/nginx"
TAGS = {"1": "1.28-alpine", "2": "1.29-alpine"}
INDEX = "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json"
MANIFEST = "application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json"

directory, port, host = sys.argv[1], int(sys.argv[2]), sys.argv[3]
delay, waited = int(os.environ.get("REGISTRY_DELAY") or 0), set()


def at(name: str) -> str:
    return os.path.join(directory, name)


def certificates() -> None:
    def openssl(*args: str) -> None:
        subprocess.run(["openssl", *args], check=True, capture_output=True)

    def write(name: str, text: str) -> str:
        with open(at(name), "w", encoding="utf-8") as f:
            f.write(text)
        return at(name)

    key = ("-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-pkeyopt", "ec_param_enc:named_curve", "-nodes")
    ca = write("ca.cnf", "[req]\ndistinguished_name=dn\nx509_extensions=ca\nprompt=no\n[dn]\nCN=Apelora lab registry\n"
               "[ca]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\n")
    leaf = write("leaf.cnf", f"subjectAltName=DNS:{host}\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n")
    openssl("req", "-x509", "-sha256", *key, "-days", "2", "-config", ca, "-keyout", at("ca.key"), "-out", at("ca.pem"))
    openssl("req", "-new", *key, "-config", ca, "-subj", "/CN=registry", "-keyout", at("leaf.key"), "-out", at("leaf.csr"))
    openssl("x509", "-req", "-sha256", "-in", at("leaf.csr"), "-CA", at("ca.pem"), "-CAkey", at("ca.key"),
            "-set_serial", "2", "-days", "2", "-extfile", leaf, "-out", at("leaf.pem"))


class SameHostOnly(urllib.request.HTTPRedirectHandler):
    """The source hands its files over from another host, which must not get the token."""

    def redirect_request(self, req, *args):
        new = super().redirect_request(req, *args)
        if new is not None:
            new.unredirected_hdrs.pop("Authorization", None)
        return new


def images() -> dict[str, tuple[str, bytes]]:
    ask = f"https://auth.docker.io/token?service=registry.docker.io&scope=repository:{SOURCE}:pull"
    with urllib.request.urlopen(ask) as answer:
        token = json.load(answer)["token"]
    opener = urllib.request.build_opener(SameHostOnly)

    def fetch(path: str, accept: str) -> tuple[str, bytes]:
        r = urllib.request.Request(f"https://registry-1.docker.io/v2/{SOURCE}/{path}", headers={"Accept": accept})
        r.add_unredirected_header("Authorization", f"Bearer {token}")
        with opener.open(r) as answer:
            return answer.headers.get("Content-Type", "application/octet-stream"), answer.read()

    processor = "arm64" if platform.machine() in ("arm64", "aarch64") else "amd64"
    files: dict[str, tuple[str, bytes]] = {}
    for tag, source in TAGS.items():
        index = json.loads(fetch(f"manifests/{source}", INDEX)[1])
        one = next(m["digest"] for m in index["manifests"]
                   if m["platform"]["os"] == "linux" and m["platform"]["architecture"] == processor)
        kind, body = fetch(f"manifests/{one}", MANIFEST)
        for name in (tag, "sha256:" + hashlib.sha256(body).hexdigest()):
            files[f"/v2/acme/private/manifests/{name}"] = (kind, body)
        manifest = json.loads(body)
        for part in [manifest["config"], *manifest["layers"]]:
            path = f"/v2/acme/private/blobs/{part['digest']}"
            if path not in files:
                files[path] = ("application/octet-stream", fetch(f"blobs/{part['digest']}", "*/*")[1])
    return files


certificates()
FILES = images()
LAYERS = {f"/v2/acme/private/blobs/{layer['digest']}" for path, (_, body) in FILES.items()
          if "/manifests/" in path for layer in json.loads(body)["layers"]}
ACCOUNT = "Basic " + base64.b64encode(f"{os.environ['REGISTRY_USER']}:{os.environ['REGISTRY_PASSWORD']}".encode()).decode()


class Registry(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def answer(self, with_body: bool) -> None:
        signed_in = hmac.compare_digest((self.headers.get("Authorization") or "").encode(), ACCOUNT.encode())
        if not signed_in:
            status, (kind, body) = 401, ("application/json", b"{}")
        elif self.path == "/v2/":
            status, (kind, body) = 200, ("application/json", b"{}")
        else:
            status, (kind, body) = (200, FILES[self.path]) if self.path in FILES else (404, ("application/json", b"{}"))
        if delay and with_body and status == 200 and self.path in LAYERS - waited:
            waited.add(self.path)
            time.sleep(delay)
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        if status == 401:
            self.send_header("WWW-Authenticate", 'Basic realm="lab"')
        self.end_headers()
        # Never the header itself.
        print(self.command, self.path[:60], status, "signed in" if signed_in else "not signed in", flush=True)
        if with_body:
            self.wfile.write(body)

    def do_GET(self) -> None:
        self.answer(True)

    def do_HEAD(self) -> None:
        self.answer(False)

    def log_message(self, *args) -> None:
        pass


server = http.server.ThreadingHTTPServer(("0.0.0.0", port), Registry)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(at("leaf.pem"), at("leaf.key"))
server.socket = context.wrap_socket(server.socket, server_side=True)
print("ready", flush=True)
server.serve_forever()
