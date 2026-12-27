#!/usr/bin/env python3
"""Stub streaming upstream of the gateway smoke load tests (Story 16.6).

It serves what tests/Load/scripts/gateway-proxy.js asserts, with the standard library only, over HTTP/1.1
(the protocol of the seeded upstream settings, which a WebSocket upgrade needs):

  GET  /v1/items       200 JSON, the proxied REST route
  POST /graphql        200 JSON, the proxied GraphQL route
  GET  /public/status  200 JSON, the anonymous route
  GET  /v1/limited     200 JSON, the rate-limited route
  GET  /health         200, the container health check
  GET  /stream/ws      101 and then an echo of every frame; it never closes on its own, so that the gateway closes
                       an idle socket with 1001 (STREAM_IDLE_TIMEOUT)
  GET  /stream/sse     200 text/event-stream with one event and then silence, so that the gateway ends an idle
                       stream (STREAM_IDLE_TIMEOUT) and the client reconnects
  GET  /stream/heartbeat  the same event and then a comment every STUB_HEARTBEAT_SECONDS (default 45), as an upstream
                       behind Cloudflare must send it, which ends a response after 100 silent seconds (ADR 0035)

Usage: gateway-load-stub.py [port]   (default 8080)
"""
import asyncio
import base64
import hashlib
import json
import os
import signal
import sys

WS_GUID = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
MAX_HEADER_BYTES = 16384
MAX_BODY_BYTES = 1048576
JSON_ROUTES = {
    ("GET", "/v1/items"): {"items": [{"id": 1, "name": "load"}]},
    ("POST", "/graphql"): {"data": {"items": ["load"]}},
    ("GET", "/public/status"): {"status": "ok"},
    ("GET", "/v1/limited"): {"limited": False},
    ("GET", "/health"): {"status": "ok"},
}


async def read_request(reader):
    """Returns (method, path, headers, body) or None when the peer closed or sent garbage."""
    try:
        head = await reader.readuntil(b"\r\n\r\n")
    except (asyncio.IncompleteReadError, asyncio.LimitOverrunError, ConnectionError):
        return None
    if len(head) > MAX_HEADER_BYTES:
        return None
    lines = head.decode("latin-1").split("\r\n")
    parts = lines[0].split(" ")
    if len(parts) != 3:
        return None
    headers = {}
    for line in lines[1:]:
        if ":" in line:
            name, _, value = line.partition(":")
            headers[name.strip().lower()] = value.strip()
    length = int(headers.get("content-length", "0") or "0")
    if length < 0 or length > MAX_BODY_BYTES:
        return None
    body = await reader.readexactly(length) if length else b""
    return parts[0], parts[1].split("?", 1)[0], headers, body


def response(status, reason, body=b"", content_type="application/json", extra=()):
    head = [f"HTTP/1.1 {status} {reason}", f"Content-Type: {content_type}", f"Content-Length: {len(body)}"]
    head.extend(extra)
    return ("\r\n".join(head) + "\r\n\r\n").encode("latin-1") + body


def frame(opcode, payload=b""):
    """A server frame (unmasked) of at most 65535 payload bytes."""
    size = len(payload)
    if size < 126:
        head = bytes([0x80 | opcode, size])
    else:
        head = bytes([0x80 | opcode, 126]) + size.to_bytes(2, "big")
    return head + payload


async def read_frame(reader):
    """Returns (opcode, payload); raises on a closed connection."""
    first, second = await reader.readexactly(2)
    opcode = first & 0x0F
    size = second & 0x7F
    if size == 126:
        size = int.from_bytes(await reader.readexactly(2), "big")
    elif size == 127:
        size = int.from_bytes(await reader.readexactly(8), "big")
    if size > 65535:
        raise ConnectionError("frame too large")
    mask = await reader.readexactly(4) if second & 0x80 else b""
    payload = await reader.readexactly(size)
    if mask:
        payload = bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
    return opcode, payload


async def websocket(reader, writer, headers):
    key = headers.get("sec-websocket-key", "").encode("ascii", "ignore")
    accept = base64.b64encode(hashlib.sha1(key + WS_GUID).digest()).decode("ascii")
    writer.write(
        (
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Accept: {accept}\r\n\r\n"
        ).encode("ascii")
    )
    await writer.drain()
    while True:
        opcode, payload = await read_frame(reader)
        if opcode == 0x8:
            writer.write(frame(0x8, payload[:2]))
            await writer.drain()
            return
        if opcode == 0x9:
            writer.write(frame(0xA, payload))
        elif opcode in (0x1, 0x2):
            writer.write(frame(opcode, payload))
        await writer.drain()


async def sse(reader, writer, heartbeat=None):
    writer.write(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n"
        b"Transfer-Encoding: chunked\r\n\r\n"
    )
    event = b"data: ready\n\n"
    writer.write(f"{len(event):x}\r\n".encode("ascii") + event + b"\r\n")
    await writer.drain()
    # Silence, or heartbeats, until the peer goes away: the gateway ends the stream when it is idle.
    while True:
        try:
            if not await asyncio.wait_for(reader.read(1024), heartbeat):
                return
        except TimeoutError:
            writer.write(b"d\r\n: heartbeat\n\n\r\n")
            await writer.drain()


async def serve(reader, writer):
    try:
        while True:
            request = await read_request(reader)
            if request is None:
                return
            method, path, headers, _body = request
            if method == "GET" and path == "/stream/ws" and headers.get("upgrade", "").lower() == "websocket":
                await websocket(reader, writer, headers)
                return
            if method == "GET" and path == "/stream/sse":
                await sse(reader, writer)
                return
            if method == "GET" and path == "/stream/heartbeat":
                await sse(reader, writer, float(os.environ.get("STUB_HEARTBEAT_SECONDS", "45")))
                return
            payload = JSON_ROUTES.get((method, path))
            if payload is None:
                writer.write(response(404, "Not Found", b'{"error":"not found"}'))
            else:
                writer.write(response(200, "OK", json.dumps(payload).encode("utf-8")))
            await writer.drain()
    except (asyncio.IncompleteReadError, ConnectionError):
        return
    finally:
        writer.close()


async def main(port):
    server = await asyncio.start_server(serve, "0.0.0.0", port, limit=MAX_HEADER_BYTES * 2)
    stop = asyncio.Event()
    loop = asyncio.get_running_loop()
    for name in (signal.SIGINT, signal.SIGTERM):
        loop.add_signal_handler(name, stop.set)
    async with server:
        await stop.wait()


if __name__ == "__main__":
    asyncio.run(main(int(sys.argv[1]) if len(sys.argv) > 1 else 8080))
