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
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from vnbypass import hosts  # noqa: E402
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


API_JS = "https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit"


def direct_fetch(url: str) -> str:
    """Same request the browser makes, from Python, to separate network from browser."""
    request = urllib.request.Request(url, headers={"user-agent": "Mozilla/5.0", "accept": "*/*"})
    try:
        with urllib.request.urlopen(request, timeout=25) as response:
            body = response.read()
            return f"HTTP {response.status} · {len(body)} bytes · ctype {response.headers.get('content-type')}"
    except Exception as exc:  # noqa: BLE001 - diagnose reports, never raises
        return f"FAILED {type(exc).__name__}: {exc}"


RESPONSES: list[str] = []


def _log_response(response: object) -> None:
    """Record the HTTP status of every Cloudflare challenge response."""
    url = getattr(response, "url", "") or ""
    if "cloudflare" not in url and "turnstile" not in url:
        return
    status = getattr(response, "status", "?")
    try:
        ctype = (response.headers or {}).get("content-type", "")
    except Exception:  # noqa: BLE001
        ctype = ""
    RESPONSES.append(f"{status} {ctype[:28]} {url[:110]}")
    del RESPONSES[:-12]


async def _frame_texts(page: object) -> list[str]:
    """Read the text inside every frame.

    The Cloudflare challenge runs in a cross-origin iframe, and the reason it
    gives up is written inside that frame, not in the top document. Playwright
    can evaluate in any frame, so the message is reachable even though the
    page itself cannot read it.
    """
    out: list[str] = []
    try:
        for frame in page.frames:  # type: ignore[attr-defined]
            if frame == frame.parent_frame:
                continue
            try:
                text = await frame.evaluate(
                    "() => (document.body ? document.body.innerText : '').slice(0, 300)"
                )
                url = frame.url[:90]
            except Exception as exc:  # noqa: BLE001
                text, url = f"<{type(exc).__name__}>", frame.url[:90]
            if text:
                out.append(f"{url} :: {' '.join(str(text).split())[:200]}")
    except Exception as exc:  # noqa: BLE001
        out.append(f"<frame walk failed: {type(exc).__name__}>")
    return out


async def diagnose_backend(backend: str) -> bool:
    """One backend, full instrumentation. Returns whether a token arrived."""
    print(f"\n{'=' * 70}\nbackend: {backend}")
    client = Client(
        ClientConfig(
            backend=backend,
            headless=os.environ.get("CAMOUFOX_HEADLESS", "virtual"),
            os_list=os.environ.get("CAMOUFOX_OS", "").strip().lower() or None,
            turnstile_timeout=45,
            block_webgl=os.environ.get("CAMOUFOX_BLOCK_WEBGL", "0") == "1",
            webgl_mode=os.environ.get("CAMOUFOX_WEBGL_MODE", "accel").strip() or "accel",
            prefs_profile=os.environ.get("CAMOUFOX_PREFS", "legacy").strip() or "legacy",
            render_mode=os.environ.get("CAMOUFOX_RENDER", "own").strip() or "own",
            close_popunders=os.environ.get("VN_CLOSE_POPUNDERS", "1") == "1",
        )
    )
    console: list[str] = []
    errors: list[str] = []
    try:
        await client.start()
    except Exception as exc:  # noqa: BLE001 - a backend that cannot launch is a result too
        print(f"launch  : FAILED {type(exc).__name__}: {str(exc)[:200]}")
        return False

    page = client._page
    page.on("console", lambda m: console.append(f"{m.type}: {m.text}"))
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.on("response", _log_response)

    ok = False
    try:
        verdict = await client._render_turnstile()
        print(f"render  : {verdict}")
        try:
            token = await client._turnstile_token()
            print(f"token   : {len(token)} chars, prefix {token[:14]!r}")
            ok = bool(token)
        except Exception as exc:  # noqa: BLE001
            print(f"token   : FAILED {str(exc)[:220]}")
        probe = await page.evaluate("""() => {
          const host = document.getElementById('turnstileWidget');
          const frames = Array.from(document.querySelectorAll('iframe'));
          return {
            ua: navigator.userAgent.slice(0, 90),
            turnstile: typeof window.turnstile,
            widget: host ? host.outerHTML.slice(0, 300) : 'missing',
            frames: frames.length,
            frameSrcs: frames.map((f) => (f.getAttribute('src') || '(none)').slice(0, 110)),
            frameTitles: frames.map((f) => (f.getAttribute('title') || '(none)').slice(0, 60)),
            scriptTags: Array.from(document.querySelectorAll('script[src]'))
              .map((s) => s.getAttribute('src').slice(0, 100)),
            apiJs: typeof window.turnstile === 'object'
              ? Object.keys(window.turnstile).join(',')
              : 'n/a',
          };
        }""")
        print(f"ua      : {probe['ua']}")
        print(f"state   : turnstile={probe['turnstile']} frames={probe['frames']}")
        print(f"widget  : {probe['widget']}")
        print(f"frameSrc: {probe['frameSrcs']}")
        print(f"frameTtl: {probe['frameTitles']}")
        print(f"scripts : {probe['scriptTags'][:8]}")
        print(f"tsKeys  : {probe['apiJs']}")
        print(f"cfFrame : {await _frame_texts(page)}")
        print(f"console : {console[-4:] or 'none'}")
        print(f"errors  : {errors[-3:] or 'none'}")
        print(f"cfResp  : {RESPONSES[-10:] or 'none'}")
        print(f"blocked : {client._blocked or 'none'}")
    finally:
        await client.close()
    return ok


async def diagnose() -> int:
    """Try each backend and report which one can reach a Turnstile token."""
    pinned = hosts.ensure()
    print(f"hosts   : {pinned or 'already resolvable (or not writable - use sudo)'}")
    wanted = os.environ.get("DIAGNOSE_BACKENDS", "camoufox,firefox,chromium").split(",")
    results = {}
    for backend in [b.strip() for b in wanted if b.strip()]:
        results[backend] = await diagnose_backend(backend)
    print(f"\n{'=' * 70}\nsummary: {results}")
    return 0 if any(results.values()) else 1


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
        # The same settings the diagnose path uses. They differ from the
        # dataclass defaults, and a bypass run with the defaults produced no
        # token at all while the diagnose run of the same commit did.
        os_list=os.environ.get("CAMOUFOX_OS", "").strip().lower() or None,
        webgl_mode=os.environ.get("CAMOUFOX_WEBGL_MODE", "accel").strip() or "accel",
        prefs_profile=os.environ.get("CAMOUFOX_PREFS", "legacy").strip() or "legacy",
        render_mode=os.environ.get("CAMOUFOX_RENDER", "own").strip() or "own",
        close_popunders=os.environ.get("VN_CLOSE_POPUNDERS", "1") == "1",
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
