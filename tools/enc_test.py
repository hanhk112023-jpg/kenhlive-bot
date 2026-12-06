import asyncio, json, os, pathlib, sys
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
from vnbypass.client import Client, ClientConfig

S = "Timeout (480s): Phiên giải Link4m quá thời gian"

async def main():
    c = Client(ClientConfig(headless=os.environ.get("CAMOUFOX_HEADLESS","virtual"), os_list="windows"))
    await c.start()
    page = c._page
    await page.goto("https://vnbypass.com/", wait_until="domcontentloaded")
    # 1) set the attribute from JS
    await page.evaluate("(v) => document.documentElement.setAttribute('data-t1', v)", S)
    raw = await page.get_attribute("html", "data-t1")
    print("via evaluate/get_attribute:", repr(raw))
    # 2) the _eval_main path: JSON.stringify inside a script tag
    out = await c._eval_main("() => ({msg: window.__VN_TEST__ || ''})")
    await page.evaluate("(v) => { window.__VN_TEST__ = v; }", S)
    out = await c._eval_main("() => ({msg: window.__VN_TEST__ || ''})")
    print("via _eval_main:", repr(out))
    # Read the raw bytes of an API response from inside the page.
    raw = await page.evaluate("""async () => {
      const res = await fetch('/api/web/bypass', {
        method: 'POST',
        headers: {'Content-Type': 'application/json'},
        body: JSON.stringify({e: 'x'}),
      });
      const buf = new Uint8Array(await res.clone().arrayBuffer());
      return {
        contentType: res.headers.get('content-type'),
        bytes: Array.from(buf.slice(0, 40)),
        text: (await res.text()).slice(0, 80),
        json: (await res.clone().json()).message,
      };
    }""")
    print("raw response:", raw)
    await c.close()

asyncio.run(main())
