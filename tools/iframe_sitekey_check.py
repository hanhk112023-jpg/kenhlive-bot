#!/usr/bin/env python3
"""Which hostname does Turnstile use when the widget lives inside an iframe?

Turnstile validates the hostname it sees against the site's registered list
and answers error 110200 when they do not match. The rule that matters for the
Telegram Mini App is whether it looks at the iframe's own hostname or at the
top-level document's.

Two directions are measured, because the two architectures need opposite
answers:

  top=vnbypass.com inner=example.com
      The Mini App pattern would only work if Turnstile used the top-level
      hostname, since the Mini App sits at the top and vnbypass.com would be
      the frame.

  top=example.com inner=vnbypass.com
      The "embed vnbypass.com in the Mini App" pattern needs the iframe's own
      hostname to be the one that counts.

A token means that origin is allowed to mint one.
"""
from __future__ import annotations

import asyncio
import os
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))

from vnbypass.client import Client, ClientConfig  # noqa: E402

SITEKEY = "0x4AAAAAAGCCn75n3dIofX1U"

# Render the widget inside whatever frame this script is evaluated in.
RENDER_IN_FRAME = """
async (opts) => {
  const sitekey = opts.sitekey;
  const set = (k, v) => document.documentElement.setAttribute(k, v || '');
  set('data-sk-error', ''); set('data-sk-token', ''); set('data-sk-frame', location.href);
  await new Promise((resolve) => {
    const existing = document.querySelector('script[src*="turnstile/v0/api.js"]');
    if (existing) {
      existing.addEventListener('load', resolve, {once: true});
      existing.addEventListener('error', resolve, {once: true});
      setTimeout(resolve, 12000);
      return;
    }
    const script = document.createElement('script');
    script.src = 'https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit';
    script.async = true;
    script.addEventListener('load', resolve, {once: true});
    script.addEventListener('error', resolve, {once: true});
    document.head.appendChild(script);
    setTimeout(resolve, 12000);
  });
  if (!window.turnstile || typeof window.turnstile.render !== 'function') {
    return {ok: false, reason: 'no-api'};
  }
  const host = document.createElement('div');
  host.id = 'skHost';
  document.body.appendChild(host);
  try {
    window.turnstile.render(host, {
      sitekey: sitekey,
      callback: (t) => set('data-sk-token', t || ''),
      'error-callback': (c) => set('data-sk-error', String(c || '')),
      'unsupported-callback': () => set('data-sk-error', 'unsupported'),
    });
  } catch (err) {
    return {ok: false, reason: 'throw', detail: String(err && err.message || err)};
  }
  return {ok: true, frame: location.href};
}
"""


async def measure(client: Client, top: str, inner: str) -> None:
    page = client._page
    await page.goto(top, wait_until="domcontentloaded")

    # Attach a cross-origin frame and render inside it.
    await page.evaluate(
        """(src) => {
          const f = document.createElement('iframe');
          f.id = 'probe';
          f.src = src;
          f.style.cssText = 'position:fixed;left:0;top:0;width:420px;height:320px;border:0';
          document.body.appendChild(f);
        }""",
        inner,
    )

    frame = None
    for _ in range(80):
        for candidate in page.frames:
            if candidate.url.startswith(inner.split("#")[0]) and candidate != page.main_frame:
                frame = candidate
                break
        if frame:
            break
        await asyncio.sleep(0.25)

    if not frame:
        print(f"top={top}\n  inner frame never appeared")
        return

    print(f"top    : {top}")
    print(f"inner  : {inner}")
    try:
        verdict = await frame.evaluate(RENDER_IN_FRAME, {"sitekey": SITEKEY})
    except Exception as exc:  # noqa: BLE001
        print(f"render : FAILED {type(exc).__name__}: {exc}")
        return
    print(f"render : {verdict}")

    token = ""
    error = ""
    for _ in range(90):
        try:
            token = await frame.get_attribute("html", "data-sk-token") or ""
            error = await frame.get_attribute("html", "data-sk-error") or ""
        except Exception:  # noqa: BLE001
            pass
        if token or error:
            break
        await asyncio.sleep(0.5)

    if token:
        print(f"RESULT : TOKEN ({len(token)} chars) -> this hostname may mint tokens")
    elif error:
        note = " (hostname not registered)" if error == "110200" else ""
        print(f"RESULT : ERROR {error}{note}")
    else:
        print("RESULT : neither token nor error after 45s (widget rendered, nobody clicked)")


async def main(argv: list[str]) -> int:
    config = ClientConfig(
        headless=os.environ.get("CAMOUFOX_HEADLESS", "virtual"),
        os_list="windows",
        webgl_mode="accel",
        prefs_profile="legacy",
        render_mode="own",
    )
    client = Client(config)
    await client.start()
    try:
        await measure(client, "https://vnbypass.com", "https://example.com")
        print()
        await measure(client, "https://example.com", "https://vnbypass.com")
    finally:
        await client.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(asyncio.run(main(sys.argv)))
