"""Shared job inbox between the Mini App and the bot.

The Mini App cannot call the vnbypass API itself: the server only accepts
requests whose Origin is exactly https://vnbypass.com, and a page on any other
domain is refused. So the app hands the link to the bot and reads the outcome
back.

The two sides never talk to each other directly. Both use the repository as a
mailbox, through the GitHub contents API:

    webapp/inbox.json     app -> bot,  one entry per request
    webapp/results.json   bot -> app,  one entry per finished job

Nothing secret reaches the browser. The app reads results.json over plain
public raw.githubusercontent.com, so it needs no token at all; only the writers
need one.
"""
from __future__ import annotations

import json
import logging
import time
import urllib.error
import urllib.parse
import urllib.request
from typing import Any

log = logging.getLogger(__name__)

API = "https://api.github.com/repos/{repo}/contents/{path}"
RAW = "https://raw.githubusercontent.com/{repo}/{branch}/{path}"

INBOX = "webapp/inbox.json"
RESULTS = "webapp/results.json"


class Mailbox:
    """Read and write the two JSON files through the GitHub contents API."""

    def __init__(self, repo: str, branch: str = "main", token: str = "") -> None:
        self.repo = repo
        self.branch = branch
        self.token = token.strip()

    # ------------------------------------------------------------------ helpers
    def _headers(self) -> dict[str, str]:
        headers = {
            "Accept": "application/vnd.github+json",
            "X-GitHub-Api-Version": "2022-11-28",
        }
        if self.token:
            headers["Authorization"] = f"Bearer {self.token}"
        return headers

    def _request(self, method: str, url: str, body: bytes | None = None,
                 content_type: str = "application/json") -> dict[str, Any]:
        request = urllib.request.Request(
            url, data=body, headers=self._headers(), method=method
        )
        if body is not None:
            request.add_header("Content-Type", content_type)
        with urllib.request.urlopen(request, timeout=30) as response:
            raw = response.read().decode("utf-8", "replace")
        return json.loads(raw) if raw.strip() else {}

    # -------------------------------------------------------------------- reads
    def read(self, path: str) -> dict[str, Any]:
        """Read a JSON file from the repository. Missing file reads as empty."""
        url = API.format(repo=self.repo, path=urllib.parse.quote(path))
        url += f"?ref={urllib.parse.quote(self.branch)}"
        try:
            payload = self._request("GET", url)
        except urllib.error.HTTPError as exc:
            if exc.code == 404:
                return {}
            log.warning("read %s failed: %s", path, exc)
            return {}
        except Exception as exc:  # noqa: BLE001 - network hiccup, not fatal
            log.warning("read %s failed: %s", path, exc)
            return {}

        import base64

        content = payload.get("content") or ""
        if payload.get("encoding") == "base64":
            content = base64.b64decode(content).decode("utf-8", "replace")
        try:
            data = json.loads(content)
        except json.JSONDecodeError:
            return {}
        return data if isinstance(data, dict) else {}

    def read_public(self, path: str) -> dict[str, Any]:
        """Read a file over plain HTTPS, with no token. Used by the browser."""
        url = RAW.format(repo=self.repo, branch=self.branch, path=path)
        url += f"?t={int(time.time())}"
        try:
            request = urllib.request.Request(url, headers={"Accept": "application/json"})
            with urllib.request.urlopen(request, timeout=20) as response:
                raw = response.read().decode("utf-8", "replace")
            data = json.loads(raw)
            return data if isinstance(data, dict) else {}
        except Exception:  # noqa: BLE001 - the browser retries anyway
            return {}

    # ------------------------------------------------------------------- writes
    def write(self, path: str, data: dict[str, Any]) -> bool:
        """Replace a JSON file in the repository. True when it landed."""
        url = API.format(repo=self.repo, path=urllib.parse.quote(path))
        body = json.dumps(data, ensure_ascii=False, indent=1, sort_keys=True).encode()
        existing = {}
        if self.token:
            try:
                existing = self._request(
                    "GET", url + f"?ref={urllib.parse.quote(self.branch)}"
                )
            except Exception:  # noqa: BLE001 - the file may not exist yet
                existing = {}
        payload: dict[str, Any] = {
            "message": f"cập nhật {path}",
            "content": __import__("base64").b64encode(body).decode(),
            "branch": self.branch,
        }
        sha = existing.get("sha")
        if sha:
            payload["sha"] = sha
        try:
            self._request("PUT", url, body=json.dumps(payload).encode())
            return True
        except urllib.error.HTTPError as exc:
            # A concurrent writer changed the file between the read and the
            # write; the caller retries.
            log.warning("write %s failed: %s", path, exc)
            return False
        except Exception as exc:  # noqa: BLE001
            log.warning("write %s failed: %s", path, exc)
            return False

    # --------------------------------------------------------------- operations
    def add_request(self, user_id: str, url: str) -> dict[str, Any]:
        """Record a link for the bot to pick up."""
        for _ in range(3):
            inbox = self.read(INBOX)
            entry = {
                "url": url,
                "ts": int(time.time()),
                "id": f"{user_id}-{int(time.time() * 1000)}",
            }
            inbox[user_id] = entry
            if self.write(INBOX, inbox):
                return entry
        return {}

    def set_result(self, user_id: str, payload: dict[str, Any]) -> bool:
        """Record the outcome of a job for the app to read."""
        for _ in range(3):
            results = self.read(RESULTS)
            entry = dict(payload)
            entry["ts"] = int(time.time())
            results[user_id] = entry
            if self.write(RESULTS, results):
                return True
        return False
