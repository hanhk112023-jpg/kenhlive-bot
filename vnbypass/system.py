"""Machine snapshot for the /ping command.

Reads Linux procfs when it exists and degrades to portable calls elsewhere, so
the same report works on a GitHub runner, a VPS and a laptop. Nothing here
raises: a probe that fails returns 0 or an empty string and the line is dropped.
"""
from __future__ import annotations

import os
import platform
import shutil
import socket
import sys
from dataclasses import asdict, dataclass


@dataclass(slots=True)
class Snapshot:
    host: str
    system: str
    release: str
    arch: str
    cpu_model: str
    cpu_count: int
    load1: float
    load5: float
    load15: float
    mem_total: int
    mem_available: int
    disk_total: int
    disk_free: int
    python: str
    machine_uptime: float


def _read(path: str) -> str:
    try:
        with open(path, encoding="utf-8", errors="replace") as handle:
            return handle.read()
    except OSError:
        return ""


def cpu_model() -> str:
    for line in _read("/proc/cpuinfo").splitlines():
        if line.lower().startswith("model name"):
            return line.split(":", 1)[1].strip()
    return platform.processor() or platform.machine()


def meminfo() -> tuple[int, int]:
    total = available = 0
    for line in _read("/proc/meminfo").splitlines():
        key, _, rest = line.partition(":")
        value = rest.strip().split(" ")[0]
        if not value.isdigit():
            continue
        if key == "MemTotal":
            total = int(value) * 1024
        elif key == "MemAvailable":
            available = int(value) * 1024
    return total, available


def machine_uptime() -> float:
    first = _read("/proc/uptime").split(" ")[0]
    try:
        return float(first)
    except ValueError:
        return 0.0


def snapshot() -> Snapshot:
    try:
        load = os.getloadavg()
    except (OSError, AttributeError):
        load = (0.0, 0.0, 0.0)

    mem_total, mem_available = meminfo()
    try:
        disk = shutil.disk_usage(os.getcwd())
    except OSError:
        disk = shutil._ntuple_diskusage(0, 0, 0)  # noqa: SLF001 - documented fallback

    return Snapshot(
        host=socket.gethostname(),
        system=platform.system(),
        release=platform.release(),
        arch=platform.machine(),
        cpu_model=cpu_model(),
        cpu_count=os.cpu_count() or 0,
        load1=load[0],
        load5=load[1],
        load15=load[2],
        mem_total=mem_total,
        mem_available=mem_available,
        disk_total=disk.total,
        disk_free=disk.free,
        python=platform.python_version(),
        machine_uptime=machine_uptime(),
    )


def human_bytes(value: int) -> str:
    size = float(value)
    for unit in ("B", "KB", "MB", "GB", "TB"):
        if size < 1024 or unit == "TB":
            return f"{size:.0f} {unit}" if unit == "B" else f"{size:.1f} {unit}"
        size /= 1024
    return f"{size:.1f} TB"


def human_duration(seconds: float) -> str:
    total = int(seconds)
    days, rest = divmod(total, 86400)
    hours, rest = divmod(rest, 3600)
    minutes = rest // 60
    if days:
        return f"{days}d{hours:02d}h"
    if hours:
        return f"{hours}h{minutes:02d}m"
    return f"{minutes}m{total % 60:02d}s"


def package_version(name: str) -> str:
    try:
        from importlib.metadata import version

        return version(name)
    except Exception:  # noqa: BLE001 - a missing package is not an error here
        return "?"


def report(bot_uptime: float, backend: str, headless: str, queue: str, done: int) -> str:
    snap = snapshot()
    lines = [
        "🏓 <b>pong</b>",
        f"⏱ bot <b>{human_duration(bot_uptime)}</b> · máy {human_duration(snap.machine_uptime)}",
        f"🖥 <code>{snap.host}</code> · {snap.system} {snap.release} · {snap.arch}",
        f"⚙️ {snap.cpu_count} vCPU · {snap.cpu_model[:60]}",
        f"📈 load {snap.load1:.2f} {snap.load5:.2f} {snap.load15:.2f}",
    ]
    if snap.mem_total:
        used = snap.mem_total - snap.mem_available
        lines.append(
            f"🧠 RAM {human_bytes(used)}/{human_bytes(snap.mem_total)} · "
            f"trống {human_bytes(snap.mem_available)}"
        )
    if snap.disk_total:
        lines.append(
            f"💾 đĩa trống {human_bytes(snap.disk_free)}/{human_bytes(snap.disk_total)}"
        )
    lines.append(
        f"🐍 Python {snap.python} · camoufox {package_version('camoufox')} · "
        f"playwright {package_version('playwright')}"
    )
    lines.append(f"🌐 backend <code>{backend}</code> · headless <code>{headless}</code>")
    lines.append(f"📋 hàng đợi {queue} · đã xong {done}")
    return "\n".join(lines)


def as_dict() -> dict:
    return asdict(snapshot())


if __name__ == "__main__":
    print(report(0, "camoufox", "virtual", "0/8", 0))
    print(f"\npython {sys.version.split()[0]}")
