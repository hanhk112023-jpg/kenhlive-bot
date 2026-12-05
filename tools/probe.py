#!/usr/bin/env python3
"""Run one bypass from the terminal, no Telegram involved.

Use this to prove the browser path works on a given machine or proxy before
deploying the bot:

    python tools/probe.py https://link4m.org/go/BdOiC
    PROXY_URL=http://user:pass@host:8080 python tools/probe.py <url>

Captcha prompts are printed to stdout and read from stdin.
"""
from __future__ import annotations

import asyncio
import os
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from vnbypass.client import Client, ClientConfig, proxy_from_url  # noqa: E402


async def ask(captcha: dict) -> dict | None:
    kind = captcha.get("type", "?")
    print(f"\ncaptcha [{kind}] {captcha.get('question', '')} ttl={captcha.get('ttl')}s")
    for index, tile in enumerate(captcha.get("tiles") or [], start=1):
        print(f"  tile {index}: {str(tile)[:110]}")
    if captcha.get("image"):
        print(f"  image: {str(captcha['image'])[:110]}")
    answer = await asyncio.to_thread(input, "answer (blank = skip): ")
    if not answer.strip():
        return None
    if kind == "text_image":
        return {"answer": {"text": answer.strip()}}
    numbers = [int(part) for part in answer.replace(",", " ").split() if part.isdigit()]
    if not numbers:
        return None
    return {"answer": numbers if kind == "order" else sorted(n - 1 for n in numbers)}


async def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print("usage: probe.py <url>", file=sys.stderr)
        return 2

    proxy = os.environ.get("PROXY_URL", "").strip() or None
    config = ClientConfig(
        headless=os.environ.get("CAMOUFOX_HEADLESS", "virtual"),
        proxy=proxy_from_url(proxy) if proxy else None,
        geoip=os.environ.get("CAMOUFOX_GEOIP", "0") == "1",
    )
    client = Client(config)
    await client.start()
    try:
        result = await client.bypass(argv[1], on_captcha=ask)
    finally:
        await client.close()

    print(f"\nstatus  : {result.status}")
    print(f"elapsed : {result.elapsed}s")
    if result.engine:
        print(f"engine  : {result.engine}")
    if result.result:
        print(f"result  : {result.result}")
    if result.message:
        print(f"message : {result.message}")
    return 0 if result.status == "success" else 1


if __name__ == "__main__":
    raise SystemExit(asyncio.run(main(sys.argv)))
