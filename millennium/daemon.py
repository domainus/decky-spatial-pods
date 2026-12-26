#!/usr/bin/env python3
"""Zero-dependency loopback RPC bridge running SpatialPods' Decky main.Plugin for Millennium."""

from __future__ import annotations

import argparse
import asyncio
import getpass
import importlib.util
import json
import logging
import os
import secrets
import shutil
import signal
import subprocess
import sys
import types
from collections import deque
from pathlib import Path
from typing import Any, Dict, List

logging.basicConfig(
    level=logging.INFO,
    format="[spatialpods-millennium] %(levelname)s %(message)s",
)
log = logging.getLogger("spatialpods-millennium")


class EventBus:
    def __init__(self, maxlen: int = 64) -> None:
        self._seq = 0
        self._events: deque[Dict[str, Any]] = deque(maxlen=maxlen)

    def push(self, event: str, args: List[Any]) -> None:
        self._seq += 1
        self._events.append({"seq": self._seq, "event": event, "args": args})

    def since(self, seq: int) -> Dict[str, Any]:
        items = [e for e in self._events if e["seq"] > seq]
        return {"ok": True, "seq": self._seq, "events": items}


def install_decky_shim(plugin_dir: Path, settings_dir: Path, events: EventBus) -> None:
    mod = types.ModuleType("decky")
    mod.DECKY_PLUGIN_DIR = str(plugin_dir)
    mod.DECKY_PLUGIN_SETTINGS_DIR = str(settings_dir)
    mod.DECKY_USER = getpass.getuser()
    mod.logger = log

    async def _emit(event: str, *args: Any) -> None:
        events.push(event, list(args))

    mod.emit = _emit
    sys.modules["decky"] = mod


def load_plugin_class(plugin_dir: Path):
    main_py = plugin_dir / "main.py"
    spec = importlib.util.spec_from_file_location("spatialpods_main", main_py)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"Could not load {main_py}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.Plugin


def pick_sofa_native(start_dir: str) -> Dict[str, Any]:
    start = start_dir if os.path.isdir(start_dir) else os.path.expanduser("~")
    if shutil.which("kdialog"):
        proc = subprocess.run(
            ["kdialog", "--getopenfilename", start, "*.sofa|SOFA HRTF Files (*.sofa)"],
            capture_output=True,
            text=True,
        )
        chosen = proc.stdout.strip()
        return {"ok": proc.returncode == 0 and bool(chosen), "path": chosen}
    if shutil.which("zenity"):
        proc = subprocess.run(
            [
                "zenity",
                "--file-selection",
                "--title=Import Custom SOFA HRTF",
                f"--filename={start}/",
                "--file-filter=SOFA HRTF (*.sofa) | *.sofa",
            ],
            capture_output=True,
            text=True,
        )
        chosen = proc.stdout.strip()
        return {"ok": proc.returncode == 0 and bool(chosen), "path": chosen}
    return {"ok": False, "error": "No desktop file dialog (kdialog/zenity) available"}


