import asyncio
import hashlib
import json
import os
import pwd
import re
import shutil
import socket
import stat
import subprocess
import tempfile
import time
import urllib.request
import zipfile
from pathlib import Path
from typing import Any, Dict, Optional, Tuple

import decky

GITHUB_REPO = "domainus/decky-spatial-pods"
UPDATE_USER_AGENT = "OpenAI File Downloader, XaiImageApiFetch/1.0"
UPDATE_CACHE_TTL_SECS = 3600

PER_DEVICE_KEYS = {
    "hrtf_profile",
    "room_ambience",
    "stage_width_deg",
    "lr_balance_db",
    "bass_boost_db",
}

DEFAULT_CONFIG: Dict[str, Any] = {
    "mode": "off",
    "hrtf_profile": "sadie_h20",
    "anchor": "fixed_screen",
    "smart_auto_recenter": True,
    "auto_recenter_delay_secs": 3.0,
    "auto_recenter_secs": 4.0,
    "tracking_gain": 1.0,
    "speaker_radius": 2.5,
    "stage_width_deg": 40.0,
    "lr_balance_db": 0.0,
    "bass_boost_db": 0.0,
    "room_ambience": 0.10,
    "horizon_lock": True,
    "handheld_screen_lock": True,
    "recenter_hotkey": "l1_r1_l3",
    "invert_yaw": False,
    "invert_pitch": False,
    "imu_source": "auto",
    "opentrack_port": 4242,
    "auto_activate_on_airpods": False,
    "pause_on_ear_remove": True,
    "target_sink": None,
}


