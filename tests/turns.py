"""Check that two speech fragments yield one answer. Requires websockets>=15."""
import argparse
import asyncio
import json
import os
import time
from pathlib import Path

import websockets


async def check(args):
    origin = os.environ.get("PUBLIC_ORIGIN", "http://localhost:8787")
    uri = "ws" + origin[4:] + "/call/standard"
    audio = args.before.read_bytes() + bytes(args.pause_ms * 32) + args.after.read_bytes()
    async with websockets.connect(uri, origin=origin) as ws:
        await ws.send(os.environ["CALL_TOKEN"])
        assert await ws.recv() == "ready"
        start = time.monotonic()
        end = start + len(audio) / 32000

        async def send_audio():
            for i in range(0, len(audio) + 32_000, 640):
                await ws.send(audio[i:i + 640].ljust(640, b"\0"))
                await asyncio.sleep(max(0, start + (i + 640) / 32000 - time.monotonic()))

        async with asyncio.TaskGroup() as group:
            group.create_task(send_audio())
            first = None
            responses = 0
            order = ""
            async for msg in ws:
                if isinstance(msg, bytes):
                    if first is None:
                        first = time.monotonic()
                        assert first >= end, "interrupted the speaker"
                elif msg.startswith("{"):
                    event = json.loads(msg)
                    if event["kind"] in ("ai", "order", "task"):
                        assert time.monotonic() >= end, "committed a partial utterance"
                    if event["kind"] == "ai":
                        responses += 1
                    if event["kind"] == "order":
                        order = event["text"]
                elif msg == "end" and first is not None:
                    break
                elif msg == "retry":
                    raise AssertionError("turn failed")
            assert first is not None and responses == 1
            assert all(word in order for word in args.expect), "missing order item"
            print(f"pause {args.pause_ms} ms, first audio {(first - end)*1000:.0f} ms")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--pause-ms", type=int, default=1850)
    parser.add_argument("--expect", action="append", default=[])
    args = parser.parse_args()
    if not 0 <= args.pause_ms <= 3000:
        parser.error("pause must be between 0 and 3000 ms")
    asyncio.run(asyncio.wait_for(check(args), 50))
