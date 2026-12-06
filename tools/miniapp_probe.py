#!/usr/bin/env python3
"""Can a clean page we host drive vnbypass.com inside a frame?

The Mini App is our own page (our design, no ads) with vnbypass.com inside an
iframe. Two things have to hold for that to work:

1. the Turnstile widget inside the frame must mint a token, and
2. the API calls the page makes from inside the frame must be accepted.

Turnstile validates a hostname against the sitekey's registered list and
answers 110200 when they differ. Which hostname it uses - the frame's own or
the top-level document's - decides whether the arrangement is possible at all.

This probe measures it with a real browser:
  - a local page (foreign hostname) embeds https://vnbypass.com/?url=...
  - inside that frame the Turnstile checkbox is clicked
  - a token, or an error code, is reported
"""
from __future__ import annotations

import asyncio
import http.server
import os
import pathlib
import socketserver
import sys
import threading

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))

from vnbypass.client import Client, ClientConfig  # noqa: E402

PAGE = """<!doctype html>
<html><head><meta charset="utf-8"><title>host page</title></head>
<body style="margin:0">
<iframe id="vn" src="https://vnbypass.com/?url=https%3A%2F%2Flink4m.org%2Fgo%2FBdOiC"
        style="width:520px;height:760px;border:0"></iframe>
</body></html>
"""

# The frame's own page keeps the token on window.__turnstileToken.
READ = """
() => ({
  widgetHtml: (() => {
    const h = document.getElementById('turnstileWidget');
    return h ? h.innerHTML.slice(0, 500) : '';
  })(),
  allFrames: Array.from(document.querySelectorAll('iframe')).map((f) => ({
    src: (f.getAttribute('src') || '(none)').slice(0, 70),
    title: f.getAttribute('title') || '(none)',
  })),
  responseInput: (() => {
    const i = document.querySelector('input[name="cf-turnstile-response"]');
    return i ? String(i.value || '').slice(0, 40) : '(no input)';
  })(),
  href: location.href,
  token: window.__turnstileToken || '',
  error: document.documentElement.getAttribute('data-ts-error') || '',
  turnstile: typeof window.turnstile,
  rendered: (() => {
    const h = document.getElementById('turnstileWidget');
    return !!(h && h.dataset.rendered === '1');
  })(),
  challengeFrames: Array.from(document.querySelectorAll('iframe'))
    .filter((f) => (f.getAttribute('src') || '').includes('challenges.cloudflare.com')).length,
  fallback: (() => {
    const f = document.getElementById('captchaFallback');
    return f && !f.hidden
      ? String((document.getElementById('captchaFallbackMsg') || {}).textContent || '').trim().slice(0, 140)
      : '';
  })(),
})
"""


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self) -> None:  # noqa: N802
        body = PAGE.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args: object) -> None:
        pass


def serve() -> tuple[socketserver.TCPServer, int]:
    httpd = socketserver.TCPServer(("127.0.0.1", 0), Handler)
    port = httpd.server_address[1]
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd, port


async def main(argv: list[str]) -> int:
    httpd, port = serve()
    outer = f"http://127.0.0.1:{port}/"
    print(f"outer  : {outer}   (hostname 127.0.0.1, not vnbypass.com)")
    print(f"inner  : https://vnbypass.com/?url=...")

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

        frame = None
        for _ in range(200):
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
            print("RESULT : the vnbypass.com frame never loaded")
            print("         frames:", [f.url for f in page.frames])
            return 1

        # Let the page load api.js and render its widget.
        for _ in range(60):
            try:
                state = await frame.evaluate(READ)
            except Exception as exc:  # noqa: BLE001
                print("RESULT : frame evaluate failed:", type(exc).__name__, exc)
                return 1
            if state.get("turnstile") == "object" or state.get("fallback"):
                break
            await asyncio.sleep(0.5)

        print(f"state  : {state}")

        # Click the checkbox inside the frame, like a person would.
        clicked = False
        try:
            box = await frame.query_selector("#turnstileWidget")
            bounds = await box.bounding_box() if box else None
            if bounds and bounds["width"] > 20:
                await page.mouse.click(bounds["x"] + 30, bounds["y"] + bounds["height"] / 2)
                clicked = True
                print("clicked: the checkbox inside the frame")
        except Exception as exc:  # noqa: BLE001
            print("click  : failed", type(exc).__name__, exc)

        if not clicked:
            try:
                await frame.locator("body").first.click(position={"x": 30, "y": 30}, timeout=4000)
                clicked = True
                print("clicked: fallback locator")
            except Exception:  # noqa: BLE001
                print("click  : could not click")

        token = ""
        error = ""
        for _ in range(120):
            try:
                state = await frame.evaluate(READ)
            except Exception:  # noqa: BLE001
                pass
            token = state.get("token") or ""
            error = state.get("error") or ""
            if token or error:
                break
            await asyncio.sleep(0.5)

        print(f"final  : {state}")
        if token:
            print(f"RESULT : TOKEN ({len(token)} chars) - a clean host page can drive it")
            httpd.shutdown()
            return 0
        if error:
            note = " (hostname not registered)" if error == "110200" else ""
            print(f"RESULT : ERROR {error}{note}")
        elif state.get("fallback"):
            print(f"RESULT : no token - page said: {state['fallback']}")
        else:
            print("RESULT : no token, no error")
        httpd.shutdown()
        return 1
    finally:
        await client.close()


if __name__ == "__main__":
    raise SystemExit(asyncio.run(main(sys.argv)))
