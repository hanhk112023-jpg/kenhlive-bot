#!/usr/bin/env python3
"""Telegram front end for the vnbypass API.

One browser, one job at a time. The worker holds the page; the update loop only
enqueues and resolves captcha futures, so a long bypass never blocks incoming
messages.
"""
from __future__ import annotations

import asyncio
import html
import logging
import os
import pathlib
import signal
import sys
import time
from dataclasses import dataclass, field
from typing import Any

from vnbypass import hosts, support, system
from vnbypass.mailbox import INBOX, RESULTS, Mailbox
from vnbypass.client import BypassError, Client, ClientConfig, RateLimited, Result, proxy_from_url
from vnbypass.tg import Conflict, Telegram, TelegramError

log = logging.getLogger("vnbot")

SUPPORTED_URL = "https://vnbypass.com/supported"
def _webapp_url() -> str:
    """Where the Mini App is served from.

    The tunnel's hostname changes on every restart, so it is written into the
    repository by the machine that runs the tunnel. The environment variable
    wins when it is set, which is how the workflow overrides it.
    """
    env = os.environ.get("WEBAPP_URL", "").strip()
    if env:
        return env
    try:
        text = (pathlib.Path(__file__).resolve().parent / "webapp" / "URL").read_text()
        return text.strip()
    except OSError:
        return ""

# Types the web UI renders but a Telegram chat cannot: coordinate picking and
# embedded reCAPTCHA widgets. These are skipped, which makes the server issue a
# fresh challenge.
UNRENDERABLE = {"countshapes", "pointclick", "recaptcha", "recaptcha_iframe", "audio"}
GRID_TYPES = {"grid3x3", "relational", "oddoneout", "iconrush", "spatial"}

HELP = (
    "<b>Vnbypass bot</b> · gửi link, nhận link đích\n\n"
    "<b>Lệnh</b>\n"
    "├ <code>/app</code> — mở Mini App\n"
    "├ <code>/support</code> [từ khoá] — danh sách link hỗ trợ\n"
    "├ <code>/check</code> &lt;url&gt; — kiểm tra không chạy bypass\n"
    "├ <code>/ping</code> — uptime và cấu hình máy\n"
    "├ <code>/status</code> — hàng đợi và job hiện tại\n"
    "└ <code>/id</code> — id Telegram\n\n"
    f"<b>Hỗ trợ</b> {support.PLATFORM_COUNT} nền tảng · {support.DOMAIN_COUNT} domain. "
    "Mọi link đều được thử. Nếu kết quả vẫn là link rút gọn đã biết, bot tự "
    "chạy tiếp tối đa 3 lượt."
)

COMMANDS: tuple[tuple[str, str], ...] = (
    ("start", "Bắt đầu"),
    ("app", "Mở Mini App"),
    ("help", "Hướng dẫn sử dụng"),
    ("support", "Xem danh sách link được hỗ trợ"),
    ("check", "Kiểm tra một link có được hỗ trợ không"),
    ("ping", "Thời gian hoạt động và cấu hình máy"),
    ("status", "Trạng thái bot và hàng đợi"),
    ("id", "Lấy id Telegram của bạn"),
)

SHORT_DESCRIPTION = "Bypass link rút gọn: link4m, linkvertise, lootlabs, rekonise…"
DESCRIPTION = (
    "Gửi một link bị khoá, bot trả về link đích. Bot kiểm tra host có nằm trong danh sách "
    "hỗ trợ trước khi chạy, và tự chạy tiếp nếu kết quả vẫn là một link rút gọn đã biết."
)


