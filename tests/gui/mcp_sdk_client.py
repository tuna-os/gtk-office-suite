#!/usr/bin/env python3
"""Exercise Letters' stdio MCP relay with the official Python SDK."""

import argparse
import asyncio
import json
import os

from mcp import ClientSession
from mcp.client.stdio import StdioServerParameters, stdio_client

TIMEOUT_SECONDS = 10


async def run_client(letters_binary):
    runtime_dir = os.environ.get("XDG_RUNTIME_DIR")
    if not runtime_dir:
        raise RuntimeError("XDG_RUNTIME_DIR must be set")

    server = StdioServerParameters(
        command=letters_binary,
        args=["--mcp-relay"],
        env={"XDG_RUNTIME_DIR": runtime_dir},
    )
    async with asyncio.timeout(TIMEOUT_SECONDS):
        async with stdio_client(server) as (read_stream, write_stream):
            async with ClientSession(read_stream, write_stream) as session:
                initialized = await session.initialize()
                tools = await session.list_tools()
                context = await session.call_tool("office_get_context", arguments={})
                if context.is_error:
                    raise RuntimeError(f"office_get_context failed: {context.content!r}")
                if context.structured_content is None:
                    raise RuntimeError("office_get_context returned no structured result")

                print(json.dumps({
                    "protocolVersion": initialized.protocol_version,
                    "tools": [tool.name for tool in tools.tools],
                    "structuredContent": context.structured_content,
                }))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("letters_binary", help="path to the Letters executable")
    args = parser.parse_args()
    asyncio.run(run_client(args.letters_binary))


if __name__ == "__main__":
    main()
