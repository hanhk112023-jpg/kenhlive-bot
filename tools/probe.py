#!/usr/bin/env python3
"""Run one bypass from the terminal, no Telegram involved.

Use this to prove the browser path works on a given machine or proxy before
deploying the bot:

    python tools/probe.py https://link4m.org/go/BdOiC
    PROXY_URL=http://user:pass@host:8080 python tools/probe.py <url>
    python tools/probe.py --diagnose     # browser + Turnstile only, no submit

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


async def diagnose() -> int:
    """Prove the browser can reach a Turnstile token without spending a submit."""
    client = Client(ClientConfig(headless=os.environ.get("CAMOUFOX_HEADLESS", "virtual")))
    await client.start()
    ok = False
    try:
        verdict = await client._render_turnstile()
        print(f"render  : {verdict}")
        try:
            token = await client._turnstile_token()
            print(f"token   : {len(token)} chars, prefix {token[:12]!r}")
            ok = bool(token)
        except Exception as exc:  # noqa: BLE001 - diagnose prints instead of raising
            print(f"token   : FAILED {exc}")
        state = await client._page.evaluate("() => ({ua: navigator.userAgent})")
        print(f"ua      : {state.get('ua')}")
        print(f"blocked : {client._blocked or 'none'}")
    finally:
        await client.close()
    return 0 if ok else 1


async def main(argv: list[str]) -> int:
    if len(argv) == 2 and argv[1] == "--diagnose":
        return await diagnose()
    if len(argv) != 2:
        print("usage: probe.py <url> | probe.py --diagnose", file=sys.stderr)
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