@dataclass(slots=True)
class Config:
    token: str
    allowed: set[int] = field(default_factory=set)
    proxy: str | None = None
    headless: Any = "virtual"
    backend: str = "camoufox"
    os_list: str | None = None
    block_webgl: bool = False
    webgl_mode: str = "accel"
    prefs_profile: str = "legacy"
    render_mode: str = "own"
    close_popunders: bool = True
    geoip: bool = False
    min_interval: float = 6.0
    user_cooldown: float = 20.0
    max_runtime: float = 340 * 60
    job_timeout: float = 720.0
    turnstile_timeout: float = 90.0
    queue_size: int = 8
    max_hops: int = 3
    # The Mini App and the bot share the repository as a mailbox. The app
    # writes a link into webapp/inbox.json, the bot picks it up and writes the
    # outcome into webapp/results.json.
    mailbox_repo: str = ""
    mailbox_token: str = ""
    mailbox_gist: str = ""

    @classmethod
    def from_env(cls) -> "Config":
        token = os.environ.get("TELEGRAM_BOT_TOKEN", "").strip()
        if not token:
            raise SystemExit("TELEGRAM_BOT_TOKEN is not set")

        raw_allowed = os.environ.get("ALLOWED_USERS", "").replace(" ", "")
        allowed = {int(part) for part in raw_allowed.split(",") if part.lstrip("-").isdigit()}

        headless_raw = os.environ.get("CAMOUFOX_HEADLESS", "virtual").strip().lower()
        headless: Any = {"virtual": "virtual", "true": True, "false": False}.get(headless_raw, "virtual")

        return cls(
            token=token,
            allowed=allowed,
            proxy=os.environ.get("PROXY_URL", "").strip() or None,
            headless=headless,
            backend=os.environ.get("BROWSER_BACKEND", "camoufox").strip().lower(),
            os_list=os.environ.get("CAMOUFOX_OS", "").strip().lower() or None,
            block_webgl=os.environ.get("CAMOUFOX_BLOCK_WEBGL", "0") == "1",
            webgl_mode=os.environ.get("CAMOUFOX_WEBGL_MODE", "accel").strip() or "accel",
            prefs_profile=os.environ.get("CAMOUFOX_PREFS", "legacy").strip() or "legacy",
            render_mode=os.environ.get("CAMOUFOX_RENDER", "own").strip() or "own",
            close_popunders=os.environ.get("VN_CLOSE_POPUNDERS", "1") == "1",
            geoip=os.environ.get("CAMOUFOX_GEOIP", "0") == "1",
            min_interval=float(os.environ.get("MIN_SUBMIT_INTERVAL", "6")),
            user_cooldown=float(os.environ.get("USER_COOLDOWN", "20")),
            max_runtime=float(os.environ.get("MAX_RUNTIME_MINUTES", "340")) * 60,
            job_timeout=float(os.environ.get("JOB_TIMEOUT_SECONDS", "720")),
            turnstile_timeout=float(os.environ.get("TURNSTILE_TIMEOUT_SECONDS", "90")),
            queue_size=int(os.environ.get("QUEUE_SIZE", "8")),
            max_hops=max(1, int(os.environ.get("MAX_CHAIN_HOPS", "3"))),
            mailbox_repo=os.environ.get("MAILBOX_REPO", "").strip(),
            mailbox_token=os.environ.get("MAILBOX_TOKEN", "").strip(),
            mailbox_gist=os.environ.get("MAILBOX_GIST", "").strip(),
        )


class _NullProgress:
    """A progress sink for jobs that have no chat to report to."""

    hop = 1
    max_hops = 1
    chain: list[str] = []
    started = 0.0
    on_stage = None

    async def start(self, url: str, note: str = "") -> None:
        return None

    async def set_hop(self, hop: int, url: str) -> None:
        return None

    async def update(self, stage: str, detail: dict[str, Any]) -> None:
        if self.on_stage:
            self.on_stage(stage, detail)
        return None

    async def note(self, text: str) -> None:
        if self.on_stage:
            self.on_stage("note", {"text": text})
        return None

    async def finish(self, text: str, markup: dict | None = None) -> None:
        return None

    def brief(self) -> str:
        return ""


@dataclass(slots=True)
class Job:
    user_id: int
    chat_id: int
    url: str
    enqueued_at: float
    note: str = ""


STAGES: dict[str, tuple[str, str]] = {
    "start": ("◌", "Chuẩn bị"),
    "load": ("◍", "Nạp trang"),
    "v3": ("◇", "reCAPTCHA v3"),
    "turnstile": ("◈", "Cloudflare Turnstile"),
    "submit": ("↗", "Gửi yêu cầu"),
    "queued": ("↘", "Server nhận job"),
    "poll": ("◐", "Server đang xử lý"),
    "captcha": ("✦", "Cần captcha"),
    "answered": ("↩", "Đã nộp đáp án"),
    "retry": ("⟳", "Thử lại"),
}


class Progress:
    """One editable status message per job.

    Telegram rate-limits edits per chat, so renders are throttled; the final
    edit is never throttled and always lands.
    """

    MIN_GAP = 2.5

    def __init__(self, tg: Telegram, chat_id: int, max_hops: int) -> None:
        self.tg = tg
        self.chat_id = chat_id
        self.max_hops = max_hops
        self.message_id: int | None = None
        self.hop = 1
        self.chain: list[str] = []
        self.stage = "start"
        self.detail: dict[str, Any] = {}
        self.note_text = ""
        self._last_render = 0.0
        self._last_text = ""
        self.started = time.time()

    async def start(self, url: str, note: str = "") -> None:
        self.chain = [_short_host(url)]
        self.note_text = note
        try:
            sent = await self.tg.send_message(self.chat_id, self._compose())
            self.message_id = sent.get("message_id")
            self._last_render = time.time()
            self._last_text = self._compose()
        except TelegramError as exc:
            log.warning("status message failed: %s", exc)

    async def set_hop(self, hop: int, url: str) -> None:
        self.hop = hop
        host = _short_host(url)
        if host and (not self.chain or self.chain[-1] != host):
            self.chain.append(host)
        await self._render(force=True)

    async def update(self, stage: str, detail: dict[str, Any]) -> None:
        self.stage = stage
        self.detail = detail
        self.note_text = ""
        await self._render()

    async def note(self, text: str) -> None:
        self.note_text = text
        await self._render(force=True)

    async def finish(self, text: str, markup: dict | None = None) -> None:
        self._last_text = text
        await self._edit(text, markup)

    def brief(self) -> str:
        icon, label = STAGES.get(self.stage, ("·", self.stage))
        host = self.chain[-1] if self.chain else "?"
        return f"bước {self.hop}/{self.max_hops} · {host} · {label}"

    def _compose(self) -> str:
        icon, label = STAGES.get(self.stage, ("·", self.stage))
        detail = ""
        if self.stage == "turnstile" and "waited" in self.detail:
            detail = f" ({self.detail['waited']}s)"
        elif self.stage == "poll" and "elapsed" in self.detail:
            detail = f" ({self.detail['elapsed']}s)"
        elif self.stage == "captcha":
            detail = f" ({self.detail.get('kind', '?')})"

        elapsed = int(time.time() - self.started)
        percent = min(100, round(self.hop / self.max_hops * 100))
        site = self.chain[0] if self.chain else "—"
        lines = [
            f"⚡ <b>BYPASS</b> {_pace(elapsed)} {elapsed}s",
            f"├ Site: <code>{html.escape(site)}</code>",
            f"├ Tiến trình: <code>{_stage_bar(self.hop, self.max_hops)}</code> {percent}% · {self.hop}/{self.max_hops}",
            f"└ Trạng thái: {icon} {html.escape(label)}{detail}",
        ]
        if len(self.chain) > 1:
            lines.append("")
            lines.append("<code>" + " → ".join(html.escape(h) for h in self.chain) + "</code>")
        if self.note_text:
            lines.append(f"<i>{html.escape(self.note_text)}</i>")
        return "\n".join(lines)

    async def _render(self, force: bool = False) -> None:
        now = time.time()
        if not force and now - self._last_render < self.MIN_GAP:
            return
        text = self._compose()
        if text == self._last_text:
            return
        self._last_render = now
        self._last_text = text
        await self._edit(text)

    async def _edit(self, text: str, markup: dict | None = None) -> None:
        if self.message_id is None:
            return
        try:
            await self.tg.edit_message(self.chat_id, self.message_id, text, markup)
        except TelegramError as exc:
            log.debug("status edit failed: %s", exc)


