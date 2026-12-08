#!/usr/bin/env python3
"""Stub service subgraph of the federated GraphQL end-to-end proof (issue #27, Story 4.2).

A Federation v2 subgraph with the standard library only. Its SDL is the file given on the command line
(config/federation/stub-subgraph.graphql): the entity `Project` keyed by `id`, whose `ownerRole` references IAM's
entity `Role` by its key `id`, and the root fields `Query.projects` and `Query.projectReport`. It answers from
canned data, shaped by the selection set of the request (fields, aliases, `__typename`, inline fragments and named
fragments; fields that share a response name are merged, as a subgraph and the router merge them):

  POST /graphql      a GraphQL request: `{ _service { sdl } }` returns the SDL file unchanged, `_entities` resolves
                     the `Project` representations by `id` (null for an unknown one) and `projects` lists the
                     canned projects; `projectReport` always fails: it resolves to null with the error
                     REPORT_ERROR (its message, its path and `extensions.code` REPORT_UNAVAILABLE), so that a test
                     compares the errors of the router and of the router bypass; every request on this path counts
                     as one call
  GET  /calls        200 {"calls": <n>}, the number of requests on POST /graphql since the start, so that a test
                     proves that the gateway refused a request before the router reached this subgraph
  PUT  /owner-role   204, sets the `ownerRole.id` of every canned project from the body {"id": "<role id>"}, so that
                     a test can point the projects at a role that IAM knows; not counted as a call
  GET  /health       200, the container health check

Usage: federation-stub.py [port] [sdl-file]   (defaults 8080 and config/federation/stub-subgraph.graphql)
"""
import json
import re
import signal
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MAX_BODY_BYTES = 1048576
MAX_ROLE_ID_LENGTH = 128
DEFAULT_OWNER_ROLE_ID = "00000000-0000-4000-8000-000000000001"
PROJECTS = (
    {"id": "project-1", "name": "Federated gateway"},
    {"id": "project-2", "name": "Merged OpenAPI document"},
)
# The error of the resolver of `Query.projectReport`, which always fails.
REPORT_ERROR = {"message": "The project report is unavailable.", "extensions": {"code": "REPORT_UNAVAILABLE"}}
# Ignored: white space, commas and comments. Kept (group 1): the spread, names, strings, numbers and punctuators.
TOKEN = re.compile(
    r"\s+|,|#[^\n]*|("
    r"\.\.\.|[_A-Za-z][_0-9A-Za-z]*|\"(?:[^\"\\]|\\.)*\"|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?|[!$()\[\]{}:=@|&]"
    r")"
)


class GraphQLError(Exception):
    """A request that the stub cannot execute; its message becomes the `errors` entry."""


class Parser:
    """A recursive-descent reader of the executable parts of a GraphQL document."""

    def __init__(self, source):
        self.tokens = []
        position = 0
        while position < len(source):
            match = TOKEN.match(source, position)
            if match is None:
                raise GraphQLError(f"Syntax error: unexpected character at offset {position}.")
            if match.group(1) is not None:
                self.tokens.append(match.group(1))
            position = match.end()
        self.index = 0

    def peek(self):
        return self.tokens[self.index] if self.index < len(self.tokens) else None

    def take(self, expected=None):
        token = self.peek()
        if token is None or (expected is not None and token != expected):
            raise GraphQLError(f"Syntax error: expected {expected or 'a token'}, found {token or 'the end'}.")
        self.index += 1
        return token

    def skip_balanced(self, opening, closing):
        depth = 0
        while True:
            token = self.take()
            if token == opening:
                depth += 1
            elif token == closing:
                depth -= 1
                if depth == 0:
                    return

    def skip_directives(self):
        while self.peek() == "@":
            self.take("@")
            self.take()
            if self.peek() == "(":
                self.skip_balanced("(", ")")

    def document(self):
        """Returns ([(operation type, name, selections)], {fragment name: (type condition, selections)})."""
        operations, fragments = [], {}
        while self.peek() is not None:
            token = self.peek()
            if token == "{":
                operations.append(("query", None, self.selection_set()))
            elif token == "fragment":
                self.take()
                name = self.take()
                self.take("on")
                condition = self.take()
                self.skip_directives()
                fragments[name] = (condition, self.selection_set())
            elif token in ("query", "mutation", "subscription"):
                self.take()
                name = self.take() if self.peek() not in ("(", "@", "{") else None
                if self.peek() == "(":
                    self.skip_balanced("(", ")")
                self.skip_directives()
                operations.append((token, name, self.selection_set()))
            else:
                raise GraphQLError(f"Syntax error: unexpected {token}.")
        return operations, fragments

    def selection_set(self):
        """Returns a list of ("field", key, name, selections) and ("fragment", condition, selections) entries."""
        self.take("{")
        selections = []
        while self.peek() != "}":
            if self.peek() == "...":
                selections.append(self.fragment())
            else:
                selections.append(self.field())
        self.take("}")
        return selections

    def fragment(self):
        self.take("...")
        if self.peek() == "on":
            self.take()
            condition = self.take()
            self.skip_directives()
            return ("fragment", condition, self.selection_set())
        if self.peek() in ("{", "@"):
            self.skip_directives()
            return ("fragment", None, self.selection_set())
        name = self.take()
        self.skip_directives()
        return ("spread", name, None)

    def field(self):
        key = name = self.take()
        if self.peek() == ":":
            self.take()
            name = self.take()
        if self.peek() == "(":
            self.skip_balanced("(", ")")
        self.skip_directives()
        selections = self.selection_set() if self.peek() == "{" else None
        return ("field", key, name, selections)


