"""Camoufox-backed vnbypass client.

Why a browser at all: every POST to /api/web/bypass is gated by a Cloudflare
Turnstile token that the server checks with siteverify. The token is minted by
the widget on https://vnbypass.com/ and is bound to the TLS session that
produced it, so it cannot be fabricated, replayed, or lifted from a HAR. A real
browser on the real page is the shortest path to a token that passes.

The API calls themselves are made *from inside the page* with fetch(), so
cookies, origin, and referer are whatever the browser already has. Python only
drives the page and reads results.
"""
from __future__ import annotations

import asyncio
import json
import logging
import urllib.parse
from dataclasses import dataclass, field
from typing import Any, Awaitable, Callable, Optional

from camoufox import DefaultAddons
from camoufox.async_api import AsyncCamoufox
from playwright.async_api import async_playwright

from . import js

log = logging.getLogger(__name__)

BASE = "https://vnbypass.com"
SITE_HOSTS = ("vnbypass.com",)
# The page loads a popunder script from these hosts. The popunder navigates the
# top frame away from vnbypass.com, which takes the Turnstile widget with it,
# so the request is dropped instead. Blocking them at the network is also
# cheaper than intercepting every request: see _guard for why that matters.
AD_HOSTS = (
    "abscloud.org",
    "bauval.org",
    "araplhn.org",
    "robuxvien.org",
    "nckxsolver.com",
    "pagead2.googlesyndication.com",
    "securepubads.g.doubleclick.net",
    "adservice.google.com",
)
# An interactive Turnstile challenge can open its own window. Closing those
# cancels the in-flight challenge-platform requests, which is what left
# window.turnstile undefined (state reason "api-loading", turnstileFrames 0).
CHALLENGE_HOSTS = ("challenges.cloudflare.com",)
# Google hosts are shared with popunder ads, so the host alone is not enough to
# call a window a challenge: it has to be a reCAPTCHA path.
CHALLENGE_PATHS = ("/recaptcha",)
MAX_BLANK_WINDOWS = 3

# WebGL inside the Turnstile challenge iframe.
#
# The runner has no GPU: Firefox falls back to software rendering and the
# context is lost ("WebGL context was lost", logged from
# challenge-platform/h/g/turnstile/f/av0/rch/...), which the challenge treats
# as a broken client. camoufox turns on webrender and forces acceleration,
# so the loss is coming from the accelerated path with no device behind it.
# Three modes, picked by measurement:
#   "off"      - no WebGL at all; the challenge skips the GPU probe
#   "software" - WebRender in software, no GPU process, context stays alive
#   "accel"    - camoufox's default (webrender + forced acceleration)
WEBGL_MODES = ("off", "software", "accel")

WEBGL_PREFS: dict[str, Any] = {
    "off": {
        "webgl.disabled": True,
        "webgl.force-enabled": False,
    },
    "software": {
        "webgl.disabled": False,
        "webgl.force-enabled": True,
        "gfx.webrender.software": True,
        "gfx.webrender.all": True,
        "gfx.canvas.accelerated": False,
        "gfx.canvas.accelerated.force-enabled": False,
        "layers.acceleration.force-enabled": False,
        "gfx.x11-egl.enabled": False,
    },
    "accel": {},
}

