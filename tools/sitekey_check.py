#!/usr/bin/env python3
"""Can the Turnstile sitekey be used on a domain other than vnbypass.com?

The Mini App idea depends on this: if the widget can only be rendered on
vnbypass.com, the Mini App cannot mint a token by itself and the Telegram bot
has to keep doing it. If it renders anywhere, the Mini App can own the whole
flow and no browser is needed on the server.

The probe renders the widget on a foreign origin and reports which of the two
outcomes happened: a token, or error 110200 (hostname not registered).
"""
from __future__ import annotations

import asyncio
import os
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))

from vnbypass.client import Client, ClientConfig  # noqa: E402

SITEKEY = "0x4AAAAAAGCCn75n3dIofX1U"

RENDER = """
async (opts) => {
  const sitekey = opts.sitekey;
  document.documentElement.setAttribute('data-sk-error', '');
  document.documentElement.setAttribute('data-sk-token', '');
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
      callback: (t) => document.documentElement.setAttribute('data-sk-token', t || ''),
      'error-callback': (c) => document.documentElement.setAttribute('data-sk-error', String(c || '')),
      'unsupported-callback': () => document.documentElement.setAttribute('data-sk-error', 'unsupported'),
    });
  } catch (err) {
    return {ok: false, reason: 'throw', detail: String(err && err.message || err)};
  }
  return {ok: true, origin: location.origin};
}
"""


async def main(argv: list[str]) -> int:
    target = argv[1] if len(argv) > 1 else "https://example.com"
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
        await page.goto(target, wait_until="domcontentloaded")
        print(f"origin  : {target}")
        verdict = await client._eval_main(RENDER, {"sitekey": SITEKEY})
        print(f"render  : {verdict}")

        token = ""
        error = ""
        for _ in range(80):
            token = await page.get_attribute("html", "data-sk-token") or ""
            error = await page.get_attribute("html", "data-sk-error") or ""
            if token or error:
                break
            await asyncio.sleep(0.5)

        if token:
            print(f"RESULT  : TOKEN ({len(token)} chars) -> sitekey works on this origin")
            return 0
        if error:
            print(f"RESULT  : ERROR {error}")
            if error == "110200":
                print("         110200 = hostname not registered for this sitekey")
            return 1
        print("RESULT  : neither token nor error after 40s")
        return 2
    finally:
        await client.close()


if __name__ == "__main__":
    raise SystemExit(asyncio.run(main(sys.argv)))
