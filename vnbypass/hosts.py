"""Map IPv6-only Cloudflare challenge hosts onto their embedded IPv4.

`brunhild.challenges.cloudflare.com` publishes AAAA records only. The Turnstile
challenge fetches a resource from it, so on an IPv4-only network the fetch dies
with ERR_NAME_NOT_RESOLVED, the widget tears down its iframe and retries forever
without issuing a token. GitHub's runners have no IPv6 route, which is why the
widget rendered, loaded its frame, and then aborted on every backend.

Cloudflare's AAAA format embeds the IPv4 in the last 32 bits
(2606:4700::6812:1192 -> 104.18.17.146), and the same edge answers on IPv4, so
an /etc/hosts alias restores the fetch without touching the challenge.
"""
from __future__ import annotations

import ipaddress
import logging
import socket
import sys

log = logging.getLogger(__name__)

# Hosts the Turnstile challenge reaches for. Extend when a failure log names a
# new AAAA-only host under challenges.cloudflare.com.
TARGETS: tuple[str, ...] = ("brunhild.challenges.cloudflare.com",)

# Ad hosts whose scripts push a popunder. The popunder navigates the top frame
# away from vnbypass.com, which takes the Turnstile widget with it.
#
# They are blocked in /etc/hosts rather than with page.route: measured on the
# runner, registering any route on the page breaks the challenge. Nine runs,
# three of each: with the route, zero tokens; without it, nine of nine. The
# route puts Firefox's every request through Playwright's interception layer,
# and the challenge stops completing. Pointing the host at 0.0.0.0 blocks the
# script without touching the browser's network stack at all.
BLOCKED: tuple[str, ...] = (
    "abscloud.org",
    "bauval.org",
    "araplhn.org",
    "robuxvien.org",
    "nckxsolver.com",
)

HOSTS_PATH = "/etc/hosts"


def derive_ipv4(address: str) -> str | None:
    """2606:4700::6812:1192 -> '104.18.17.146'"""
    try:
        value = int(ipaddress.IPv6Address(address.split("%")[0]))
    except ValueError:
        return None
    if value >> 32 == 0:
        return None
    return str(ipaddress.IPv4Address(value & 0xFFFFFFFF))


def resolve(host: str, family: int) -> list[str]:
    try:
        infos = socket.getaddrinfo(host, 443, family, socket.SOCK_STREAM)
    except (socket.gaierror, UnicodeError):
        return []
    return sorted({info[4][0] for info in infos})


def aliases(host: str) -> list[str]:
    """IPv4 addresses to pin for `host`, or [] when it already resolves over IPv4."""
    if resolve(host, socket.AF_INET):
        return []
    derived = [derive_ipv4(addr) for addr in resolve(host, socket.AF_INET6)]
    return sorted({addr for addr in derived if addr})


def existing(path: str = HOSTS_PATH) -> set[str]:
    try:
        with open(path, encoding="utf-8", errors="replace") as handle:
            return {
                line.split()[1].lower()
                for line in handle
                if line.strip() and not line.startswith("#") and len(line.split()) > 1
            }
    except OSError:
        return set()


def block_hosts(path: str = HOSTS_PATH, hosts: tuple[str, ...] = BLOCKED) -> list[str]:
    """Point the ad hosts at 0.0.0.0 so their scripts never load. Never raises."""
    known = existing(path)
    lines = [f"0.0.0.0 {host}" for host in hosts if host.lower() not in known]
    if not lines:
        return []
    try:
        with open(path, "a", encoding="utf-8") as handle:
            handle.write("\n# vnbypass: popunder ad hosts, blocked so they never load\n")
            handle.write("\n".join(lines) + "\n")
    except OSError as exc:
        log.warning("cannot write %s (%s); run this step with sudo", path, exc)
        return []
    return lines


def ensure(path: str = HOSTS_PATH, targets: tuple[str, ...] = TARGETS) -> dict[str, list[str]]:
    """Append aliases for every target that needs one. Never raises."""
    applied: dict[str, list[str]] = {}
    known = existing(path)
    lines: list[str] = []
    for host in targets:
        if host.lower() in known:
            continue
        addresses = aliases(host)
        if not addresses:
            continue
        applied[host] = addresses
        lines.extend(f"{address} {host}" for address in addresses)

    if not lines:
        return applied
    try:
        with open(path, "a", encoding="utf-8") as handle:
            handle.write("\n# vnbypass: AAAA-only Cloudflare challenge host, pinned to IPv4\n")
            handle.write("\n".join(lines) + "\n")
    except OSError as exc:
        log.warning("cannot write %s (%s); run this step with sudo", path, exc)
        return {}
    return applied


def main() -> int:
    logging.basicConfig(level="INFO", format="%(message)s")
    blocked = block_hosts()
    for line in blocked:
        print(f"blocked {line}")
    applied = ensure()
    if applied:
        for host, addresses in applied.items():
            print(f"pinned {host} -> {', '.join(addresses)}")
        return 0
    if not existing():
        print(f"nothing to pin, or {HOSTS_PATH} is not writable")
        return 0
    print("no alias needed: every target already resolves over IPv4, or is already pinned")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