class Plugin:
    def __init__(self) -> None:
        self._daemon_proc: Optional[subprocess.Popen] = None
        self._settings_path = Path(decky.DECKY_PLUGIN_SETTINGS_DIR) / "settings.json"
        self._plugin_dir = Path(decky.DECKY_PLUGIN_DIR)
        self._socket_path = self._resolve_runtime_dir() / "spatialpods.sock"
        self._state: Dict[str, Any] = {
            "global": dict(DEFAULT_CONFIG),
            "per_device": {},
            "use_per_device": True,
            "per_game": {},
            "use_per_game": False,
        }
        self._active_app_id: Optional[str] = None
        self._active_device_mac: Optional[str] = None
        self._active_device_name: Optional[str] = None
        self._event_task: Optional[asyncio.Task] = None
        self._update_cache: Optional[Tuple[float, Dict[str, Any]]] = None

    def _resolve_deck_user(self) -> tuple[int, int, str]:
        user_name = getattr(decky, "DECKY_USER", None) or "deck"
        try:
            pw = pwd.getpwnam(user_name)
            return pw.pw_uid, pw.pw_gid, pw.pw_dir
        except KeyError:
            return os.getuid(), os.getgid(), os.path.expanduser("~")

    def _resolve_runtime_dir(self) -> Path:
        uid, _, _ = self._resolve_deck_user()
        candidate = Path(f"/run/user/{uid}")
        if candidate.is_dir():
            return candidate
        return Path(os.environ.get("XDG_RUNTIME_DIR", "/tmp"))

    def _load_settings(self) -> None:
        try:
            if self._settings_path.exists():
                data = json.loads(self._settings_path.read_text(encoding="utf-8"))
                merged_global = dict(DEFAULT_CONFIG)
                merged_global.update(data.get("global", {}))
                self._state["global"] = merged_global
                self._state["per_device"] = data.get("per_device", {})
                self._state["use_per_device"] = bool(data.get("use_per_device", True))
                self._state["per_game"] = data.get("per_game", {})
                self._state["use_per_game"] = bool(data.get("use_per_game", False))
        except Exception as exc:
            decky.logger.error(f"Failed to load settings: {exc}")

    def _save_settings(self) -> None:
        try:
            self._settings_path.parent.mkdir(parents=True, exist_ok=True)
            self._settings_path.write_text(
                json.dumps(self._state, indent=2), encoding="utf-8"
            )
        except Exception as exc:
            decky.logger.error(f"Failed to save settings: {exc}")

    def _effective_config(self) -> Dict[str, Any]:
        cfg = dict(DEFAULT_CONFIG)
        cfg.update(self._state.get("global", {}))
        if (
            self._state.get("use_per_device", True)
            and self._active_device_mac
            and self._active_device_mac in self._state.get("per_device", {})
        ):
            cfg.update(self._state["per_device"][self._active_device_mac])
        if (
            self._state.get("use_per_game")
            and self._active_app_id
            and self._active_app_id in self._state.get("per_game", {})
        ):
            cfg.update(self._state["per_game"][self._active_app_id])
        return cfg

    def _custom_hrtf_dir(self) -> Path:
        _, _, home_dir = self._resolve_deck_user()
        return Path(home_dir) / ".config" / "spatialpods" / "hrtf"

    def _sync_active_device_from_status(self, resp: Dict[str, Any]) -> Dict[str, Any]:
        dev = (resp.get("status") or {}).get("active_device") or {}
        mac = str(dev.get("address") or "").strip().upper() if dev.get("connected") else ""
        new_mac = mac if mac else None
        new_name = str(dev.get("name") or "") if new_mac else None
        changed = new_mac != self._active_device_mac
        self._active_device_mac = new_mac
        self._active_device_name = new_name

        if changed and self._state.get("use_per_device", True):
            try:
                return self._send_ipc({"cmd": "set_config", "config": self._effective_config()})
            except Exception:
                pass
        return resp

    def _find_daemon_bin(self) -> Optional[Path]:
        candidates = [
            self._plugin_dir / "bin" / "spatialpods-daemon",
            self._plugin_dir / "daemon" / "target" / "release" / "spatialpods-daemon",
            self._plugin_dir / "daemon" / "target" / "debug" / "spatialpods-daemon",
        ]
        for path in candidates:
            if path.exists():
                return path
        return None

    def _start_daemon(self) -> bool:
        if self._daemon_proc and self._daemon_proc.poll() is None:
            return True

        bin_path = self._find_daemon_bin()
        if not bin_path:
            decky.logger.error("spatialpods-daemon binary not found in plugin bin/")
            return False

        try:
            mode = bin_path.stat().st_mode
            if not (mode & stat.S_IXUSR):
                bin_path.chmod(mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
        except OSError as exc:
            decky.logger.warning(f"Could not chmod daemon binary: {exc}")

        uid, gid, home_dir = self._resolve_deck_user()
        runtime_dir = self._resolve_runtime_dir()
        self._socket_path = runtime_dir / "spatialpods.sock"

        env = os.environ.copy()
        env.pop("LD_LIBRARY_PATH", None)
        env.pop("LD_PRELOAD", None)
        env["HOME"] = home_dir
        env["XDG_RUNTIME_DIR"] = str(runtime_dir)
        env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={runtime_dir}/bus"

        cmd = [
            str(bin_path),
            "--assets-dir",
            str(self._plugin_dir / "assets"),
            "--socket",
            str(self._socket_path),
        ]

        preexec = None
        if os.geteuid() == 0 and uid != 0:
            def _drop_privs() -> None:
                os.setgid(gid)
                os.setuid(uid)
            preexec = _drop_privs

        try:
            self._daemon_proc = subprocess.Popen(
                cmd,
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                preexec_fn=preexec,
            )
            decky.logger.info(f"Started spatialpods-daemon (pid={self._daemon_proc.pid})")
            return True
        except OSError as exc:
            decky.logger.error(f"Failed to start spatialpods-daemon: {exc}")
            return False

    def _stop_daemon(self) -> None:
        try:
            self._send_ipc({"cmd": "shutdown"}, timeout=0.6)
        except Exception:
            pass
        if self._daemon_proc and self._daemon_proc.poll() is None:
            self._daemon_proc.terminate()
            try:
                self._daemon_proc.wait(timeout=2.0)
            except subprocess.TimeoutExpired:
                self._daemon_proc.kill()
                self._daemon_proc.wait(timeout=1.0)
        self._daemon_proc = None

    def _send_ipc(self, payload: Dict[str, Any], timeout: float = 2.0) -> Dict[str, Any]:
        if not self._socket_path.exists():
            return {"ok": False, "error": "spatialpods-daemon socket not available"}

        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
            sock.settimeout(timeout)
            sock.connect(str(self._socket_path))
            raw = (json.dumps(payload) + "\n").encode("utf-8")
            sock.sendall(raw)
            chunks = []
            while True:
                data = sock.recv(4096)
                if not data:
                    break
                chunks.append(data)
                if b"\n" in data:
                    break
            text = b"".join(chunks).decode("utf-8", errors="replace").splitlines()[0]
            return json.loads(text)

    def _check_bluez_device_id(self) -> Dict[str, Any]:
        conf_path = Path("/etc/bluetooth/main.conf")
        apple_spoof = False
        if conf_path.exists():
            try:
                for line in conf_path.read_text(encoding="utf-8", errors="ignore").splitlines():
                    stripped = line.strip()
                    if stripped.startswith("#") or not stripped:
                        continue
                    if stripped.lower().startswith("deviceid") and "004c" in stripped.lower():
                        apple_spoof = True
                        break
            except OSError:
                pass
        return {
            "apple_device_id_configured": apple_spoof,
            "config_path": str(conf_path),
        }

    def _check_magicpods_env(self) -> Dict[str, Any]:
        _, _, home_dir = self._resolve_deck_user()
        home = Path(home_dir)
        decky_dir = home / "homebrew" / "plugins" / "MagicPodsDecky"
        steam_dir = home / ".local" / "share" / "Steam" / "steamapps" / "common" / "MagicPods"
        core_bin = (
            decky_dir / "bin" / "magicpodscore"
            if (decky_dir / "bin" / "magicpodscore").is_file()
            else steam_dir / "bin" / "modules" / "magicpodscore"
        )
        stock_bak = (
            (home / "magicpodscore.stock.bak").exists()
            or (decky_dir / "bin" / "magicpodscore.stock.bak").exists()
            or (steam_dir / "bin" / "modules" / "magicpodscore.orig").exists()
            or (steam_dir / "bin" / "modules" / "magicpodscore.stock.bak").exists()
        )
        return {
            "plugin_installed": decky_dir.is_dir() or steam_dir.is_dir(),
            "core_binary_present": core_bin.is_file(),
            "stock_backup_present": stock_bak,
        }

    async def _daemon_event_loop(self) -> None:
        while True:
            try:
                if not self._socket_path.exists():
                    await asyncio.sleep(2.0)
                    continue
                reader, writer = await asyncio.open_unix_connection(str(self._socket_path))
                try:
                    writer.write(b'{"cmd":"subscribe"}\n')
                    await writer.drain()
                    while True:
                        raw = await reader.readline()
                        if not raw:
                            break
                        try:
                            msg = json.loads(raw.decode("utf-8", errors="replace"))
                        except json.JSONDecodeError:
                            continue
                        if msg.get("event") == "recentered":
                            await decky.emit("spatialpods_recentered", msg)
                finally:
                    writer.close()
                    try:
                        await writer.wait_closed()
                    except Exception:
                        pass
            except asyncio.CancelledError:
                return
            except Exception:
                await asyncio.sleep(2.0)

    async def _sync_config_with_retry(self, attempts: int = 30) -> Dict[str, Any]:
        last_err = "daemon socket timed out"
        for _ in range(attempts):
            try:
                resp = self._send_ipc(
                    {"cmd": "set_config", "config": self._effective_config()},
                    timeout=1.0,
                )
                if resp.get("ok"):
                    return resp
                last_err = str(resp.get("error") or last_err)
            except Exception as exc:
                last_err = str(exc)
            await asyncio.sleep(0.15)
        return {"ok": False, "error": last_err}

    def _is_millennium(self) -> bool:
        return os.environ.get("SPATIALPODS_RUNTIME") == "millennium"

    def _current_version(self) -> str:
        pkg = self._plugin_dir / "package.json"
        if pkg.is_file():
            try:
                data = json.loads(pkg.read_text(encoding="utf-8"))
                ver = str(data.get("version") or "").strip()
                if ver:
                    return ver
            except Exception:
                pass
        return "0.1.1"

    @staticmethod
    def _parse_semver(version: str) -> Tuple[int, int, int]:
        cleaned = version.strip().lstrip("vV").split("-", 1)[0]
        parts = cleaned.split(".")
        nums = []
        for i in range(3):
            try:
                nums.append(int(parts[i]) if i < len(parts) else 0)
            except ValueError:
                nums.append(0)
        return (nums[0], nums[1], nums[2])

    @staticmethod
    def _http_get_bytes(url: str, timeout: float = 20.0) -> bytes:
        req = urllib.request.Request(
            url,
            headers={
                "User-Agent": UPDATE_USER_AGENT,
                "Accept": "application/vnd.github+json, application/octet-stream, */*",
            },
        )
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return resp.read()

    @staticmethod
    def _safe_extract_zip(zip_path: Path, dest_dir: Path) -> None:
        dest_resolved = dest_dir.resolve()
        with zipfile.ZipFile(zip_path) as zf:
            for member in zf.infolist():
                target = (dest_dir / member.filename).resolve()
                if not str(target).startswith(str(dest_resolved) + os.sep) and target != dest_resolved:
                    raise ValueError(f"Unsafe path in release archive: {member.filename}")
            zf.extractall(dest_dir)

    def _fetch_latest_release_info(self) -> Dict[str, Any]:
        current = self._current_version()
        runtime = "millennium" if self._is_millennium() else "decky"
        wanted_asset = (
            "SpatialPods-Millennium.zip" if self._is_millennium() else "SpatialPods-Decky.zip"
        )
        raw = self._http_get_bytes(
            f"https://api.github.com/repos/{GITHUB_REPO}/releases/latest", timeout=10.0
        )
        release = json.loads(raw.decode("utf-8"))
        tag = str(release.get("tag_name") or "").strip()
        latest = tag.lstrip("vV") or current
        assets = release.get("assets") or []

        asset_url = None
        checksums_url = None
        for asset in assets:
            name = str(asset.get("name") or "")
            dl = str(asset.get("browser_download_url") or "")
            if name == wanted_asset and dl:
                asset_url = dl
            elif name == "SHA256SUMS.txt" and dl:
                checksums_url = dl

        update_available = self._parse_semver(latest) > self._parse_semver(current)
        return {
            "ok": True,
            "runtime": runtime,
            "current_version": current,
            "latest_version": latest,
            "tag_name": tag,
            "update_available": update_available,
            "release_url": str(release.get("html_url") or f"https://github.com/{GITHUB_REPO}/releases"),
            "asset_name": wanted_asset,
            "asset_url": asset_url,
            "checksums_url": checksums_url,
            "can_auto_update": bool(asset_url),
        }

    def _perform_update_sync(self, info: Dict[str, Any]) -> Dict[str, Any]:
        asset_url = info.get("asset_url")
        asset_name = info.get("asset_name")
        checksums_url = info.get("checksums_url")
        if not asset_url or not asset_name:
            return {
                "ok": False,
                "error": f"Release {info.get('tag_name')} does not contain {asset_name}",
            }

        tmp_dir = Path(tempfile.mkdtemp(prefix="spatialpods-update-"))
        try:
            zip_path = tmp_dir / str(asset_name)
            zip_bytes = self._http_get_bytes(str(asset_url), timeout=90.0)
            zip_path.write_bytes(zip_bytes)

            if checksums_url:
                sums_text = self._http_get_bytes(str(checksums_url), timeout=15.0).decode(
                    "utf-8", errors="replace"
                )
                expected_sha = None
                for line in sums_text.splitlines():
                    parts = line.strip().split()
                    if len(parts) >= 2 and parts[-1].lstrip("*") == asset_name:
                        expected_sha = parts[0].lower()
                        break
                if expected_sha:
                    actual_sha = hashlib.sha256(zip_bytes).hexdigest().lower()
                    if actual_sha != expected_sha:
                        return {
                            "ok": False,
                            "error": f"SHA256 mismatch for {asset_name} (download aborted)",
                        }

            extract_dir = tmp_dir / "extracted"
            extract_dir.mkdir(parents=True, exist_ok=True)
            self._safe_extract_zip(zip_path, extract_dir)

            if self._is_millennium():
                plugin_src = extract_dir / "plugin"
                app_src = extract_dir / "app"
                if not plugin_src.is_dir() or not app_src.is_dir():
                    return {
                        "ok": False,
                        "error": "Invalid SpatialPods-Millennium.zip layout (missing plugin/ or app/)",
                    }

                _, _, home_dir = self._resolve_deck_user()
                home = Path(home_dir)
                millennium_dest = Path(
                    os.environ.get(
                        "MILLENNIUM_PLUGINS_DIR",
                        str(home / ".local" / "share" / "millennium" / "plugins"),
                    )
                ) / "spatial-pods"
                app_dest = self._plugin_dir

                millennium_dest.mkdir(parents=True, exist_ok=True)
                shutil.copytree(plugin_src, millennium_dest, dirs_exist_ok=True)

                # Replace daemon binary via rename to avoid ETXTBSY on running executable.
                self._stop_daemon()
                new_bin = app_src / "bin" / "spatialpods-daemon"
                if new_bin.is_file():
                    (app_dest / "bin").mkdir(parents=True, exist_ok=True)
                    staged = app_dest / "bin" / "spatialpods-daemon.new"
                    shutil.copy2(new_bin, staged)
                    staged.chmod(0o755)
                    staged.replace(app_dest / "bin" / "spatialpods-daemon")
                for rel in ("main.py", "package.json", "LICENSE", "README.md"):
                    src_f = app_src / rel
                    if src_f.is_file():
                        shutil.copy2(src_f, app_dest / rel)
                if (app_src / "millennium" / "daemon.py").is_file():
                    (app_dest / "millennium").mkdir(parents=True, exist_ok=True)
                    shutil.copy2(
                        app_src / "millennium" / "daemon.py",
                        app_dest / "millennium" / "daemon.py",
                    )
                    (app_dest / "millennium" / "daemon.py").chmod(0o755)
                if (app_src / "assets").is_dir():
                    shutil.copytree(app_src / "assets", app_dest / "assets", dirs_exist_ok=True)

                plasma_src = extract_dir / "plasma" / "com.domainus.spatialpods"
                if plasma_src.is_dir() and shutil.which("kpackagetool6"):
                    has_existing = (
                        subprocess.run(
                            ["kpackagetool6", "--type", "Plasma/Applet", "--show", "com.domainus.spatialpods"],
                            stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL,
                        ).returncode
                        == 0
                    )
                    if has_existing:
                        subprocess.run(
                            ["kpackagetool6", "--type", "Plasma/Applet", "--upgrade", str(plasma_src)],
                            stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL,
                        )

                # Restart user bridge service asynchronously after HTTP response flushes.
                subprocess.Popen(
                    [
                        "/bin/sh",
                        "-c",
                        "sleep 1 && systemctl --user restart spatialpods-millennium.service",
                    ],
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    start_new_session=True,
                )
                return {
                    "ok": True,
                    "updated_to": info.get("latest_version"),
                    "restart_hint": "Updated! Bridge restarted — reload Millennium or restart Steam to load the updated UI.",
                }

            # Decky Loader self-update path
            decky_src = extract_dir / "SpatialPods"
            if not decky_src.is_dir():
                return {
                    "ok": False,
                    "error": "Invalid SpatialPods-Decky.zip layout (missing SpatialPods/)",
                }
            self._stop_daemon()
            new_bin = decky_src / "bin" / "spatialpods-daemon"
            if new_bin.is_file():
                (self._plugin_dir / "bin").mkdir(parents=True, exist_ok=True)
                staged = self._plugin_dir / "bin" / "spatialpods-daemon.new"
                shutil.copy2(new_bin, staged)
                staged.chmod(0o755)
                staged.replace(self._plugin_dir / "bin" / "spatialpods-daemon")
            for item in decky_src.iterdir():
                if item.name == "bin":
                    continue
                dest = self._plugin_dir / item.name
                if item.is_dir():
                    shutil.copytree(item, dest, dirs_exist_ok=True)
                else:
                    shutil.copy2(item, dest)
            self._start_daemon()
            return {
                "ok": True,
                "updated_to": info.get("latest_version"),
                "restart_hint": "Updated! Reload SpatialPods or restart Decky to load the updated UI.",
            }
        finally:
            if tmp_dir.exists():
                shutil.rmtree(tmp_dir, ignore_errors=True)

    def _decorate(self, resp: Dict[str, Any]) -> Dict[str, Any]:
        _, _, home_dir = self._resolve_deck_user()
        resp["home_dir"] = home_dir
        resp["runtime"] = "millennium" if self._is_millennium() else "decky"
        resp["plugin_version"] = self._current_version()
        resp["use_per_device"] = self._state.get("use_per_device", True)
        resp["active_device_mac"] = self._active_device_mac
        resp["active_device_name"] = self._active_device_name
        resp["use_per_game"] = self._state.get("use_per_game", False)
        resp["active_app_id"] = self._active_app_id
        resp["has_game_override"] = bool(
            self._active_app_id
            and self._active_app_id in self._state.get("per_game", {})
        )
        resp["bluez"] = self._check_bluez_device_id()
        resp["magicpods_env"] = self._check_magicpods_env()
        return resp

    # --- Decky lifecycle ---

    async def _main(self) -> None:
        self._load_settings()
        if self._start_daemon():
            resp = await self._sync_config_with_retry(attempts=30)
            if not resp.get("ok"):
                decky.logger.warning(f"Initial config sync failed: {resp.get('error')}")
        self._event_task = asyncio.create_task(self._daemon_event_loop())

    async def _unload(self) -> None:
        if self._event_task is not None:
            self._event_task.cancel()
            try:
                await self._event_task
            except asyncio.CancelledError:
                pass
            self._event_task = None
        self._stop_daemon()

    async def _uninstall(self) -> None:
        await self._unload()
        runtime_dir = self._resolve_runtime_dir()
        for fname in (
            "spatialpods.sock",
            "spatialpods-daemon.pid",
            "spatialpods-filter-chain.conf",
            "spatialpods-test-71.wav",
            "magicpods-imu.sock",
        ):
            p = runtime_dir / fname
            if p.exists():
                try:
                    p.unlink()
                except OSError:
                    pass

    # --- Frontend RPC methods ---

    def _daemon_reachable(self) -> bool:
        try:
            resp = self._send_ipc({"cmd": "get_status"}, timeout=0.5)
            return bool(resp.get("ok"))
        except Exception:
            return False

    async def get_status(self) -> Dict[str, Any]:
        if not (self._daemon_proc and self._daemon_proc.poll() is None) and not self._daemon_reachable():
            self._start_daemon()
            await asyncio.sleep(0.25)

        try:
            resp = self._send_ipc({"cmd": "get_status"})
            if resp.get("ok"):
                resp = self._sync_active_device_from_status(resp)
        except Exception as exc:
            resp = {"ok": False, "error": str(exc)}
        return self._decorate(resp)

    async def set_config(self, partial: Dict[str, Any]) -> Dict[str, Any]:
        # Keep legacy `anchor` field aligned when toggling smart_auto_recenter
        if "smart_auto_recenter" in partial:
            partial = dict(partial)
            partial["anchor"] = (
                "auto_recenter" if partial["smart_auto_recenter"] else "fixed_screen"
            )

        if self._state.get("use_per_game") and self._active_app_id:
            per_game = self._state.setdefault("per_game", {})
            entry = per_game.setdefault(self._active_app_id, {})
            entry.update(partial)
        elif self._state.get("use_per_device", True) and self._active_device_mac:
            dev_patch = {k: v for k, v in partial.items() if k in PER_DEVICE_KEYS}
            global_patch = {k: v for k, v in partial.items() if k not in PER_DEVICE_KEYS}
            if dev_patch:
                per_dev = self._state.setdefault("per_device", {})
                dev_entry = per_dev.setdefault(self._active_device_mac, {})
                dev_entry.update(dev_patch)
            if global_patch:
                self._state["global"].update(global_patch)
        else:
            self._state["global"].update(partial)

        self._save_settings()
        cfg = self._effective_config()
        try:
            resp = self._send_ipc({"cmd": "set_config", "config": cfg})
        except Exception as exc:
            resp = {"ok": False, "error": str(exc)}
        return self._decorate(resp)

    async def recenter(self) -> Dict[str, Any]:
        try:
            resp = self._send_ipc({"cmd": "recenter"})
        except Exception as exc:
            resp = {"ok": False, "error": str(exc)}
        return self._decorate(resp)

    async def set_codec(self, profile: str) -> Dict[str, Any]:
        try:
            resp = self._send_ipc({"cmd": "set_codec", "profile": str(profile)})
        except Exception as exc:
            resp = {"ok": False, "error": str(exc)}
        return self._decorate(resp)

    async def test_sweep(self) -> Dict[str, Any]:
        try:
            resp = self._send_ipc({"cmd": "test_sweep"})
        except Exception as exc:
            resp = {"ok": False, "error": str(exc)}
        return self._decorate(resp)

    async def reset_tuning(self) -> Dict[str, Any]:
        return await self.set_config(
            {
                "room_ambience": DEFAULT_CONFIG["room_ambience"],
                "stage_width_deg": DEFAULT_CONFIG["stage_width_deg"],
                "lr_balance_db": DEFAULT_CONFIG["lr_balance_db"],
                "bass_boost_db": DEFAULT_CONFIG["bass_boost_db"],
            }
        )

    async def set_use_per_device(self, enabled: bool) -> Dict[str, Any]:
        self._state["use_per_device"] = bool(enabled)
        if enabled and self._active_device_mac:
            per_dev = self._state.setdefault("per_device", {})
            per_dev.setdefault(
                self._active_device_mac,
                {k: self._state["global"][k] for k in PER_DEVICE_KEYS if k in self._state["global"]},
            )
        self._save_settings()
        try:
            resp = self._send_ipc({"cmd": "set_config", "config": self._effective_config()})
        except Exception as exc:
            resp = {"ok": False, "error": str(exc)}
        return self._decorate(resp)

    async def import_sofa(self, source_path: str) -> Dict[str, Any]:
        src = Path(source_path)
        if not src.is_file() or src.suffix.lower() != ".sofa":
            return self._decorate({"ok": False, "error": "Selected file is not a valid .sofa file"})
        try:
            header = src.read_bytes()[:8]
            if header != b"\x89HDF\r\n\x1a\n":
                return self._decorate({"ok": False, "error": "Invalid SOFA file (missing HDF5 header)"})
        except OSError as exc:
            return self._decorate({"ok": False, "error": f"Could not read .sofa file: {exc}"})

        stem = re.sub(r"[^A-Za-z0-9_-]+", "_", src.stem).strip("_") or "custom_hrtf"
        dst_dir = self._custom_hrtf_dir()
        uid, gid, _ = self._resolve_deck_user()
        try:
            dst_dir.mkdir(parents=True, exist_ok=True)
            dst = dst_dir / f"{stem}.sofa"
            shutil.copy2(src, dst)
            if os.geteuid() == 0 and uid != 0:
                os.chown(dst_dir, uid, gid)
                os.chown(dst, uid, gid)
        except OSError as exc:
            return self._decorate({"ok": False, "error": f"Failed to import .sofa profile: {exc}"})

        return await self.set_config({"hrtf_profile": stem})

    async def delete_custom_sofa(self, profile_id: str) -> Dict[str, Any]:
        clean_id = re.sub(r"[^A-Za-z0-9_-]+", "", str(profile_id))
        if not clean_id:
            return self._decorate({"ok": False, "error": "Invalid custom profile ID"})
        target = self._custom_hrtf_dir() / f"{clean_id}.sofa"
        if not target.is_file():
            return self._decorate({"ok": False, "error": "Custom profile not found"})
        try:
            target.unlink()
        except OSError as exc:
            return self._decorate({"ok": False, "error": f"Failed to remove custom profile: {exc}"})

        if self._effective_config().get("hrtf_profile") == clean_id:
            return await self.set_config({"hrtf_profile": "sadie_h20"})
        return await self.get_status()

    async def set_active_app(self, app_id: Optional[str]) -> Dict[str, Any]:
        new_id = str(app_id) if app_id else None
        changed = new_id != self._active_app_id
        self._active_app_id = new_id
        try:
            if changed and self._state.get("use_per_game"):
                resp = self._send_ipc(
                    {"cmd": "set_config", "config": self._effective_config()}
                )
            else:
                resp = self._send_ipc({"cmd": "get_status"})
        except Exception as exc:
            resp = {"ok": False, "error": str(exc)}
        return self._decorate(resp)

    async def set_use_per_game(self, enabled: bool) -> Dict[str, Any]:
        self._state["use_per_game"] = bool(enabled)
        if enabled and self._active_app_id:
            per_game = self._state.setdefault("per_game", {})
            per_game.setdefault(self._active_app_id, dict(self._state["global"]))
        self._save_settings()
        try:
            resp = self._send_ipc(
                {"cmd": "set_config", "config": self._effective_config()}
            )
        except Exception as exc:
            resp = {"ok": False, "error": str(exc)}
        return self._decorate(resp)

    async def check_update(self, force: bool = False) -> Dict[str, Any]:
        now = time.monotonic()
        if (
            not force
            and self._update_cache is not None
            and (now - self._update_cache[0]) < UPDATE_CACHE_TTL_SECS
        ):
            return dict(self._update_cache[1])
        try:
            info = await asyncio.to_thread(self._fetch_latest_release_info)
            self._update_cache = (now, info)
            return info
        except Exception as exc:
            return {
                "ok": False,
                "runtime": "millennium" if self._is_millennium() else "decky",
                "current_version": self._current_version(),
                "update_available": False,
                "error": f"Update check failed: {exc}",
            }

    async def apply_update(self) -> Dict[str, Any]:
        info = await self.check_update(force=True)
        if not info.get("ok"):
            return info
        if not info.get("can_auto_update"):
            return {
                "ok": False,
                "error": f"Latest release ({info.get('tag_name')}) does not include {info.get('asset_name')} yet.",
            }
        try:
            res = await asyncio.to_thread(self._perform_update_sync, info)
            if res.get("ok"):
                self._update_cache = None
                if not self._is_millennium():
                    await self._sync_config_with_retry(attempts=20)
            return res
        except Exception as exc:
            return {"ok": False, "error": f"Update failed: {exc}"}

    async def restart_daemon(self) -> Dict[str, Any]:
        self._stop_daemon()
        await asyncio.sleep(0.2)
        if self._start_daemon():
            resp = await self._sync_config_with_retry(attempts=25)
            return self._decorate(resp)
        return self._decorate({"ok": False, "error": "Failed to restart spatialpods-daemon"})