# Prefs Turnstile cannot work without. Every entry here exists because the
# challenge fails, silently, when it is left at its Firefox default.
TURNSTILE_PREFS: dict[str, Any] = {
    # The category is the master switch: "standard" turns on Fingerprinting
    # Protection, which blocks a third party from reading canvas — exactly what
    # the challenge does — and the block is silent in the UI. Leaving it at
    # "standard" while flipping the individual trackingprotection.* prefs does
    # nothing, because FPP is what fires.
    "browser.contentblocking.category": "off",
    "privacy.fingerprintingProtection": False,
    "privacy.fingerprintingProtection.pbmode": False,
    "privacy.trackingprotection.enabled": False,
    "privacy.trackingprotection.pbmode.enabled": False,
    "privacy.trackingprotection.socialtracking.enabled": False,
    "privacy.trackingprotection.cryptomining.enabled": False,
    "privacy.trackingprotection.fingerprinting.enabled": False,
    "privacy.trackingprotection.emailtracking.enabled": False,
    "privacy.annotate_channels.strict_list.enabled": False,
    # Partitioned storage is what puts the Turnstile iframe in its own
    # userContext (the "^userContextId=N" in the blocked-request log).
    "privacy.restrict3rdpartystorage.enabled": False,
    "privacy.restrict3rdpartystorage.partitionedHosts": "",
    "privacy.partition.network_state": False,
    "privacy.partition.serviceWorkers": False,
    "privacy.partition.always_partition_third_party_non_cookie_storage": False,
    "network.cookie.cookieBehavior": 0,
    "network.cookie.sameSite.noneRequiresSecure": False,
    "dom.storage_access.enabled": False,
    "privacy.userContext.enabled": False,
    # The challenge reads canvas and WebGL; camoufox loses the WebGL context
    # under its default settings, which reads as a broken browser.
    "privacy.resistFingerprinting": False,
    "webgl.disabled": False,
    "webgl.force-enabled": True,
    "dom.enable_performance_observer": True,
}
# The profile that produced a working token (run 47519864837, commit 52b930a).
# Kept so the current settings can be compared against a known-good baseline
# instead of guessing which change broke the challenge.
LEGACY_PREFS: dict[str, Any] = {
    "privacy.trackingprotection.enabled": False,
    "privacy.trackingprotection.pbmode.enabled": False,
    "privacy.trackingprotection.socialtracking.enabled": False,
    "privacy.trackingprotection.cryptomining.enabled": False,
    "privacy.trackingprotection.fingerprinting.enabled": False,
    "privacy.trackingprotection.emailtracking.enabled": False,
    "privacy.annotate_channels.strict_list.enabled": False,
    "browser.contentblocking.category": "standard",
    "privacy.partition.network_state": False,
    "privacy.partition.serviceWorkers": False,
    "privacy.partition.always_partition_third_party_non_cookie_storage": False,
    "network.cookie.cookieBehavior": 0,
    "network.cookie.sameSite.noneRequiresSecure": False,
    "dom.storage_access.enabled": False,
    "privacy.userContext.enabled": False,
    "privacy.resistFingerprinting": False,
    "webgl.disabled": False,
    "webgl.force-enabled": True,
    "dom.enable_performance_observer": True,
}

# The challenge iframe has no stable src (it is about:blank on some renders),
# so it is addressed by position inside the widget instead of by URL.
CHALLENGE_FRAME = '#turnstileWidget iframe'


class BypassError(RuntimeError):
    """Transport, browser, or protocol failure - not an API verdict."""


class RateLimited(BypassError):
    def __init__(self, wait_seconds: int, message: str) -> None:
        super().__init__(message)
        self.wait_seconds = wait_seconds


@dataclass(slots=True)
class Result:
    status: str                      # success | error
    result: str = ""
    message: str = ""
    elapsed: str = "0.00"
    supported_url: str = ""
    engine: str = ""
    is_url: bool = True
    captcha_rounds: int = 0
    captcha_skipped: int = 0


CaptchaHandler = Callable[[dict[str, Any]], Awaitable[Optional[dict[str, Any]]]]
# stage name -> detail dict; must never break a job, so failures are swallowed
ProgressHandler = Callable[[str, dict[str, Any]], Awaitable[None]]


@dataclass(slots=True)
class ClientConfig:
    # camoufox spoofs a full fingerprint; the plain playwright builds send an
    # honest one. Turnstile scores both, and the spoof is not automatically the
    # better score, so which one is used is a deployment decision.
    # Measured on a GitHub runner: camoufox reaches a token, chromium is refused
    # with Turnstile error 600010, firefox never finishes the challenge.
    backend: str = "camoufox"        # camoufox | chromium | firefox
    block_webgl: bool = False
    webgl_mode: str = "software"
    prefs_profile: str = "current"
    render_mode: str = "own"
    block_ads: bool = True
    close_popunders: bool = True
    headless: Any = "virtual"        # "virtual" | True | False
    humanize: Any = True
    locale: str = "vi-VN"
    # fpgen's predicate for a multi-value list yields no candidates in the
    # installed generator (InvalidConstraints: no possible values for "os"),
    # so the OS is pinned to one value or left to the generator.
    os_list: str | None = None
    proxy: Optional[dict[str, str]] = None
    geoip: bool = False
    turnstile_timeout: float = 90.0
    job_timeout: float = 720.0
    poll_floor: float = 3.0


