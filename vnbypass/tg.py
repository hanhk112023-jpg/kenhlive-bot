"""Minimal Telegram Bot API client on stdlib urllib.

No third-party dependency, so the GitHub Actions install is one package
(camoufox) and a cold start stays under two minutes.
"""
from __future__ import annotations

import asyncio
import base64
import json
import logging
import urllib.error
import urllib.request
import uuid
from typing import Any

log = logging.getLogger(__name__)

API = "https://api.telegram.org"


class TelegramError(RuntimeError):
    def __init__(self, method: str, code: int, description: str) -> None:
        super().__init__(f"{method}: {description} ({code})")
        self.code = code
        self.description = description


class Conflict(TelegramError):
    """Another getUpdates is already polling this token."""


class Telegram:
    def __init__(self, token: str, api: str = API) -> None:
        self._base = f"{api}/bot{token}"

    # ------------------------------------------------------------------ transport
    def _post(self, method: str, fields: dict[str, Any], files: dict[str, tuple[str, bytes, str]] | None,
              timeout: float) -> dict[str, Any]:
        if files:
            body, content_type = _multipart(fields, files)
        else:
            body = json.dumps(fields).encode()
            content_type = "application/json"

        request = urllib.request.Request(
            f"{self._base}/{method}",
            data=body,
            headers={"content-type": content_type},
            method="POST",
        )
        try:
            with urllib.request.urlopen(request, timeout=timeout) as response:
                payload = json.loads(response.read().decode())
        except urllib.error.HTTPError as exc:
            raw = exc.read().decode("utf-8", "replace")
            try:
                payload = json.loads(raw)
            except json.JSONDecodeError:
                raise TelegramError(method, exc.code, raw[:200]) from None
            description = payload.get("description", raw[:200])
            error = Conflict if exc.code == 409 else TelegramError
            raise error(method, exc.code, description) from None
        except urllib.error.URLError as exc:
            raise TelegramError(method, 0, f"network: {exc.reason}") from None

        if not payload.get("ok"):
            raise TelegramError(method, payload.get("error_code", 0), payload.get("description", "unknown"))
        return payload.get("result")

    async def call(self, method: str, http_timeout: float = 30,
                   files: dict[str, tuple[str, bytes, str]] | None = None,
                   **fields: Any) -> Any:
        return await asyncio.to_thread(self._post, method, fields, files, http_timeout)

    # --------------------------------------------------------------------- methods
    async def get_updates(self, offset: int, timeout: int = 50) -> list[dict[str, Any]]:
        return await self.call(
            "getUpdates",
            http_timeout=timeout + 15,
            offset=offset,
            timeout=timeout,
            allowed_updates=["message", "callback_query"],
        ) or []

    async def send_message(self, chat_id: int, text: str, reply_markup: dict | None = None,
                           disable_preview: bool = True) -> dict[str, Any]:
        fields: dict[str, Any] = {
            "chat_id": chat_id,
            "text": text[:4096],
            "parse_mode": "HTML",
            "link_preview_options": {"is_disabled": disable_preview},
        }
        if reply_markup:
            fields["reply_markup"] = reply_markup
        return await self.call("sendMessage", **fields)

    async def edit_message(self, chat_id: int, message_id: int, text: str,
                           reply_markup: dict | None = None) -> None:
        fields: dict[str, Any] = {
            "chat_id": chat_id,
            "message_id": message_id,
            "text": text[:4096],
            "parse_mode": "HTML",
            "link_preview_options": {"is_disabled": True},
        }
        if reply_markup:
            fields["reply_markup"] = reply_markup
        try:
            await self.call("editMessageText", **fields)
        except TelegramError as exc:
            if "not modified" not in exc.description:
                raise

    async def send_photo(self, chat_id: int, photo: str, caption: str = "") -> None:
        media, files = _media_ref(photo)
        fields: dict[str, Any] = {"chat_id": chat_id}
        fields["photo"] = media
        if caption:
            fields["caption"] = caption[:1024]
            fields["parse_mode"] = "HTML"
        await self.call("sendPhoto", files=files, **fields)

    async def send_album(self, chat_id: int, photos: list[str], caption: str = "") -> None:
        """Send up to 10 images as one album; splits larger sets."""
        for chunk_start in range(0, len(photos), 10):
            chunk = photos[chunk_start:chunk_start + 10]
            media: list[dict[str, Any]] = []
            files: dict[str, tuple[str, bytes, str]] = {}
            for index, photo in enumerate(chunk):
                ref, extra = _media_ref(photo)
                files.update(extra)
                item: dict[str, Any] = {"type": "photo", "media": ref}
                if index == 0 and caption:
                    item["caption"] = caption[:1024]
                    item["parse_mode"] = "HTML"
                media.append(item)
            try:
                await self.call("sendMediaGroup", files=files or None, chat_id=chat_id, media=media)
            except TelegramError as exc:
                log.warning("album failed (%s), falling back to single photos", exc)
                for photo in chunk:
                    try:
                        await self.send_photo(chat_id, photo)
                    except TelegramError as inner:
                        log.warning("photo failed: %s", inner)

    async def answer_callback(self, callback_id: str, text: str = "") -> None:
        try:
            await self.call("answerCallbackQuery", callback_query_id=callback_id, text=text[:200])
        except TelegramError as exc:
            log.debug("answerCallbackQuery: %s", exc)

    async def set_commands(self, commands: list[tuple[str, str]]) -> None:
        """Register the command list so the client shows a menu instead of a blank chat."""
        await self.call(
            "setMyCommands",
            commands=[{"command": name, "description": text} for name, text in commands],
        )

    async def delete_commands(self) -> None:
        """Clear whatever an earlier bot on this token left in the `/` menu."""
        await self.call("deleteMyCommands")

    async def set_chat_menu_button(self, url: str) -> None:
        """Pin a Web App button to the bot's chat menu bar."""
        await self.call(
            "setChatMenuButton",
            menu_button={"type": "web_app", "text": "Bypass link", "web_app": {"url": url}},
        )

    async def set_description(self, description: str) -> None:
        await self.call("setMyDescription", description=description[:512])

    async def set_short_description(self, text: str) -> None:
        await self.call("setMyShortDescription", short_description=text[:120])

    async def typing(self, chat_id: int) -> None:
        try:
            await self.call("sendChatAction", chat_id=chat_id, action="typing")
        except TelegramError:
            pass


