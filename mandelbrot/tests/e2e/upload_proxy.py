#!/usr/bin/env python3
"""A TCP proxy in front of the homeserver that makes uploads slow, or fail.

Used by run-gui-launcher-entry.sh: on loopback an upload is over before anyone
can watch it. Media uploads are read at --rate; everything else goes through
untouched. While the --drop-file exists, the connection of an upload is cut
after --drop-after bytes of its body, so no attempt can succeed.

Prints a line when an upload starts, is complete or is dropped.
"""

import argparse
import asyncio
import re
import socket
from pathlib import Path

UPLOAD = re.compile(rb"POST /_matrix/media/\S*upload\S* HTTP/1\.1\r\n", re.IGNORECASE)
CONTENT_LENGTH = re.compile(rb"\r\ncontent-length: *(\d+)", re.IGNORECASE)
HEAD_END = b"\r\n\r\n"
CHUNK = 8192


def log(message):
    print(message, flush=True)


class Dropped(Exception):
    """The connection must be cut."""


async def forward_requests(reader, writer, args):
    """Copy the client's side, watching for uploads.

    The client does not pipeline, so a request always starts a new chunk.
    """
    while chunk := await reader.read(CHUNK):
        if not UPLOAD.match(chunk):
            writer.write(chunk)
            await writer.drain()
            continue

        while HEAD_END not in chunk:
            more = await reader.read(CHUNK)
            if not more:
                return
            chunk += more
        head, _, body = chunk.partition(HEAD_END)
        length = int(CONTENT_LENGTH.search(head)[1])
        log(f"upload started: {length} bytes")
        writer.write(head + HEAD_END)

        done = 0
        while True:
            done += len(body)
            writer.write(body)
            await writer.drain()
            if done >= length:
                log(f"upload complete: {done} bytes")
                break
            if done >= args.drop_after and args.drop_file.exists():
                log(f"upload dropped: {done} of {length} bytes")
                raise Dropped
            await asyncio.sleep(len(body) / args.rate)
            body = await reader.read(CHUNK)
            if not body:
                log(f"upload abandoned by the client: {done} of {length} bytes")
                return


async def forward_responses(reader, writer):
    while chunk := await reader.read(CHUNK):
        writer.write(chunk)
        await writer.drain()


async def handle(client_reader, client_writer, args):
    writers = [client_writer]
    tasks = []
    try:
        server_reader, server_writer = await asyncio.open_connection(*args.upstream)
        writers.append(server_writer)
        tasks = [
            asyncio.create_task(forward_requests(client_reader, server_writer, args)),
            asyncio.create_task(forward_responses(server_reader, client_writer)),
        ]
        # HTTP needs both directions: when one ends, so does the connection.
        done, _ = await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
        for task in done:
            if (error := task.exception()) and not isinstance(error, Dropped):
                log(f"connection failed: {error!r}")
    except OSError as error:
        log(f"connection failed: {error!r}")
    finally:
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)
        for writer in writers:
            writer.close()


def address(text):
    host, port = text.rsplit(":", 1)
    return host, int(port)


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--listen", type=address, required=True, metavar="HOST:PORT")
    parser.add_argument("--upstream", type=address, required=True, metavar="HOST:PORT")
    parser.add_argument("--rate", type=int, default=100_000, help="bytes per second")
    parser.add_argument("--drop-file", type=Path, required=True)
    parser.add_argument("--drop-after", type=int, default=200_000, help="bytes")
    args = parser.parse_args()

    # A small receive buffer, so that the client feels the rate.
    listener = socket.create_server(args.listen)
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 2 * CHUNK)
    server = await asyncio.start_server(
        lambda reader, writer: handle(reader, writer, args), sock=listener, limit=2 * CHUNK
    )
    async with server:
        await server.serve_forever()


if __name__ == "__main__":
    asyncio.run(main())