class Client:
    def __init__(self, config: ClientConfig | None = None) -> None:
        self.cfg = config or ClientConfig()
        self._cm: AsyncCamoufox | None = None
        self._pw: Any = None
        self._browser: Any = None
        self._page: Any = None
        # Requests the browser refused to make. uBlock Origin (bundled with
        # camoufox) blocks parts of challenges.cloudflare.com, which leaves
        # window.turnstile undefined and the widget blank; recording the failure
        # is what turns "no token" into a diagnosable line.
        self._blocked: list[str] = []
        self._kept: list[str] = []
        self._blank_windows: list[Any] = []
        self._eval_seq = 0

    # ---------------------------------------------------------------- lifecycle
    async def start(self) -> None:
        if self.cfg.backend == "camoufox":
            await self._start_camoufox()
        else:
            await self._start_playwright()

        page = await self._browser.new_page()
        # Only the ad hosts are routed, and each one gets its own pattern.
        # A catch-all route was tried first and it broke the challenge:
        # Playwright intercepts, Firefox cancels the original channel and
        # re-issues the request, and the challenge endpoint reported
        # NS_BINDING_ABORTED and never produced a token. With per-host
        # patterns, Turnstile's own requests are never intercepted at all.
        if self.cfg.block_ads:
            for ad in AD_HOSTS:
                await page.route(f"**://{ad}/**", self._block_ad)
        if self.cfg.close_popunders:
            page.context.on("page", self._close_extra_page)
        await page.add_init_script(js.TURNSTILE_MIRROR)
        page.set_default_timeout(30_000)
        page.set_default_navigation_timeout(45_000)
        page.on("requestfailed", self._on_request_failed)
        self._page = page
        await self._load()
        log.info("browser ready (%s)", self.cfg.backend)

    async def _start_playwright(self) -> None:
        self._pw = await async_playwright().start()
        launcher = self._pw.chromium if self.cfg.backend == "chromium" else self._pw.firefox
        # Headful under Xvfb: a headless page reports visibilityState "hidden"
        # and has no focus, which Turnstile treats as a bot signal.
        options: dict[str, Any] = {"headless": self.cfg.headless is True}
        if self.cfg.backend == "chromium":
            options["args"] = ["--no-sandbox", "--disable-dev-shm-usage"]
        if self.cfg.proxy:
            options["proxy"] = self.cfg.proxy
        self._browser = await launcher.launch(**options)

    async def _start_camoufox(self) -> None:
        options: dict[str, Any] = {
            "headless": self.cfg.headless,
            "humanize": self.cfg.humanize,
            "locale": self.cfg.locale,
            # The Turnstile checkbox lives in a cross-origin iframe; without this
            # the click is refused by COOP and the widget can never be satisfied.
            "disable_coop": True,
            "enable_cache": True,
            # camoufox bundles uBlock Origin and enables it by default. Its
            # filter lists break Turnstile outright: api.js never loads, so
            # window.turnstile stays undefined and no token is ever issued.
            "exclude_addons": [DefaultAddons.UBO],
            "block_webgl": self.cfg.block_webgl or self.cfg.webgl_mode == "off",
            # Firefox's own protections are the second blocker, and the subtler
            # one. Enhanced Tracking Protection blocks the Turnstile iframe from
            # reading canvas ("Blocked ... third party from extracting canvas
            # data"), and network state partitioning puts that iframe in its own
            # userContext, so the challenge aborts, the iframe is torn down and
            # the widget retries forever without issuing a token. Turnstile needs
            # unpartitioned third-party storage and canvas access to work at all.
            "firefox_user_prefs": {
                **(LEGACY_PREFS if self.cfg.prefs_profile == "legacy" else TURNSTILE_PREFS),
                **WEBGL_PREFS.get(self.cfg.webgl_mode, {}),
            },
            # disable_coop is deliberate; silence camoufox's leak warning for it.
            "i_know_what_im_doing": True,
        }
        if self.cfg.os_list:
            options["os"] = self.cfg.os_list
        if self.cfg.proxy:
            options["proxy"] = self.cfg.proxy
            if self.cfg.geoip:
                options["geoip"] = True

        self._cm = AsyncCamoufox(**options)
        self._browser = await self._cm.__aenter__()

    async def close(self) -> None:
        page, self._page = self._page, None
        if page is not None:
            try:
                await page.close()
            except Exception:  # noqa: BLE001 - teardown must not mask the exit path
                pass
        cm, self._cm = self._cm, None
        browser, self._browser = self._browser, None
        if cm is not None:
            try:
                await cm.__aexit__(None, None, None)
            except Exception:  # noqa: BLE001
                pass
        elif browser is not None:
            try:
                await browser.close()
            except Exception:  # noqa: BLE001
                pass
        pw, self._pw = self._pw, None
        if pw is not None:
            try:
                await pw.stop()
            except Exception:  # noqa: BLE001
                pass

    async def restart(self) -> None:
        await self.close()
        await self.start()

    async def __aenter__(self) -> "Client":
        await self.start()
        return self

    async def __aexit__(self, *exc: Any) -> None:
        await self.close()

    # ------------------------------------------------------------------ internals
    async def _eval_main(self, body: str, arg: Any = None, timeout: float = 60.0) -> Any:
        """Run `body` as a function in the page's main world and return its value.

        page.evaluate runs in an isolated sandbox behind Xray wrappers, and
        Firefox refuses to iterate or hand a TypedArray across that boundary
        ("Accessing TypedArray data over Xrays is slow, and forbidden"). HMAC
        signing needs both, so the code goes in through a <script> element,
        which always executes in the main world on every backend. The result
        comes back as a JSON string on a data attribute.
        """
        page = self._page
        if page is None:
            raise BypassError("browser page is not open")

        self._eval_seq += 1
        attr = f"data-vn-{self._eval_seq}"
        payload = json.dumps(arg).replace("</", "<\\/")
        script = (
            "(function(){"
            f"const done=(v)=>document.documentElement.setAttribute({json.dumps(attr)},"
            "JSON.stringify(v===undefined?null:v));"
            "Promise.resolve()"
            f".then(()=>({body})({payload}))"
            ".then(done)"
            ".catch((e)=>done({__error:String((e&&e.message)||e)}));"
            "})();"
        )
        await page.evaluate(
            "([attr, code]) => {"
            "  const s = document.createElement('script');"
            "  s.textContent = code;"
            "  (document.head || document.documentElement).appendChild(s);"
            "  s.remove();"
            "}",
            [attr, script],
        )

        loop = asyncio.get_running_loop()
        deadline = loop.time() + timeout
        while loop.time() < deadline:
            raw = await page.get_attribute("html", attr)
            if raw:
                value = json.loads(raw)
                if isinstance(value, dict) and "__error" in value:
                    raise BypassError(f"in-page script failed: {value['__error']}")
                return value
            await asyncio.sleep(0.05)
        raise BypassError(f"in-page script did not finish in {timeout:.0f}s")

    async def _block_ad(self, route: Any) -> None:
        """Drop the popunder ad scripts, and nothing else.

        The page runs a popunder: on the first real click it loads a script
        from an ad host, and that script navigates the top frame to the
        advertiser. The Turnstile widget lives in the top frame, so the widget
        disappears and the failure looks like a broken captcha.

        A top-frame navigation guard cannot live at this layer without
        intercepting every request, and intercepting every request breaks the
        challenge (see _block_ad's caller). So the popunder is stopped at the
        source instead, and a page that still leaves vnbypass.com is detected
        in _turnstile_token and fails fast so the hop can reload.
        """
        try:
            host = (urllib.parse.urlsplit(route.request.url).hostname or "").lower()
            if not any(host == ad or host.endswith("." + ad) for ad in AD_HOSTS):
                # The pattern already limits this handler to ad hosts; the check
                # is a second line of defence so a pattern change can never
                # start aborting a challenge request.
                await route.continue_()
                return
            log.info("blocked ad request to %s", host)
            await route.abort()
        except Exception:  # noqa: BLE001 - a broken guard must not break the page
            pass

    def _close_extra_page(self, other: Any) -> None:
        """Close popunder tabs, but never a challenge window.

        Popunders open tabs that cost memory and do nothing for the job, so
        they are closed. A Turnstile interactive challenge can also open its
        own window, and killing that cancels the challenge-platform requests:
        the log showed four NS_BINDING_ABORTED on challenges.cloudflare.com
        with window.turnstile never initialising. So the decision waits for the
        window to settle, then keeps anything on a challenge host.
        """
        async def decide() -> None:
            try:
                await asyncio.sleep(2.5)
                if other is self._page or other.is_closed():
                    return
                parts = urllib.parse.urlsplit(other.url or "")
                host = (parts.hostname or "").lower()
                if self._is_challenge_window(host, parts.path):
                    log.info("kept challenge window on %s", host)
                    self._kept.append(host)
                    return
                if not host:
                    # A challenge popup can sit on about:blank before it
                    # navigates; keep a few, but do not let popunders pile up.
                    if len(self._blank_windows) < MAX_BLANK_WINDOWS:
                        self._blank_windows.append(other)
                        log.info("kept blank window (%d/%d)", len(self._blank_windows), MAX_BLANK_WINDOWS)
                        return
                await other.close()
                log.info("closed popunder window on %s", host or "about:blank")
            except Exception:  # noqa: BLE001 - cleanup must never raise
                pass

        try:
            asyncio.get_running_loop().create_task(decide())
        except Exception:  # noqa: BLE001
            pass

    @staticmethod
    def _is_challenge_window(host: str, path: str) -> bool:
        if host.endswith(CHALLENGE_HOSTS):
            return True
        return bool(host) and path.startswith(CHALLENGE_PATHS)

    def _on_request_failed(self, request: Any) -> None:
        try:
            url = request.url
            if "cloudflare" not in url and "turnstile" not in url:
                return
            self._blocked.append(f"{getattr(request, 'failure', '')} {url[:100]}")
            del self._blocked[:-5]
        except Exception:  # noqa: BLE001 - a diagnostic hook must never raise
            pass

    async def _load(self) -> None:
        if self._page is None:
            raise BypassError("browser page is not open")
        for attempt in range(3):
            try:
                await self._page.goto(BASE, wait_until="domcontentloaded")
                return
            except Exception as exc:  # noqa: BLE001 - retry a dead navigation
                log.warning("goto failed (%s/3): %s", attempt + 1, exc)
                await asyncio.sleep(2 + attempt * 2)
        raise BypassError("could not load vnbypass.com")

    async def _click_checkbox(self) -> None:
        """Click the Turnstile checkbox.

        A managed challenge from a datacenter IP is interactive, so nothing
        happens until the box is ticked. Two paths: a real mouse click at the
        checkbox position (indistinguishable from a user) and a frame-locator
        click as fallback when the geometry is not available yet.
        """
        page = self._page
        if page is None:
            return
        try:
            widget = await page.query_selector("#turnstileWidget")
            box = await widget.bounding_box() if widget else None
            if box and box["width"] > 20 and box["height"] > 20:
                x = box["x"] + 30
                y = box["y"] + box["height"] / 2
                await page.mouse.move(x, y, steps=14)
                await page.mouse.click(x, y)
                log.info("clicked turnstile checkbox at (%.0f, %.0f)", x, y)
                return
        except Exception as exc:  # noqa: BLE001 - geometry is best effort
            log.debug("mouse click failed: %s", exc)
        try:
            await page.frame_locator(CHALLENGE_FRAME).locator("body").click(
                position={"x": 30, "y": 30}, timeout=4000
            )
            log.info("clicked turnstile checkbox via frame locator")
        except Exception:  # noqa: BLE001 - widget may already be past this stage
            pass

    async def _render_turnstile(self) -> dict[str, Any]:
        """Render the widget ourselves instead of trusting the page's loader."""
        assert self._page is not None
        try:
            verdict = await self._eval_main(js.RENDER, {"mode": self.cfg.render_mode}) or {}
        except Exception as exc:  # noqa: BLE001
            return {"ok": False, "reason": "evaluate-failed", "detail": str(exc)}
        log.info("turnstile render: %s", verdict)
        return verdict

    async def _turnstile_token(
        self,
        on_progress: ProgressHandler | None = None,
        verdict: dict[str, Any] | None = None,
    ) -> str:
        """Wait for the widget to hand the page a token."""
        assert self._page is not None
        loop = asyncio.get_running_loop()
        deadline = loop.time() + self.cfg.turnstile_timeout
        started = loop.time()
        clicked = 0
        tick = 0
        while loop.time() < deadline:
            current = urllib.parse.urlsplit(self._page.url).hostname or ""
            if current and not current.endswith(SITE_HOSTS):
                # Someone navigated away; the widget is gone with it. Fail now so
                # the hop retry can reload instead of waiting out the timeout.
                raise BypassError(f"page left vnbypass.com for {current}")
            # The widget's own hidden input is the authoritative copy; the DOM
            # attribute is a mirror that can lag or miss a write entirely.
            try:
                token = await self._eval_main(js.TURNSTILE_INPUT) or ""
            except Exception:  # noqa: BLE001
                token = ""
            if not token:
                token = await self._page.get_attribute("html", "data-ts-token") or ""
            if token:
                return token
            waited = loop.time() - started
            if waited // 5 > tick:
                tick = int(waited // 5)
                await _emit(on_progress, "turnstile", waited=int(waited))
            # The widget sits still until the box is ticked; retry a few times
            # because the iframe is injected a moment after render().
            if waited > 6 * (clicked + 1) and clicked < 5:
                clicked += 1
                await self._click_checkbox()
            await asyncio.sleep(1.0)

        state: dict[str, Any] = {}
        try:
            state = await self._eval_main(js.STATE) or {}
        except Exception:  # noqa: BLE001
            pass
        if self._blocked:
            state["blocked"] = list(self._blocked)
        if self._kept:
            state["keptWindows"] = list(self._kept)
        if verdict:
            state["render"] = verdict
        raise BypassError(
            f"turnstile produced no token in {self.cfg.turnstile_timeout:.0f}s: {state}"
        )

    async def _v3_token(self) -> str:
        """reCAPTCHA v3 token. Optional for the server; empty when unavailable."""
        assert self._page is not None
        try:
            await self._eval_main(js.V3_TOKEN)
        except Exception as exc:  # noqa: BLE001
            log.info("v3 injection failed: %s", exc)
            return ""
        loop = asyncio.get_running_loop()
        deadline = loop.time() + 12
        while loop.time() < deadline:
            token = await self._page.get_attribute("html", "data-v3-token")
            if token:
                return token
            await asyncio.sleep(0.5)
        return ""

    # ---------------------------------------------------------------------- flow
    async def bypass(
        self,
        url: str,
        on_captcha: CaptchaHandler | None = None,
        on_progress: ProgressHandler | None = None,
    ) -> Result:
        assert self._page is not None
        # A Turnstile token is single-use: reload to get a fresh widget state.
        await _emit(on_progress, "load")
        await self._load()

        await _emit(on_progress, "turnstile")
        # Our own render is a fast path, not the only path: the page loads its own
        # Turnstile copy and renders into the same host, and that is the one that
        # succeeds under camoufox (window.turnstile is briefly undefined while
        # api.js is still in flight). So a failed render is reported, not fatal.
        verdict = await self._render_turnstile()
        log.info("widget: %s", verdict)
        turnstile = await self._turnstile_token(on_progress, verdict)
        await _emit(on_progress, "v3")
        v3 = await self._v3_token()
        log.info(
            "tokens: turnstile=%d chars, v3=%d chars (render=%s)",
            len(turnstile), len(v3), verdict.get("reason", "ok"),
        )

        await _emit(on_progress, "submit")
        submitted = await self._eval_main(
            js.SUBMIT,
            {"url": url, "turnstileToken": turnstile, "captchaV3Token": v3},
        )
        data = (submitted or {}).get("data") or {}
        http = (submitted or {}).get("http", 0)

        if http == 429:
            wait = _wait_seconds(data.get("message", ""))
            raise RateLimited(wait, data.get("message") or "rate limited")
        if http == 400:
            return Result(status="error", message=data.get("message") or "URL rejected", elapsed="0.00")

        if data.get("status") == "success" and data.get("result"):
            return _from_payload(data)

        job_id, job_token = data.get("jobId"), data.get("token")
        if http != 202 or not job_id or not job_token:
            return Result(
                status="error",
                message=data.get("message") or f"submission refused (HTTP {http})",
                elapsed=data.get("time", "0.00"),
                supported_url=data.get("supportedUrl", ""),
            )

        poll = max(self.cfg.poll_floor, float(data.get("poll", 4000)) / 1000.0)
        await _emit(on_progress, "queued", poll=poll)
        return await self._await_job(job_id, job_token, poll, on_captcha, on_progress)

    async def _await_job(
        self,
        job_id: str,
        job_token: str,
        poll: float,
        on_captcha: CaptchaHandler | None,
        on_progress: ProgressHandler | None = None,
    ) -> Result:
        assert self._page is not None
        loop = asyncio.get_running_loop()
        deadline = loop.time() + self.cfg.job_timeout
        failures = 0
        rounds = 0
        skipped = 0

        while loop.time() < deadline:
            await asyncio.sleep(poll)
            try:
                response = await self._eval_main(js.POLL, {"jobId": job_id, "token": job_token})
            except Exception as exc:  # noqa: BLE001 - page may have navigated or died
                failures += 1
                log.warning("poll failed (%d/10): %s", failures, exc)
                if failures >= 10:
                    raise BypassError("lost the page while polling the job")
                continue
            failures = 0

            payload = (response or {}).get("data") or {}
            status = payload.get("status")
            await _emit(on_progress, "poll", elapsed=int(loop.time() - deadline + self.cfg.job_timeout))

            if status == "success" and payload.get("result"):
                result = _from_payload(payload)
                result.captcha_rounds = rounds
                result.captcha_skipped = skipped
                return result

            if status == "error":
                result = _from_payload(payload)
                result.captcha_rounds = rounds
                result.captcha_skipped = skipped
                return result

            if status == "captcha":
                captcha = payload.get("captcha") or {}
                rounds += 1
                await _emit(on_progress, "captcha", kind=captcha.get("type", "?"))
                body = await self._answer_captcha(captcha, on_captcha)
                if body is None:
                    skipped += 1
                    body = {"skip": True}
                if skipped >= 3 and body == {"skip": True}:
                    return Result(
                        status="error",
                        message="Server kept asking for a captcha this bot cannot render.",
                        captcha_rounds=rounds,
                        captcha_skipped=skipped,
                    )
                try:
                    await self._eval_main(
                        js.ANSWER, {"jobId": job_id, "token": job_token, "body": body}
                    )
                    await _emit(on_progress, "answered", skip=body == {"skip": True})
                except Exception as exc:  # noqa: BLE001
                    log.warning("answer submission failed: %s", exc)

        raise BypassError(f"job {job_id} did not finish in {self.cfg.job_timeout:.0f}s")

    async def _answer_captcha(
        self, captcha: dict[str, Any], on_captcha: CaptchaHandler | None
    ) -> dict[str, Any] | None:
        if on_captcha is None:
            return None
        try:
            return await on_captcha(captcha)
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # noqa: BLE001 - a bad answer is not fatal, skip instead
            log.warning("captcha handler failed: %s", exc)
            return None


async def _emit(handler: ProgressHandler | None, stage: str, **detail: Any) -> None:
    if handler is None:
        return
    try:
        await handler(stage, detail)
    except Exception as exc:  # noqa: BLE001 - reporting must never kill the job
        log.debug("progress handler failed: %s", exc)


def _from_payload(payload: dict[str, Any]) -> Result:
    return Result(
        status=payload.get("status", "error"),
        result=payload.get("result", "") or "",
        message=payload.get("message", "") or "",
        elapsed=payload.get("time", "0.00") or "0.00",
        supported_url=payload.get("supportedUrl", "") or "",
        engine=payload.get("engine", "") or "",
        is_url=bool(payload.get("isUrl", True)),
    )


def _wait_seconds(message: str) -> int:
    """'Too many requests. Please wait 1 minute and try again!' -> 60"""
    digits = "".join(ch if ch.isdigit() else " " for ch in message).split()
    minutes = int(digits[0]) if digits else 1
    return max(30, min(600, minutes * 60))


def proxy_from_url(raw: str) -> dict[str, str]:
    """http://user:pass@host:port -> playwright proxy dict."""
    parts = urllib.parse.urlsplit(raw if "://" in raw else f"http://{raw}")
    if not parts.hostname:
        raise ValueError(f"bad proxy URL: {raw!r}")
    server = f"{parts.scheme or 'http'}://{parts.hostname}"
    if parts.port:
        server += f":{parts.port}"
    proxy = {"server": server}
    if parts.username:
        proxy["username"] = urllib.parse.unquote(parts.username)
    if parts.password:
        proxy["password"] = urllib.parse.unquote(parts.password)
    return proxy