def _media_ref(photo: str) -> tuple[str, dict[str, tuple[str, bytes, str]]]:
    """Telegram takes a URL or an upload. data: URIs must be uploaded."""
    if not photo.startswith("data:"):
        return photo, {}
    header, _, payload = photo.partition(",")
    mime = header[5:].split(";")[0] or "image/png"
    raw = base64.b64decode(payload + "=" * (-len(payload) % 4))
    name = f"upload-{uuid.uuid4().hex}"
    ext = {"image/png": "png", "image/jpeg": "jpg", "image/webp": "webp"}.get(mime, "png")
    return f"attach://{name}", {name: (f"{name}.{ext}", raw, mime)}


def _multipart(fields: dict[str, Any], files: dict[str, tuple[str, bytes, str]]) -> tuple[bytes, str]:
    boundary = f"----vnbot{uuid.uuid4().hex}"
    body = bytearray()
    for key, value in fields.items():
        body += f"--{boundary}\r\n".encode()
        body += f'Content-Disposition: form-data; name="{key}"\r\n\r\n'.encode()
        if isinstance(value, (dict, list)):
            body += json.dumps(value).encode()
        else:
            body += str(value).encode()
        body += b"\r\n"
    for key, (filename, content, mime) in files.items():
        body += f"--{boundary}\r\n".encode()
        body += f'Content-Disposition: form-data; name="{key}"; filename="{filename}"\r\n'.encode()
        body += f"Content-Type: {mime}\r\n\r\n".encode()
        body += content
        body += b"\r\n"
    body += f"--{boundary}--\r\n".encode()
    return bytes(body), f"multipart/form-data; boundary={boundary}"
