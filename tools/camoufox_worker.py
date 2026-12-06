#!/usr/bin/env python3
"""Camoufox worker for the Rust bot: one bypass job per JSON line.

Rust owns Telegram, the queue and the Mini App mailbox. This process owns the
browser. The protocol is JSON lines on stdin/stdout:

    <- {"id": 7, "url": "https://..."}
    -> {"id": 7, "type": "progress", "stage": "turnstile", "detail": {...}}
    -> {"id": 7, "type": "captcha", "captcha": {...}}
    <- {"id": 7, "type": "answer", "body": {"answer": [...]} | null}
    -> {"id": 7, "type": "result", "result": {...}}

and, while idle, {"cmd": "restart"} -> {"type": "restarted"}.

The browser configuration is the measured one: a Windows UA on the Linux
runner, legacy prefs, our own render, accel WebGL. See vnbypass/client.py for
why each of those is set.
"""
from __future__ import annotations

import asyncio
import importlib.metadata
import json
import os
import platform
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))

from vnbypass.client import Client, ClientConfig, proxy_from_url  # noqa: E402


def emit(obj: dict) -> None:
    sys.stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def version_of(name: str) -> str:
    try:
        return importlib.metadata.version(name)
    except Exception:  # noqa: BLE001
        return "?"


async def read_line() -> str:
    return await asyncio.to_thread(sys.stdin.readline)


async def main() -> int:
    proxy = os.environ.get("PROXY_URL", "").strip() or None
    config = ClientConfig(
        backend=os.environ.get("BROWSER_BACKEND", "camoufox") or "camoufox",
        headless=os.environ.get("CAMOUFOX_HEADLESS", "virtual"),
        os_list=os.environ.get("CAMOUFOX_OS", "windows").strip().lower() or None,
        webgl_mode=os.environ.get("CAMOUFOX_WEBGL_MODE", "accel").strip() or "accel",
        prefs_profile=os.environ.get("CAMOUFOX_PREFS", "legacy").strip() or "legacy",
        render_mode=os.environ.get("CAMOUFOX_RENDER", "own").strip() or "own",
        block_webgl=os.environ.get("CAMOUFOX_BLOCK_WEBGL", "0") == "1",
        close_popunders=os.environ.get("VN_CLOSE_POPUNDERS", "1") == "1",
        proxy=proxy_from_url(proxy) if proxy else None,
        geoip=os.environ.get("CAMOUFOX_GEOIP", "0") == "1",
        turnstile_timeout=float(os.environ.get("TURNSTILE_TIMEOUT_SECONDS", "120")),
        job_timeout=float(os.environ.get("JOB_TIMEOUT_SECONDS", "720")),
    )
    client = Client(config)
    await client.start()

    emit({
        "type": "ready",
        "python": platform.python_version(),
        "camoufox": version_of("camoufox"),
        "playwright": version_of("playwright"),
        "backend": config.backend,
    })

    while True:
        line = await read_line()
        if not line:
            break
        line = line.strip()
        if not line:
            continue
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            continue

        if message.get("cmd") == "restart":
            try:
                await client.restart()
            except Exception as exc:  # noqa: BLE001
                print(f"[worker] restart failed: {exc}", file=sys.stderr, flush=True)
            emit({"type": "restarted"})
            continue

        job_id = message.get("id")
        url = str(message.get("url") or "")
        if not url:
            continue

        async def on_progress(stage: str, detail: dict) -> None:
            emit({"id": job_id, "type": "progress", "stage": stage,
                  "detail": detail if isinstance(detail, dict) else {}})

        async def on_captcha(captcha: dict):
            emit({"id": job_id, "type": "captcha", "captcha": captcha})
            answer_line = await read_line()
            if not answer_line:
                return None
            try:
                answer = json.loads(answer_line)
            except json.JSONDecodeError:
                return None
            body = answer.get("body")
            return body if isinstance(body, dict) else None

        try:
            result = await client.bypass(url, on_captcha=on_captcha, on_progress=on_progress)
            payload = {
                "status": result.status,
                "result": result.result,
                "message": result.message,
                "elapsed": result.elapsed,
                "supportedUrl": result.supported_url,
                "engine": result.engine,
                "isUrl": result.is_url,
                "captchaRounds": result.captcha_rounds,
                "captchaSkipped": result.captcha_skipped,
            }
        except Exception as exc:  # noqa: BLE001 - one bad job must not kill the worker
            print(f"[worker] job {job_id} failed: {exc}", file=sys.stderr, flush=True)
            payload = {"status": "error", "result": "", "message": str(exc),
                       "elapsed": "0.00", "supportedUrl": "", "engine": "",
                       "isUrl": True, "captchaRounds": 0, "captchaSkipped": 0}
        emit({"id": job_id, "type": "result", "result": payload})

    await client.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(asyncio.run(main()))