def _chunk(text: str, size: int = 3800) -> list[str]:
    """Split a message on line boundaries. Telegram caps a message at 4096."""
    if len(text) <= size:
        return [text]
    chunks: list[str] = []
    current: list[str] = []
    length = 0
    for line in text.split("\n"):
        if length + len(line) + 1 > size and current:
            chunks.append("\n".join(current))
            current, length = [], 0
        current.append(line)
        length += len(line) + 1
    if current:
        chunks.append("\n".join(current))
    return chunks


def _short_host(url: str) -> str:
    return support.host_of(url) or url[:40]


def _pace(elapsed: int) -> str:
    """A small moving marker so a live status message does not look frozen."""
    return ("·", "∙", "•", "●")[elapsed % 4]


def _stage_bar(hop: int, maximum: int, width: int = 10) -> str:
    """A compact progress bar: the first hop already reads as work in progress."""
    done = max(1, min(width, round(hop / maximum * width)))
    return "█" * done + "░" * (width - done)


def _webapp_buttons(url: str) -> dict:
    """An inline button that opens the Mini App right inside the chat."""
    return {"inline_keyboard": [[{"text": "⚡ Mở Mini App", "web_app": {"url": url}}]]}


def _support_buttons(url: str = SUPPORTED_URL) -> dict:
    """A single button for the supported-sites page on an error result."""
    return {"inline_keyboard": [[{"text": "📖 Danh sách hỗ trợ", "url": url}]]}


