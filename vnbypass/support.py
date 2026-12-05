"""Support check for submitted links.

The server validates the URL *before* it validates the Turnstile token, and a
Turnstile solve is the expensive part of a bypass, so rejecting a host that is
not on the published list locally saves a solve. The list is generated from
https://vnbypass.com/supported by tools/refresh_supported.py.
"""
from __future__ import annotations

import urllib.parse
from dataclasses import dataclass

from .supported import DOMAINS, ENGINES


@dataclass(frozen=True, slots=True)
class Match:
    host: str
    known: bool
    platforms: tuple[str, ...] = ()
    engine: str = ""


# A platform can be listed under two families (link4m is both a dedicated
# engine and a shortener); the first listing wins.
_FAMILY: dict[str, str] = {}
for _family, _platform, _ in ENGINES:
    _FAMILY.setdefault(_platform, _family)


def normalize(raw: str) -> str:
    """Accept `link4m.org/go/x` as well as a full URL. Returns the URL to submit."""
    text = raw.strip()
    if not text:
        return ""
    if "://" not in text:
        text = "https://" + text.lstrip("/")
    return text


def host_of(url: str) -> str:
    try:
        parsed = urllib.parse.urlsplit(url)
    except ValueError:
        return ""
    host = (parsed.hostname or "").lower().strip(".")
    if host.startswith("www."):
        host = host[4:]
    return host


def valid_url(url: str) -> bool:
    """Mirror the server's own gate: http(s) + a resolvable host."""
    try:
        parsed = urllib.parse.urlsplit(url)
    except ValueError:
        return False
    return parsed.scheme in ("http", "https") and bool(parsed.hostname)


def lookup(url: str) -> Match:
    host = host_of(url)
    if not host:
        return Match(host="", known=False)

    platforms = DOMAINS.get(host)
    if platforms:
        return _match(host, platforms)

    # auth.platoboost.app is listed; x.auth.platoboost.app should match too.
    parts = host.split(".")
    for i in range(1, len(parts) - 1):
        candidate = ".".join(parts[i:])
        platforms = DOMAINS.get(candidate)
        if platforms:
            return _match(host, platforms)

    return Match(host=host, known=False)


def _match(host: str, platforms: tuple[str, ...]) -> Match:
    return Match(host=host, known=True, platforms=platforms, engine=_FAMILY.get(platforms[0], ""))


def search(query: str, limit: int = 20) -> list[tuple[str, str, str]]:
    """Substring search over platform names and domains. Returns (platform, domain, family)."""
    needle = query.strip().lower()
    rows: list[tuple[str, str, str]] = []
    for family, platform, domains in ENGINES:
        for domain in domains:
            haystack = f"{platform.lower()} {domain.lower()}"
            if not needle or needle in haystack:
                rows.append((platform, domain, family))
                break
    return rows[:limit]
