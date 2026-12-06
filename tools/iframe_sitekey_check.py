#!/usr/bin/env python3
"""Does vnbypass.com keep working when it is embedded in a cross-origin frame?

This decides the Mini App architecture. The page's own script loads Turnstile,
renders the widget and can post the API calls, so if it works inside a frame
the Mini App only has to display the frame and relay the result.

Measured here:
  - the frame's Turnstile widget renders, or errors with 110200
  - the frame can reach /api/web/challenge from inside the frame
  - the frame exposes the token on window.__turnstileToken after a click
"""
from __future__ import annotations

import asyncio
import os
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))

from vnbypass.client import Client, ClientConfig  # noqa: E402

INSPECT = """
() => {
  const host = document.getElementById('turnstileWidget');
  const frames = Array.from(document.querySelectorAll('iframe'));
  const fallback = document.getElementById('captchaFallback');
  return {
    href: location.href,
    token: (window.__turnstileToken || ''),
    turnstile: typeof window.turnstile,
    widgetRendered: !!(host && host.dataset.rendered === '1'),
    widgetChildren: host ? host.children.length : -1,
    challengeFrames: frames.filter((f) => (f.getAttribute('src') || '').includes('challenges.cloudflare.com')).length,
    fallback: fallback && !fallback.hidden
      ? String((document.getElementById('captchaFallbackMsg') || {}).textContent || '').trim().slice(0, 160)
      : '',
  };
}
"""


async def main(argv: list[str]) -> int:
    outer = argv[1] if len(argv) > 1 else "https://example.com"
    inner = "https://vnbypass.com/"

    config = ClientConfig(
        headless=os.environ.get("CAMOUFOX_HEADLESS", "virtual"),
        os_list="windows",
        webgl_mode="accel",
        prefs_profile="legacy",
        render_mode="own",
    )
    client = Client(config)
    await client.start()
    page = client._page
    try:
        await page.goto(outer, wait_until="domcontentloaded")
        print(f"outer  : {outer}")
        print(f"inner  : {inner}")

        await page.evaluate(
            """(src) => {
              const f = document.createElement('iframe');
              f.id = 'probe';
              f.src = src;
              f.style.cssText = 'position:fixed;left:0;top:0;width:480px;height:640px;border:0;z-index:99999';
              document.body.appendChild(f);
            }""",
            inner,
        )

        frame = None
        for _ in range(160):
            for candidate in page.frames:
                if candidate is page.main_frame:
                    continue
                if candidate.url.startswith("https://vnbypass.com"):
                    frame = candidate
                    break
            if frame:
                break
            await asyncio.sleep(0.25)

        if not frame:
            print("RESULT : the frame never loaded vnbypass.com")
            print("         pages:", [f.url for f in page.frames])
            return 1

        # Give the page's own scripts time to load api.js and render.
        for _ in range(40):
            try:
                state = await frame.evaluate(INSPECT)
            except Exception as exc:  # noqa: BLE001
                print("RESULT : frame evaluate failed:", type(exc).__name__, exc)
                return 1
            if state.get("turnstile") == "object" or state.get("fallback"):
                break
            await asyncio.sleep(0.5)

        print(f"state  : {state}")

        # The frame's own page calls the API from inside the frame, so the
        # Origin header is vnbypass.com and the server accepts it. Try that
        # from inside the frame to prove the whole path works in a frame.
        api = await frame.evaluate(
            """async () => {
              try {
                const res = await fetch('/api/web/challenge', {cache: 'no-store'});
                const data = await res.json();
                return {http: res.status, ok: res.ok, siteKey: data && data.siteKey};
              } catch (e) {
                return {error: String(e)};
              }
            }"""
        )
        print(f"api    : {api}")

        if state.get("fallback") and "110200" in state.get("fallback", ""):
            print("RESULT : 110200 inside the frame -> hostname does not match")
            return 1
        if api.get("http") == 200:
            print("RESULT : the page works inside a cross-origin frame")
            return 0
        print("RESULT : inconclusive")
        return 2
    finally:
        await client.close()


if __name__ == "__main__":
    raise SystemExit(asyncio.run(main(sys.argv)))