class App:
    def __init__(self, cfg: Config, client: Client, tg: Telegram) -> None:
        self.cfg = cfg
        self.client = client
        self.tg = tg
        self.queue: asyncio.Queue[Job] = asyncio.Queue(maxsize=cfg.queue_size)
        self.stop = asyncio.Event()
        self._pending_captcha: dict[int, asyncio.Future] = {}
        self._active: set[int] = set()
        self._last_submit = 0.0
        self._last_user: dict[int, float] = {}
        self._started = time.time()
        self._jobs_done = 0
        self._busy = False
        self._progress: Progress | None = None
        # Where the Mini App lives, for the inline button. Read once at
        # startup: the tunnel hostname changes rarely and the button is sent
        # per message, so a stale value is not worth a reload.
        self._webapp = _webapp_url()
        self._greeted: dict[int, bool] = {}
        # The Mini App cannot reach the vnbypass API from its own origin, so
        # the bot is the one that does the work. They pass links through the
        # gist: the app writes the inbox, the bot reads it and writes the
        # outcome to the results file.
        self._mailbox = (
            Mailbox(cfg.mailbox_repo, token=cfg.mailbox_token, gist=cfg.mailbox_gist)
            if cfg.mailbox_gist and cfg.mailbox_token
            else None
        )
        self._mailbox_seen: dict[str, float] = {}
        log.info(
            "mailbox %s (gist=%r token=%s)",
            "on" if self._mailbox else "OFF",
            cfg.mailbox_gist,
            "yes" if cfg.mailbox_token else "no",
        )

    # ------------------------------------------------------------------- runtime
    async def run(self) -> None:
        for sig in (signal.SIGINT, signal.SIGTERM):
            try:
                asyncio.get_running_loop().add_signal_handler(sig, self.stop.set)
            except NotImplementedError:
                pass

        worker = asyncio.create_task(self._worker(), name="worker")
        mailbox_task = (
            asyncio.create_task(self._mailbox_poll(), name="mailbox")
            if self._mailbox
            else None
        )
        log.info("bot up, queue=%d, runtime cap=%.0f min", self.cfg.queue_size, self.cfg.max_runtime / 60)
        try:
            await self._updates()
        finally:
            self.stop.set()
            worker.cancel()
            if mailbox_task is not None:
                mailbox_task.cancel()
            for future in self._pending_captcha.values():
                if not future.done():
                    future.cancel()
            try:
                await worker
            except asyncio.CancelledError:
                pass
            await self.client.close()
            log.info("stopped after %d jobs", self._jobs_done)

    async def _updates(self) -> None:
        offset = 0
        while not self.stop.is_set():
            if time.time() - self._started > self.cfg.max_runtime:
                log.info("runtime cap reached")
                return
            try:
                updates = await self.tg.get_updates(offset, timeout=50)
            except Conflict:
                log.error("another poller is running for this token; backing off")
                await asyncio.sleep(15)
                continue
            except (TelegramError, asyncio.TimeoutError) as exc:
                log.warning("getUpdates: %s", exc)
                await asyncio.sleep(5)
                continue

            for update in updates:
                offset = max(offset, update["update_id"] + 1)
                try:
                    await self._dispatch(update)
                except Exception:  # noqa: BLE001 - one bad update must not kill the loop
                    log.exception("update %s failed", update.get("update_id"))

    async def _dispatch(self, update: dict[str, Any]) -> None:
        if message := update.get("message"):
            await self._on_message(message)
        elif callback := update.get("callback_query"):
            await self._on_callback(callback)

    # ------------------------------------------------------------------- messages
    async def _on_message(self, message: dict[str, Any]) -> None:
        chat_id = message["chat"]["id"]
        user_id = message["from"]["id"]
        # The Telegram Web App submits links with button.sendData(); Telegram
        # delivers them as a service message with web_app_data, not as text.
        web_app = message.get("web_app_data")
        text = (str(web_app.get("data") or "").strip() if isinstance(web_app, dict)
                else (message.get("text") or "").strip())

        if not self._allowed(user_id):
            await self.tg.send_message(chat_id, "Bot này không mở công khai. Gửi /id để lấy id của bạn.")
            return

        if not text:
            await self.tg.send_message(chat_id, "Chỉ nhận link dạng văn bản.")
            return

        pending = self._pending_captcha.get(user_id)
        if pending and not pending.done():
            pending.set_result(text)
            return

        if text.startswith("/"):
            await self._on_command(chat_id, user_id, text)
            return

        if self._webapp and not self._greeted.get(user_id):
            # The menu button only shows in chats the user opened with the
            # bot, and a first link is exactly when the Mini App is useful.
            self._greeted[user_id] = True
            await self.tg.send_message(
                chat_id,
                "⚡ Mở <b>Mini App</b> để dán link và giải captcha ngay trong app.",
                _webapp_buttons(self._webapp),
            )

        if isinstance(message.get("web_app_data"), dict):
            # The Mini App sent this link. It is handed to the mailbox so the
            # same worker runs it, and the app finds the outcome under its own
            # user id.
            await self._submit_app_link(user_id, text)
            return

        await self._submit_link(chat_id, user_id, text)

    async def _on_command(self, chat_id: int, user_id: int, text: str) -> None:
        command, _, argument = text.partition(" ")
        command = command.split("@")[0].lower()
        argument = argument.strip()

        if command == "/app":
            if not self._webapp:
                await self.tg.send_message(chat_id, "Mini App chưa sẵn sàng. Thử lại sau ít phút.")
                return
            await self.tg.send_message(
                chat_id,
                "⚡ <b>Mini App</b> — dán link vào, giải captcha ngay trong app.",
                _webapp_buttons(self._webapp),
            )
            return
        if command in ("/start", "/help"):
            markup = _webapp_buttons(self._webapp) if self._webapp else None
            await self.tg.send_message(chat_id, HELP, markup)
        elif command == "/id":
            await self.tg.send_message(chat_id, f"user id: <code>{user_id}</code>\nchat id: <code>{chat_id}</code>")
        elif command == "/check":
            if not argument:
                await self.tg.send_message(chat_id, "Dùng: <code>/check https://link4m.org/go/xxxx</code>")
                return
            await self.tg.send_message(chat_id, self._check_text(argument))
        elif command in ("/support", "/supported"):
            for chunk in _chunk(self._supported_text(argument)):
                await self.tg.send_message(chat_id, chunk)
        elif command == "/ping":
            await self.tg.send_message(chat_id, self._ping_text())
        elif command == "/status":
            await self.tg.send_message(chat_id, self._status_text())
        else:
            await self.tg.send_message(chat_id, "Không rõ lệnh. /help để xem.")

    async def _on_callback(self, callback: dict[str, Any]) -> None:
        data = callback.get("data") or ""
        user_id = callback["from"]["id"]
        chat_id = callback["message"]["chat"]["id"]
        await self.tg.answer_callback(callback["id"])

        if not self._allowed(user_id):
            return
        # Buttons from an older deployment: the confirmation gate is gone, so the
        # only thing left to do is point the user back at the input.
        await self.tg.send_message(chat_id, "Nút này không còn dùng. Gửi lại link là bot chạy luôn.")

    # ---------------------------------------------------------------------- jobs
    async def _submit_link(self, chat_id: int, user_id: int, raw: str) -> None:
        url = support.normalize(raw)
        if not support.valid_url(url):
            await self.tg.send_message(chat_id, "Link không hợp lệ. Cần dạng <code>https://…</code>")
            return

        # No gate. The published list is what /supported shows, not a whitelist:
        # the site itself says links from elsewhere often work, and the server is
        # the only authority on what it can resolve.
        match = support.lookup(url)
        note = f"{match.platforms[0]} · {match.engine}" if match.known else f"{match.host} · ngoài danh sách"
        await self._enqueue(chat_id, user_id, url, note=note)

    async def _submit_app_link(self, user_id: int, url: str) -> None:
        """Hand a Mini App link to the mailbox worker."""
        if self._mailbox is None:
            await self.tg.send_message(
                user_id, "Mini App chưa sẵn sàng. Thử lại sau ít phút."
            )
            return
        entry = await asyncio.to_thread(
            self._mailbox.add_request, str(user_id), url
        )
        if not entry:
            await self.tg.send_message(
                user_id, "Chưa gửi được link. Thử lại sau ít phút."
            )
            return
        log.info("app link from %s: %s", user_id, url)

    async def _enqueue(self, chat_id: int, user_id: int, url: str, note: str = "") -> None:
        if user_id in self._active:
            await self.tg.send_message(chat_id, "Bạn còn một link đang chạy. Đợi xong đã.")
            return
        cooldown = self.cfg.user_cooldown - (time.time() - self._last_user.get(user_id, 0))
        if cooldown > 0:
            await self.tg.send_message(chat_id, f"Chờ thêm {cooldown:.0f}s rồi gửi lại.")
            return
        if self.queue.full():
            await self.tg.send_message(chat_id, "Hàng đợi đầy. Thử lại sau ít phút.")
            return

        await self.queue.put(
            Job(user_id=user_id, chat_id=chat_id, url=url, enqueued_at=time.time(), note=note)
        )
        position = self.queue.qsize()
        suffix = f" · {note}" if note else ""
        # When the worker is idle the job starts at once and the live status
        # message is the ack; a second "queued" message would just be noise.
        if position > 1 or self._busy:
            await self.tg.send_message(chat_id, f"Đã xếp hàng (vị trí {position}){suffix}.")

    async def _mailbox_poll(self) -> None:
        """Pick up links the Mini App left in the inbox and run them.

        The app writes one entry per user into the inbox file. Each entry is
        run through the same bypass the Telegram path uses, and the outcome
        goes back into the results file, which the app polls over plain
        HTTPS. Nothing secret reaches the browser.
        """
        assert self._mailbox is not None
        log.info("mailbox polling %s", self.cfg.mailbox_repo)
        while not self.stop.is_set():
            try:
                inbox = await asyncio.to_thread(self._mailbox.read, INBOX)
            except Exception as exc:  # noqa: BLE001 - a mailbox hiccup is not fatal
                log.warning("mailbox read failed: %s", exc)
                inbox = {}
            if inbox:
                log.info("mailbox has %d entr%s", len(inbox), "y" if len(inbox) == 1 else "ies")

            for key, entry in list(inbox.items()):
                if not isinstance(entry, dict):
                    continue
                url = str(entry.get("url") or "").strip()
                if not url:
                    continue
                marker = f"{key}:{entry.get('id') or url}"
                if marker in self._mailbox_seen:
                    continue
                self._mailbox_seen[marker] = time.time()
                # Do not run two app jobs at once: the browser is single
                # threaded and the Telegram queue may also be busy.
                if self._busy or not self.queue.empty():
                    self._mailbox_seen.pop(marker, None)
                    continue
                asyncio.create_task(self._run_mailbox_job(key, url))

            # Forget markers older than an hour so the dict stays small.
            cutoff = time.time() - 3600
            self._mailbox_seen = {
                k: v for k, v in self._mailbox_seen.items() if v > cutoff
            }
            await asyncio.sleep(8)

    async def _run_mailbox_job(self, key: str, url: str) -> None:
        """Run one app-submitted link and publish the outcome."""
        assert self._mailbox is not None
        log.info("mailbox job %s: %s", key, url)
        self._busy = True
        try:
            progress = _NullProgress()
            progress.on_stage = lambda stage, detail: log.info(
                "app job %s: %s %s", key, stage, detail if stage == "note" else ""
            )
            result = await self._run_hop(
                Job(0, 0, url, time.time()), url, progress, on_captcha=False
            )
            payload: dict[str, Any] = {
                "status": result.status,
                "url": url,
            }
            if result.status == "success" and result.result:
                payload["result"] = result.result
                payload["elapsed"] = result.elapsed
                payload["engine"] = result.engine
                payload["isUrl"] = result.is_url
                payload["captchaRounds"] = result.captcha_rounds
            else:
                payload["message"] = result.message or "không bypass được"
                payload["supportedUrl"] = result.supported_url
            written = await asyncio.to_thread(self._mailbox.set_result, key, payload)
            log.info("mailbox job %s done: %s (written=%s)", key, payload.get("status"), written)
        except Exception as exc:  # noqa: BLE001 - one bad job must not stop the poll
            log.exception("mailbox job failed")
            try:
                await asyncio.to_thread(
                    self._mailbox.set_result,
                    key,
                    {"status": "error", "url": url, "message": f"lỗi nội bộ: {exc}"[:200]},
                )
            except Exception:  # noqa: BLE001 - the failure is already logged
                log.exception("could not publish the failure")
        finally:
            self._busy = False

    async def _worker(self) -> None:
        while not self.stop.is_set():
            job = await self.queue.get()
            self._active.add(job.user_id)
            try:
                await self._process(job)
            except asyncio.CancelledError:
                raise
            except Exception:  # noqa: BLE001 - worker must survive a single job
                log.exception("job failed")
                try:
                    await self.tg.send_message(job.chat_id, "Lỗi nội bộ khi xử lý link này.")
                except TelegramError:
                    pass
            finally:
                self._active.discard(job.user_id)
                self._last_user[job.user_id] = time.time()
                self._jobs_done += 1
                self.queue.task_done()

    async def _process(self, job: Job) -> None:
        progress = Progress(self.tg, job.chat_id, self.cfg.max_hops)
        self._progress = progress
        self._busy = True
        await progress.start(job.url, job.note)

        chain: list[tuple[str, Result]] = []
        visited = {job.url}
        url = job.url
        error = ""
        try:
            for hop in range(1, self.cfg.max_hops + 1):
                await progress.set_hop(hop, url)
                result = await self._run_hop(job, url, progress)
                if result is None:
                    error = error or "không có phản hồi từ server"
                    break
                chain.append((url, result))

                nxt = self._next_hop(result, visited)
                if nxt is None:
                    break
                log.info("hop %d: %s -> %s", hop, url, nxt)
                url = nxt
                visited.add(nxt)
        finally:
            self._busy = False
            self._progress = None

        markup = (
            _support_buttons(chain[-1][1].supported_url)
            if chain and chain[-1][1].supported_url and chain[-1][1].status != "success"
            else None
        )
        await progress.finish(self._format_chain(job, chain, error), markup)

    # Turnstile on a datacenter IP is a coin toss, and a rejected token comes
    # back as a plain error rather than an exception. Both are worth another
    # page, so the hop gets three tries before the user sees a failure.
    MAX_HOP_ATTEMPTS = 3
    RETRYABLE = (
        "Browser verification failed",
        "turnstile",
        "Invalid or expired request session",
        # The upstream site ran out of time on its own. A fresh page and a
        # fresh token usually get another attempt through.
        "quá thời gian",
        "Timeout",
        "timeout",
    )

    async def _run_hop(self, job: Job, url: str, progress: Progress,
                       on_captcha: bool = True) -> Result | None:
        """One bypass attempt, retried on the failures that a fresh page fixes.

        A transport failure comes back as an error Result rather than None so
        the reason reaches the user instead of dying in the progress message.
        """
        last: Result | None = None
        for attempt in range(self.MAX_HOP_ATTEMPTS):
            await self._throttle()
            try:
                handler = (
                    (lambda captcha: self._ask_captcha(job.chat_id, job.user_id, captcha))
                    if on_captcha else None
                )
                result = await self.client.bypass(
                    url,
                    on_captcha=handler,
                    on_progress=progress.update,
                )
            except RateLimited as exc:
                log.info("rate limited, sleeping %ss", exc.wait_seconds)
                await progress.note(f"server giới hạn tần suất, nghỉ {exc.wait_seconds}s")
                await asyncio.sleep(exc.wait_seconds)
                last = Result(status="error", message="server giới hạn tần suất, thử lại sau")
                await progress.update("retry", {})
                continue
            except BypassError as exc:
                log.warning("attempt %d failed: %s", attempt + 1, exc)
                await progress.note(str(exc)[:120])
                last = Result(status="error", message=str(exc))
                if attempt + 1 < self.MAX_HOP_ATTEMPTS:
                    try:
                        await self.client.restart()
                    except Exception:  # noqa: BLE001
                        log.exception("browser restart failed")
                    await progress.update("retry", {})
                continue

            if result.status == "success":
                return result
            last = result
            if not any(marker in (result.message or "") for marker in self.RETRYABLE):
                return result
            log.info("attempt %d rejected (%s), retrying", attempt + 1, (result.message or "")[:60])
            await progress.update("retry", {})
            try:
                await self.client.restart()
            except Exception:  # noqa: BLE001
                log.exception("browser restart failed")
        return last

    def _next_hop(self, result: Result, visited: set[str]) -> str | None:
        """Follow a result that is itself a supported shortener.

        The site chains: link4m can resolve to linkvertise, which resolves to
        the real file. Stopping at the first hop hands back a link the user
        still has to unlock by hand.
        """
        if result.status != "success" or not result.is_url or not result.result:
            return None
        nxt = support.normalize(result.result)
        if not support.valid_url(nxt) or nxt in visited:
            return None
        if not support.lookup(nxt).known:
            return None
        return nxt

    async def _throttle(self) -> None:
        gap = self.cfg.min_interval - (time.time() - self._last_submit)
        if gap > 0:
            await asyncio.sleep(gap)
        self._last_submit = time.time()

    # ------------------------------------------------------------------- captcha
    async def _ask_captcha(
        self, chat_id: int, user_id: int, captcha: dict[str, Any]
    ) -> dict[str, Any] | None:
        ctype = (captcha.get("type") or "").lower()
        if ctype in UNRENDERABLE:
            log.info("skipping captcha type %s", ctype)
            return None

        question = html.escape(str(captcha.get("question") or "Xác minh"))
        ttl = int(captcha.get("ttl") or 45)
        tiles = [t for t in (captcha.get("tiles") or []) if isinstance(t, str)]

        if ctype == "text_image":
            image = captcha.get("image") or ""
            if not image:
                return None
            try:
                await self.tg.send_photo(chat_id, image, caption=f"🔐 {question}\nNhập nội dung trong ảnh.")
            except TelegramError as exc:
                log.warning("captcha photo failed: %s", exc)
                return None
            hint = "Nhập chữ trong ảnh (hoặc /skip)."
        elif ctype in GRID_TYPES and tiles:
            try:
                await self.tg.send_album(
                    chat_id, tiles,
                    caption=f"🔐 {question}\nTrả lời bằng số thứ tự ảnh, cách nhau dấu cách (ví dụ: 1 4 7).",
                )
            except TelegramError as exc:
                log.warning("captcha album failed: %s", exc)
                return None
            hint = "Gửi số thứ tự ảnh (1-based), hoặc /skip."
        elif ctype == "order" and tiles:
            try:
                await self.tg.send_album(
                    chat_id, tiles,
                    caption=f"🔐 {question}\nGửi thứ tự đúng của các ảnh, ví dụ: 3 1 2.",
                )
            except TelegramError as exc:
                log.warning("captcha album failed: %s", exc)
                return None
            hint = "Gửi thứ tự các ảnh (1-based), hoặc /skip."
        else:
            log.info("captcha type %s not renderable here", ctype)
            return None

        await self.tg.send_message(chat_id, f"{hint}\nHết hạn sau {ttl}s — quá giờ server tự phát challenge mới.")

        loop = asyncio.get_running_loop()
        future: asyncio.Future = loop.create_future()
        # Keyed by user, not chat: a group chat and the DM are different ids but
        # the reply has to land on the future that is actually being awaited.
        self._pending_captcha[user_id] = future
        try:
            answer = await asyncio.wait_for(future, timeout=max(60.0, ttl + 45.0))
        except asyncio.TimeoutError:
            await self.tg.send_message(chat_id, "Hết giờ chờ captcha, bỏ qua lượt này.")
            return None
        finally:
            self._pending_captcha.pop(user_id, None)

        text = str(answer).strip()
        if not text or text.lower() in ("/skip", "skip", "-"):
            return None

        if ctype == "text_image":
            return {"answer": {"text": text[:60]}}

        numbers = [int(part) for part in text.replace(",", " ").split() if part.isdigit()]
        if not numbers:
            await self.tg.send_message(chat_id, "Không đọc được số. Bỏ qua captcha này.")
            return None
        if any(n < 1 or n > len(tiles) for n in numbers):
            await self.tg.send_message(chat_id, f"Số phải trong khoảng 1..{len(tiles)}. Bỏ qua.")
            return None
        if ctype == "order":
            return {"answer": [n - 1 for n in numbers]}
        return {"answer": sorted(n - 1 for n in numbers)}

    # ------------------------------------------------------------------ rendering
    def _format_chain(self, job: Job, chain: list[tuple[str, Result]], error: str) -> str:
        if not chain:
            return "❌ Không xong.\n" + html.escape(error or "lỗi không xác định")
        if len(chain) == 1:
            return self._format_result(job, chain[0][1])

        last = chain[-1][1]
        hosts: list[str] = []
        for url, _ in chain:
            host = _short_host(url)
            if not hosts or hosts[-1] != host:
                hosts.append(host)
        if last.status == "success" and last.result:
            host = _short_host(last.result)
            if not hosts or hosts[-1] != host:
                hosts.append(host)
        route = " → ".join(html.escape(host) for host in hosts)
        if last.status == "success" and last.result:
            return self._success_card(last, route)

        message = last.message or "link này chưa được hỗ trợ."
        text = self._failure_text(message, last.supported_url)
        text += f"\n<code>{route}</code>"
        return text

    @staticmethod
    def _success_card(result: "Result", route: str = "") -> str:
        meta = [f"⏱ {html.escape(result.elapsed)}s"]
        if result.engine:
            meta.append(f"🔧 {html.escape(result.engine)}")
        if result.captcha_rounds:
            meta.append(f"🧩 captcha {result.captcha_rounds}")
        lines = [
            "✅ <b>Bypass thành công</b>",
            " · ".join(meta),
        ]
        if route:
            lines.extend(["", f"🔗 <code>{route}</code>"])
        lines.extend([
            "",
            "<b>Kết quả</b>",
            f"<pre>{html.escape(result.result)}</pre>",
        ])
        return "\n".join(lines)

    def _format_result(self, job: Job, result: Result) -> str:
        if result.status == "success" and result.result:
            return self._success_card(result)

        text = self._failure_text(result.message or "link này chưa được hỗ trợ.", result.supported_url)
        text += f"\n\n<i>Link: {html.escape(job.url)}</i>"
        return text

    def _failure_text(self, message: str, supported_url: str = "") -> str:
        text = f"❌ <b>Không bypass được</b>\n{html.escape(message)}"
        return text

    def _check_text(self, raw: str) -> str:
        url = support.normalize(raw)
        if not support.valid_url(url):
            return "Link không hợp lệ. Cần dạng <code>https://…</code>"
        match = support.lookup(url)
        if not match.known:
            return (
                f"❌ <code>{html.escape(match.host or raw)}</code> chưa có trong danh sách.\n"
                "Vẫn có thể chạy — gửi link để thử."
            )
        names = ", ".join(match.platforms)
        return (
            f"✅ <code>{html.escape(match.host)}</code> được hỗ trợ\n"
            f"Nền tảng: <b>{html.escape(names)}</b>\n"
            f"Nhóm: {html.escape(match.engine)}"
        )

    def _supported_text(self, query: str) -> str:
        rows = support.search(query, limit=200)
        if not rows:
            return f"Không có mục nào khớp <code>{html.escape(query)}</code>."
        lines = [f"<b>{support.PLATFORM_COUNT} nền tảng · {support.DOMAIN_COUNT} domain</b>"]
        if query:
            lines.append(f"lọc theo: <code>{html.escape(query)}</code>")
        for platform, domains, family in rows:
            doms = " · ".join(html.escape(d) for d in domains)
            lines.append(f"· <b>{html.escape(platform)}</b> — <code>{doms}</code>")
        if not query:
            lines.append("\nHost ngoài danh sách vẫn gửi được, bot thử luôn.")
        return "\n".join(lines)

    def _ping_text(self) -> str:
        mailbox = "bật" if self._mailbox else "tắt"
        extra = f"\n📮 mailbox {mailbox} · webapp {self._webapp or 'chưa có'}"
        return system.report(
            bot_uptime=time.time() - self._started,
            backend=self.client.cfg.backend if self.client else "?",
            headless=str(self.client.cfg.headless) if self.client else "?",
            queue=f"{self.queue.qsize()}/{self.cfg.queue_size}",
            done=self._jobs_done,
        ) + extra

    def _status_text(self) -> str:
        uptime = int(time.time() - self._started)
        lines = [
            "📊 <b>Trạng thái</b>",
            f"⏱ uptime <code>{uptime // 3600}h{(uptime % 3600) // 60:02d}m</code>",
            f"📋 hàng đợi <code>{self.queue.qsize()}/{self.cfg.queue_size}</code>",
            f"⚙️ đang chạy <code>{len(self._active)}</code> · đã xong <code>{self._jobs_done}</code>",
        ]
        if self._progress is not None:
            elapsed = int(time.time() - self._progress.started)
            lines.append(
                f"▸ job hiện tại: {self._progress.brief()} · <code>{elapsed}s</code>"
            )
        return "\n".join(lines)

    def _allowed(self, user_id: int) -> bool:
        return not self.cfg.allowed or user_id in self.cfg.allowed