class LoopbackRpcServer:
    def __init__(self, plugin: Any, token: str, events: EventBus) -> None:
        self._plugin = plugin
        self._token = token
        self._events = events

    async def handle_client(
        self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter
    ) -> None:
        try:
            request_line = await asyncio.wait_for(reader.readline(), timeout=10.0)
            if not request_line:
                return
            parts = request_line.decode("latin1").strip().split(" ")
            if len(parts) < 2:
                return
            method, target = parts[0], parts[1]

            headers: Dict[str, str] = {}
            while True:
                line = await asyncio.wait_for(reader.readline(), timeout=10.0)
                if not line or line in (b"\r\n", b"\n"):
                    break
                decoded = line.decode("latin1").strip()
                if ":" in decoded:
                    k, v = decoded.split(":", 1)
                    headers[k.strip().lower()] = v.strip()

            if method == "OPTIONS":
                await self._send_json(writer, 204, None)
                return

            content_len = int(headers.get("content-length", "0") or "0")
            body = b""
            if content_len > 0:
                body = await asyncio.wait_for(reader.readexactly(content_len), timeout=15.0)

            path, _, query = target.partition("?")

            if path == "/health" and method == "GET":
                await self._send_json(writer, 200, {"ok": True, "pid": os.getpid()})
                return

            if headers.get("x-spatialpods-token") != self._token:
                await self._send_json(writer, 401, {"ok": False, "error": "Unauthorized"})
                return

            if path == "/events" and method == "GET":
                since = 0
                for pair in query.split("&"):
                    if pair.startswith("since="):
                        try:
                            since = int(pair.split("=", 1)[1])
                        except ValueError:
                            pass
                await self._send_json(writer, 200, self._events.since(since))
                return

            if path == "/rpc" and method == "POST":
                try:
                    req = json.loads(body.decode("utf-8")) if body else {}
                except json.JSONDecodeError as exc:
                    await self._send_json(
                        writer, 400, {"ok": False, "error": f"Invalid JSON: {exc}"}
                    )
                    return

                rpc_method = str(req.get("method") or "")
                rpc_args = req.get("args") or []

                if rpc_method == "__pick_sofa_file__":
                    start_dir = str(rpc_args[0]) if rpc_args else os.path.expanduser("~")
                    result = await asyncio.to_thread(pick_sofa_native, start_dir)
                    await self._send_json(writer, 200, result)
                    return

                if rpc_method == "__poll_events__":
                    since = int(rpc_args[0]) if rpc_args else 0
                    await self._send_json(writer, 200, self._events.since(since))
                    return

                if not rpc_method or rpc_method.startswith("_"):
                    await self._send_json(
                        writer, 404, {"ok": False, "error": f"Unknown RPC method: {rpc_method}"}
                    )
                    return

                fn = getattr(self._plugin, rpc_method, None)
                if not callable(fn):
                    await self._send_json(
                        writer, 404, {"ok": False, "error": f"Unknown RPC method: {rpc_method}"}
                    )
                    return

                try:
                    res = fn(*rpc_args)
                    if asyncio.iscoroutine(res):
                        res = await res
                    await self._send_json(writer, 200, res)
                except Exception as exc:
                    log.exception("RPC %s failed", rpc_method)
                    await self._send_json(writer, 200, {"ok": False, "error": str(exc)})
                return

            await self._send_json(writer, 404, {"ok": False, "error": "Not found"})
        except Exception:
            pass
        finally:
            try:
                writer.close()
                await writer.wait_closed()
            except Exception:
                pass

    async def _send_json(
        self, writer: asyncio.StreamWriter, status: int, payload: Any
    ) -> None:
        reason = {
            200: "OK",
            204: "No Content",
            400: "Bad Request",
            401: "Unauthorized",
            404: "Not Found",
        }.get(status, "OK")
        raw = b"" if payload is None else json.dumps(payload).encode("utf-8")
        headers = [
            f"HTTP/1.1 {status} {reason}",
            "Content-Type: application/json",
            f"Content-Length: {len(raw)}",
            "Access-Control-Allow-Origin: *",
            "Access-Control-Allow-Headers: Content-Type, X-SpatialPods-Token",
            "Access-Control-Allow-Methods: GET, POST, OPTIONS",
            "Connection: close",
            "",
            "",
        ]
        writer.write("\r\n".join(headers).encode("latin1") + raw)
        await writer.drain()


async def run(plugin_dir: Path, runtime_dir: Path) -> None:
    os.environ["SPATIALPODS_RUNTIME"] = "millennium"
    runtime_dir.mkdir(parents=True, exist_ok=True)
    settings_dir = runtime_dir / "settings"
    settings_dir.mkdir(parents=True, exist_ok=True)

    events = EventBus()
    install_decky_shim(plugin_dir, settings_dir, events)
    Plugin = load_plugin_class(plugin_dir)
    plugin = Plugin()

    token = secrets.token_hex(24)
    rpc_server = LoopbackRpcServer(plugin, token, events)
    server = await asyncio.start_server(rpc_server.handle_client, "127.0.0.1", 0)
    port = server.sockets[0].getsockname()[1]

    info_path = runtime_dir / "daemon.json"
    info = {
        "url": f"http://127.0.0.1:{port}",
        "token": token,
        "pid": os.getpid(),
        "version": "0.1.6",
    }
    tmp_path = runtime_dir / "daemon.json.tmp"
    tmp_path.write_text(json.dumps(info, indent=2), encoding="utf-8")
    os.chmod(tmp_path, 0o600)
    tmp_path.replace(info_path)

    log.info("SpatialPods Millennium bridge listening on http://127.0.0.1:%d", port)
    await plugin._main()

    stop_event = asyncio.Event()
    loop = asyncio.get_running_loop()
    for sig in (signal.SIGINT, signal.SIGTERM):
        loop.add_signal_handler(sig, stop_event.set)

    try:
        await stop_event.wait()
    finally:
        log.info("Shutting down SpatialPods Millennium bridge")
        server.close()
        await server.wait_closed()
        await plugin._unload()
        if info_path.exists():
            try:
                info_path.unlink()
            except OSError:
                pass


def main() -> None:
    parser = argparse.ArgumentParser(description="SpatialPods Millennium Loopback Bridge")
    parser.add_argument("--plugin-dir", required=True)
    parser.add_argument("--runtime-dir", required=True)
    args = parser.parse_args()
    asyncio.run(run(Path(args.plugin_dir), Path(args.runtime_dir)))


if __name__ == "__main__":
    main()