class Subgraph:
    """The canned data, the call counter and the executor."""

    def __init__(self, sdl):
        self.sdl = sdl
        self.lock = threading.Lock()
        self.calls = 0
        self.owner_role_id = DEFAULT_OWNER_ROLE_ID

    def count_call(self):
        with self.lock:
            self.calls += 1

    def call_count(self):
        with self.lock:
            return self.calls

    def set_owner_role(self, role_id):
        with self.lock:
            self.owner_role_id = role_id

    def projects(self):
        with self.lock:
            role_id = self.owner_role_id
        return [
            {"__typename": "Project", **project, "ownerRole": {"__typename": "Role", "id": role_id}}
            for project in PROJECTS
        ]

    def entities(self, representations):
        if not isinstance(representations, list):
            raise GraphQLError('Variable "$representations" must be a list of representations.')
        by_id = {project["id"]: project for project in self.projects()}
        resolved = []
        for representation in representations:
            if not isinstance(representation, dict):
                raise GraphQLError("A representation must be an object.")
            if representation.get("__typename") != "Project":
                raise GraphQLError(f'The stub resolves no entity of type "{representation.get("__typename")}".')
            resolved.append(by_id.get(representation.get("id")))
        return resolved

    def execute(self, payload):
        if not isinstance(payload, dict) or not isinstance(payload.get("query"), str):
            raise GraphQLError("The request must be a JSON object with a string member query.")
        variables = payload.get("variables") or {}
        if not isinstance(variables, dict):
            raise GraphQLError("The member variables must be an object.")
        operations, fragments = Parser(payload["query"]).document()
        operation_name = payload.get("operationName")
        chosen = [op for op in operations if operation_name is None or op[1] == operation_name]
        if len(chosen) != 1:
            raise GraphQLError("The document must name exactly one operation to run.")
        kind, _, selections = chosen[0]
        if kind != "query":
            raise GraphQLError(f"The stub subgraph has no {kind} type.")
        root = {
            "__typename": "Query",
            "projects": self.projects(),
            "projectReport": None,
            "_service": {"__typename": "_Service", "sdl": self.sdl},
        }
        if any(entry[0] == "field" and entry[2] == "_entities" for entry in selections):
            root["_entities"] = self.entities(variables.get("representations"))
        errors = [
            {**REPORT_ERROR, "path": [entry[1]]}
            for entry in selections
            if entry[0] == "field" and entry[2] == "projectReport"
        ]
        data = shape(root, "Query", selections, fragments, errors)
        return {"data": data, "errors": errors} if errors else {"data": data}