async def main() -> int:
    logging.basicConfig(
        level=os.environ.get("LOG_LEVEL", "INFO").upper(),
        format="%(asctime)s %(levelname)s %(name)s: %(message)s",
    )
    cfg = Config.from_env()

    # Turnstile fetches brunhild.challenges.cloudflare.com, which publishes AAAA
    # only. Best effort here (works as root, logs a hint otherwise); the
    # workflow runs the same step under sudo.
    pinned = hosts.ensure()
    if pinned:
        log.info("pinned IPv4 aliases: %s", pinned)

    client_config = ClientConfig(
        headless=cfg.headless,
        os_list=cfg.os_list,
        block_webgl=cfg.block_webgl,
        webgl_mode=cfg.webgl_mode,
        prefs_profile=cfg.prefs_profile,
        render_mode=cfg.render_mode,
        close_popunders=cfg.close_popunders,
        backend=cfg.backend,
        proxy=proxy_from_url(cfg.proxy) if cfg.proxy else None,
        geoip=cfg.geoip,
        turnstile_timeout=cfg.turnstile_timeout,
        job_timeout=cfg.job_timeout,
    )
    client = Client(client_config)
    tg = Telegram(cfg.token)

    try:
        # An earlier bot on this token left its own `/` menu behind; clear it
        # before registering this one, otherwise both sets show up.
        await tg.delete_commands()
        await tg.set_commands(list(COMMANDS))
        await tg.set_short_description(SHORT_DESCRIPTION)
        await tg.set_description(DESCRIPTION)
        webapp = _webapp_url()
        if webapp:
            await tg.set_chat_menu_button(webapp)
            log.info("web app menu button -> %s", webapp)
        else:
            log.warning("no web app URL known; the menu button was not set")
        log.info("registered %d commands and the web app menu button", len(COMMANDS))
    except TelegramError as exc:
        log.warning("could not register commands: %s", exc)

    log.info("launching browser (headless=%s, proxy=%s)", cfg.headless, "yes" if cfg.proxy else "no")
    await client.start()
    app = App(cfg, client, tg)
    await app.run()
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(asyncio.run(main()))
    except KeyboardInterrupt:
        sys.exit(130)
