#!/usr/bin/env python3
"""HTTP stub of the delivery script tests.

Usage: stub.py <directory>
Reads answers.json: {"<METHOD> <path without query>": [{"status": 200, "headers": {}, "body": ...}, ...]}. The answers
of a key are given in turn and the last one repeats; a request without a key gets 404. Writes the port to `port` and
appends `<method> <path>` per request to `requests`.
"""
import http.server
import json
import pathlib
import sys

directory = pathlib.Path(sys.argv[1])
answers = json.loads((directory / "answers.json").read_text())


class Handler(http.server.BaseHTTPRequestHandler):
    def answer(self):
        self.rfile.read(int(self.headers.get("Content-Length") or 0))
        with (directory / "requests").open("a") as log:
            log.write(f"{self.command} {self.path}\n")
        turns = answers.get(f"{self.command} {self.path.split('?')[0]}", [{"status": 404}])
        turn = turns.pop(0) if len(turns) > 1 else turns[0]
        body = turn.get("body", "")
        data = (body if isinstance(body, str) else json.dumps(body)).encode()
        self.send_response(turn["status"])
        for name, value in turn.get("headers", {}).items():
            self.send_header(name, value)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(data)

    do_GET = do_HEAD = do_POST = do_PUT = do_DELETE = answer

    def log_message(self, *_args):
        """Write nothing: the tests read the file `requests`, and a log on stderr would mix with the output of Bats."""


server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
partial = directory / "port.partial"
partial.write_text(str(server.server_port))
partial.rename(directory / "port")
server.serve_forever()
