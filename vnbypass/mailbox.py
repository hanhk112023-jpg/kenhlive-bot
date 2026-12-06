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
GIST_API = "https://api.github.com/gists/{gist}"
GIST_RAW = "https://gist.githubusercontent.com/{repo}/{gist}/raw/{path}"

INBOX = "inbox.json"
RESULTS = "results.json"


class Mailbox:
    """Read and write the two JSON files through a GitHub gist.

    A gist, not a file in the repository: every finished job would otherwise
    add a commit to the project's history. The raw URL of a gist needs no
    token, so the Mini App can read the results over plain HTTPS while only
    the writer holds a credential.
    """

    def __init__(self, repo: str, branch: str = "main", token: str = "",
                 gist: str = "") -> None:
        self.repo = repo
        self.branch = branch
        self.token = token.strip()
        self.gist = gist.strip()
        self._files: dict[str, str] = {}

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
    def _gist_payload(self, path: str) -> dict[str, Any]:
        """The gist's current content for one file."""
        if not self.gist:
            return {}
        url = GIST_API.format(gist=self.gist)
        try:
            payload = self._request("GET", url)
        except Exception as exc:  # noqa: BLE001 - a network hiccup is not fatal
            log.warning("gist read failed: %s", exc)
            return {}
        files = payload.get("files") or {}
        entry = files.get(path) or {}
        content = entry.get("content")
        if content is None and entry.get("raw_url"):
            try:
                request = urllib.request.Request(entry["raw_url"], headers={"Accept": "application/json"})
                with urllib.request.urlopen(request, timeout=20) as response:
                    content = response.read().decode("utf-8", "replace")
            except Exception:  # noqa: BLE001
                content = None
        if not content:
            return {}
        try:
            data = json.loads(content)
        except json.JSONDecodeError:
            return {}
        return data if isinstance(data, dict) else {}

    def read(self, path: str) -> dict[str, Any]:
        """Read a JSON file. Missing file reads as empty."""
        return self._gist_payload(path)

    def read_public(self, path: str) -> dict[str, Any]:
        """Read a file over plain HTTPS, with no token. Used by the browser.

        The gist API answers without a credential, and it returns the file
        content inline, so the browser needs neither the raw URL nor a token.
        """
        if not self.gist:
            return {}
        url = GIST_API.format(gist=self.gist)
        url += f"?t={int(time.time())}"
        try:
            request = urllib.request.Request(url, headers={"Accept": "application/vnd.github+json"})
            with urllib.request.urlopen(request, timeout=20) as response:
                payload = json.loads(response.read().decode("utf-8", "replace"))
        except Exception:  # noqa: BLE001 - the browser retries anyway
            return {}
        entry = (payload.get("files") or {}).get(path) or {}
        content = entry.get("content") or ""
        if not content:
            return {}
        try:
            data = json.loads(content)
        except json.JSONDecodeError:
            return {}
        return data if isinstance(data, dict) else {}

    # ------------------------------------------------------------------- writes
    def write(self, path: str, data: dict[str, Any]) -> bool:
        """Replace one file in the gist. True when it landed."""
        if not self.gist:
            return False
        url = GIST_API.format(gist=self.gist)
        body = json.dumps(data, ensure_ascii=False, indent=1, sort_keys=True)
        payload = {
            "files": {path: {"content": body}},
        }
        # A gist only accepts a PATCH on an existing file when the previous
        # version is named; sending the content alone replaces it.
        try:
            self._request("PATCH", url, body=json.dumps(payload).encode())
            return True
        except urllib.error.HTTPError as exc:
            log.warning("gist write failed: %s", exc)
            return False
        except Exception as exc:  # noqa: BLE001
            log.warning("gist write failed: %s", exc)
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