def collect(typename, selections, fragments, grouped):
    """Groups the fields of a selection set by response name, in the order of their first appearance, with the
    fragments whose type condition applies to `typename` expanded (CollectFields of the GraphQL specification).

    `grouped` maps a response name to (field name, [sub-selection sets]); fields that share a response name must
    select the same field and agree on having a selection set (FieldsInSetCanMerge), and their sub-selection sets
    are merged when the value is completed. The stub skips arguments, so it cannot compare them."""
    for entry in selections:
        if entry[0] == "field":
            _, key, name, children = entry
            if key not in grouped:
                grouped[key] = (name, [])
            elif grouped[key][0] != name:
                raise GraphQLError(
                    f'Fields "{key}" conflict because "{grouped[key][0]}" and "{name}" are different fields.'
                )
            sets = grouped[key][1]
            if sets and (sets[0] is None) != (children is None):
                raise GraphQLError(f'Fields "{key}" conflict because they have differing selection sets.')
            sets.append(children)
            continue
        if entry[0] == "spread":
            if entry[1] not in fragments:
                raise GraphQLError(f'Unknown fragment "{entry[1]}".')
            condition, children = fragments[entry[1]]
        else:
            _, condition, children = entry
        if condition is None or condition == typename:
            collect(typename, children, fragments, grouped)
    return grouped


def shape(value, typename, selections, fragments, errors):
    """Projects one object onto a selection set, merging the fields that share a response name."""
    out = {}
    for key, (name, sets) in collect(typename, selections, fragments, {}).items():
        if name == "__typename":
            out[key] = typename
        elif name not in value:
            errors.append({"message": f'Cannot query field "{name}" on type "{typename}".'})
            out[key] = None
        else:
            merged = None if sets[0] is None else [entry for children in sets for entry in children]
            out[key] = complete(value[name], merged, fragments, errors)
    return out


def complete(value, children, fragments, errors):
    if value is None or children is None:
        return value
    if isinstance(value, list):
        return [complete(item, children, fragments, errors) for item in value]
    return shape(value, value["__typename"], children, fragments, errors)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "federation-stub"
    subgraph = None

    def log_message(self, message_format, *args):
        sys.stderr.write(f"[federation-stub] {message_format % args}\n")

    def reply(self, status, document=None):
        body = b"" if document is None else json.dumps(document).encode("utf-8")
        self.send_response(status)
        if document is not None:
            self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def read_json(self):
        try:
            length = int(self.headers.get("Content-Length", "0") or "0")
        except ValueError:
            length = -1
        if length < 0 or length > MAX_BODY_BYTES:
            self.close_connection = True
            raise GraphQLError("The body must have a Content-Length of at most 1 MiB.")
        try:
            return json.loads(self.rfile.read(length) or b"null")
        except (UnicodeDecodeError, json.JSONDecodeError) as error:
            raise GraphQLError(f"The body is not JSON: {error}.") from error

    def route(self):
        return self.path.split("?", 1)[0]

    def do_GET(self):
        if self.route() == "/calls":
            self.reply(200, {"calls": self.subgraph.call_count()})
        elif self.route() == "/health":
            self.reply(200, {"status": "ok"})
        else:
            self.reply(404, {"error": "not found"})

    def do_POST(self):
        if self.route() != "/graphql":
            self.reply(404, {"error": "not found"})
            return
        self.subgraph.count_call()
        try:
            self.reply(200, self.subgraph.execute(self.read_json()))
        except GraphQLError as error:
            self.reply(400, {"errors": [{"message": str(error)}]})

    def do_PUT(self):
        if self.route() != "/owner-role":
            self.reply(404, {"error": "not found"})
            return
        try:
            body = self.read_json()
        except GraphQLError as error:
            self.reply(400, {"error": str(error)})
            return
        role_id = body.get("id") if isinstance(body, dict) else None
        if not isinstance(role_id, str) or not 0 < len(role_id) <= MAX_ROLE_ID_LENGTH:
            message = f"The body must be an object whose id is a string of 1 to {MAX_ROLE_ID_LENGTH} characters."
            self.reply(400, {"error": message})
            return
        self.subgraph.set_owner_role(role_id)
        self.reply(204)


def main(argv):
    port = int(argv[1]) if len(argv) > 1 else 8080
    sdl_path = argv[2] if len(argv) > 2 else "config/federation/stub-subgraph.graphql"
    with open(sdl_path, encoding="utf-8") as sdl_file:
        Handler.subgraph = Subgraph(sdl_file.read())
    server = ThreadingHTTPServer(("0.0.0.0", port), Handler)
    server.daemon_threads = True
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
    sys.stderr.write(f"[federation-stub] listening on {port} with the SDL {sdl_path}\n")
    try:
        server.serve_forever()
    finally:
        server.server_close()


if __name__ == "__main__":
    main(sys.argv)
