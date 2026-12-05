#!/usr/bin/env python3
"""A throwaway upload server for the custom uploader integration tests
(src-tauri/src/storage/http/live_tests.rs; the Mac repo's
docs/custom-uploaders.md, "Testing"), standard library only. Otherwise the same
file as the Mac repo's scripts/custom-uploader-server.py.

  POST /upload   multipart, needs "Authorization: Bearer <token>"; the file
                 in the "file" field. Answers JSON with the link, a thumbnail
                 link, a deletion link and the other form fields it got.
  PUT  /raw/<n>  the raw body; answers the link as plain text.
  POST /xml      multipart; answers XML.
  POST /header   multipart; answers 201 with the link in a Location header.
  POST /fail     answers 400 with {"error": "..."}.
  POST /redirect answers 302 to /upload.
  GET  /f/<id>   the file.
  GET or DELETE /d/<id>?k=<secret>  deletes it (404 for a wrong secret).

Usage: custom-uploader-server.py <port> <token> <folder>
"""
import email.parser
import email.policy
import json
import os
import secrets
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

PORT = int(sys.argv[1])
TOKEN = sys.argv[2]
FOLDER = sys.argv[3]
BASE = f"http://127.0.0.1:{PORT}"
KEYS = {}


def parse_multipart(content_type, body):
    message = email.parser.BytesParser(policy=email.policy.HTTP).parsebytes(
        b"Content-Type: " + content_type.encode() + b"\r\n\r\n" + body
    )
    fields, files = {}, {}
    for part in message.iter_parts():
        name = part.get_param("name", header="content-disposition")
        filename = part.get_filename()
        payload = part.get_payload(decode=True) or b""
        if filename is not None:
            files[name] = (filename, part.get_content_type(), payload)
        else:
            fields[name] = payload.decode()
    return fields, files


def store(filename, data):
    ident = secrets.token_hex(4)
    ext = os.path.splitext(filename)[1]
    with open(os.path.join(FOLDER, ident + ext), "wb") as f:
        f.write(data)
    KEYS[ident + ext] = secrets.token_hex(8)
    return ident + ext


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, status, body=b"", content_type="application/json", headers=None):
        if isinstance(body, (dict, list)):
            body = json.dumps(body).encode()
        elif isinstance(body, str):
            body = body.encode()
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        for name, value in (headers or {}).items():
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(body)

    def body(self):
        length = int(self.headers.get("Content-Length") or 0)
        return self.rfile.read(length)

    def links(self, name):
        return f"{BASE}/f/{name}", f"{BASE}/d/{name}?k={KEYS[name]}"

    def do_POST(self):
        path = urlparse(self.path).path
        if path == "/fail":
            self.body()
            return self.reply(400, {"error": "quota exceeded"})
        if path == "/redirect":
            self.body()
            return self.reply(302, "", headers={"Location": f"{BASE}/upload"})
        if path not in ("/upload", "/xml", "/header"):
            return self.reply(404, {"error": "no such endpoint"})
        if self.headers.get("Authorization") != f"Bearer {TOKEN}":
            self.body()
            return self.reply(401, {"error": "bad token"})
        fields, files = parse_multipart(self.headers.get("Content-Type", ""), self.body())
        if "file" not in files:
            return self.reply(400, {"error": "no file field"})
        filename, mime, data = files["file"]
        name = store(filename, data)
        link, deletion = self.links(name)
        if path == "/xml":
            return self.reply(200, f"<rsp><image><url>{link}</url><delete>{deletion}</delete></image></rsp>", "text/xml")
        if path == "/header":
            return self.reply(201, "", headers={"Location": link, "X-Delete": deletion})
        query = parse_qs(urlparse(self.path).query)
        self.reply(200, {
            "data": {"url": link, "thumb": link + "?thumb=1", "size": len(data), "mime": mime, "filename": filename},
            "delete": deletion,
            "fields": fields,
            "query": {k: v[0] for k, v in query.items()},
        })

    def do_PUT(self):
        path = urlparse(self.path).path
        if not path.startswith("/raw/"):
            return self.reply(404, {"error": "no such endpoint"})
        if self.headers.get("Authorization") != f"Bearer {TOKEN}":
            self.body()
            return self.reply(401, {"error": "bad token"})
        name = store(path[len("/raw/"):], self.body())
        link, _ = self.links(name)
        self.reply(200, link + "\n", "text/plain")

    def delete_file(self):
        parsed = urlparse(self.path)
        name = parsed.path[len("/d/"):]
        key = parse_qs(parsed.query).get("k", [""])[0]
        if KEYS.get(name) != key:
            return self.reply(404, {"error": "not found"})
        os.remove(os.path.join(FOLDER, name))
        del KEYS[name]
        self.reply(200, {"deleted": True})

    def do_DELETE(self):
        if self.path.startswith("/d/"):
            return self.delete_file()
        self.reply(404, {"error": "no such endpoint"})

    def do_HEAD(self):
        self.do_GET(head=True)

    def do_GET(self, head=False):
        path = urlparse(self.path).path
        if path == "/health":
            return self.reply(200, {"ok": True})
        if path.startswith("/d/"):
            return self.delete_file()
        if path.startswith("/f/"):
            file = os.path.join(FOLDER, os.path.basename(path))
            if not os.path.exists(file):
                return self.reply(404, {"error": "not found"})
            with open(file, "rb") as f:
                data = f.read()
            self.send_response(200)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            if not head:
                self.wfile.write(data)
            return
        self.reply(404, {"error": "no such endpoint"})


ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
