import asyncio
import hashlib
import json
import os
import pwd
import re
import shutil
import socket
import ssl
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
MAGICPODS_CORE_REPO = "domainus/MagicPodsCore"
UPDATE_USER_AGENT = "OpenAI File Downloader, XaiImageApiFetch/1.0"
UPDATE_CACHE_TTL_SECS = 3600

PER_DEVICE_KEYS = {
    "hrtf_profile",
    "room_ambience",
    "stage_width_deg",
    "lr_balance_db",
    "bass_boost_db",
}

ACOUSTIC_PRESETS: Dict[str, Dict[str, Any]] = {
    "gaming": {
        "hrtf_profile": "ku100_thk",
        "room_ambience": 0.0,
        "stage_width_deg": 45.0,
        "bass_boost_db": 0.0,
    },
    "cinema": {
        "hrtf_profile": "sadie_h20",
        "room_ambience": 0.15,
        "stage_width_deg": 40.0,
        "bass_boost_db": 1.0,
    },
    "music": {
        "hrtf_profile": "ircam_listen_1002",
        "room_ambience": 0.0,
        "stage_width_deg": 36.0,
        "bass_boost_db": 2.0,
    },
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
    "auto_activate_on_airpods": True,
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
        self._mp_bin_cache: Optional[Tuple[str, int, int, bool, bool]] = None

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
            pw_name = pwd.getpwuid(uid).pw_name

            def _drop_privs() -> None:
                try:
                    os.initgroups(pw_name, gid)
                except OSError:
                    pass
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

    def _inspect_magicpods_binary(self, core_bin: Path) -> Tuple[bool, bool]:
        """Inspect magicpodscore on disk for patched Head Tracking + Auto-Switch markers (stat-cached)."""
        if not core_bin.is_file():
            return (False, False)
        try:
            st = core_bin.stat()
            key = (str(core_bin), st.st_mtime_ns, st.st_size)
            if self._mp_bin_cache is not None and self._mp_bin_cache[:3] == key:
                return (self._mp_bin_cache[3], self._mp_bin_cache[4])
            data = core_bin.read_bytes()
            ht_patched = b"magicpods-imu.sock" in data
            as_patched = (b"autoSwitch" in data) and (b"OwnsConnection" in data)
            self._mp_bin_cache = (*key, ht_patched, as_patched)
            return (ht_patched, as_patched)
        except OSError:
            return (False, False)

    def _check_magicpods_env(self) -> Dict[str, Any]:
        _, _, home_dir = self._resolve_deck_user()
        home = Path(home_dir)
        decky_dir = home / "homebrew" / "plugins" / "MagicPodsDecky"
        steam_dir = home / ".local" / "share" / "Steam" / "steamapps" / "common" / "MagicPods"
        flatpak_steam_dir = (
            home
            / ".var"
            / "app"
            / "com.valvesoftware.Steam"
            / ".local"
            / "share"
            / "Steam"
            / "steamapps"
            / "common"
            / "MagicPods"
        )
        core_bin = (
            decky_dir / "bin" / "magicpodscore"
            if (decky_dir / "bin" / "magicpodscore").is_file()
            else steam_dir / "bin" / "modules" / "magicpodscore"
            if (steam_dir / "bin" / "modules" / "magicpodscore").is_file()
            else flatpak_steam_dir / "bin" / "modules" / "magicpodscore"
        )
        stock_bak = (
            (home / "magicpodscore.stock.bak").exists()
            or (decky_dir / "bin" / "magicpodscore.stock.bak").exists()
            or (decky_dir / "bin" / "magicpodscore.orig").exists()
            or (steam_dir / "bin" / "modules" / "magicpodscore.orig").exists()
            or (steam_dir / "bin" / "modules" / "magicpodscore.stock.bak").exists()
            or (flatpak_steam_dir / "bin" / "modules" / "magicpodscore.orig").exists()
        )
        core_present = core_bin.is_file()
        ht_patched, as_patched = self._inspect_magicpods_binary(core_bin)
        return {
            "plugin_installed": decky_dir.is_dir() or steam_dir.is_dir() or flatpak_steam_dir.is_dir(),
            "core_binary_present": core_present,
            "stock_backup_present": stock_bak,
            "head_tracking_patched": ht_patched,
            "auto_switch_patched": as_patched,
            "patch_overwritten": bool(core_present and stock_bak and not ht_patched),
            "core_path": str(core_bin) if core_present else None,
        }

    def _enable_magicpods_auto_switch_config(self, home: Path, uid: int, gid: int) -> int:
        cfg_path = home / ".config" / "magicpods" / "config.toml"
        if not cfg_path.is_file():
            return 0
        lines = cfg_path.read_text(encoding="utf-8").splitlines(keepends=True)
        mac_re = re.compile(r"^\[([0-9A-Fa-f]{2}(?:_[0-9A-Fa-f]{2}){5})\]\s*$")
        defaults = {
            "auto_switch": "true",
            "auto_switch_require_in_ear": "false",
            "auto_switch_pause_on_takeover": "true",
            "auto_switch_release_on_idle": "0",
        }
        out = []
        i = 0
        updated = 0
        while i < len(lines):
            line = lines[i]
            if not mac_re.match(line):
                out.append(line)
                i += 1
                continue
            out.append(line)
            i += 1
            sec_lines = []
            while i < len(lines) and not lines[i].lstrip().startswith("["):
                sec_lines.append(lines[i])
                i += 1
            seen = set()
            new_sec = []
            for sl in sec_lines:
                km = re.match(r"^\s*([A-Za-z0-9_]+)\s*=", sl)
                if km and km.group(1) in defaults:
                    k = km.group(1)
                    seen.add(k)
                    new_sec.append(f"{k} = true\n" if k == "auto_switch" else sl)
                else:
                    new_sec.append(sl)
            insert_at = len(new_sec)
            while insert_at > 0 and new_sec[insert_at - 1].strip() == "":
                insert_at -= 1
            additions = [f"{k} = {v}\n" for k, v in defaults.items() if k not in seen]
            if additions:
                new_sec[insert_at:insert_at] = additions
            out.extend(new_sec)
            updated += 1
        if updated > 0:
            cfg_path.write_text("".join(out), encoding="utf-8")
            if os.geteuid() == 0 and uid != 0:
                try:
                    os.chown(cfg_path, uid, gid)
                except OSError:
                    pass
        return updated

    def _install_magicpods_core_sync(self) -> Dict[str, Any]:
        uid, gid, home_dir = self._resolve_deck_user()
        home = Path(home_dir)
        candidates = [
            ("decky", home / "homebrew" / "plugins" / "MagicPodsDecky" / "bin" / "magicpodscore"),
            (
                "steam",
                home
                / ".local"
                / "share"
                / "Steam"
                / "steamapps"
                / "common"
                / "MagicPods"
                / "bin"
                / "modules"
                / "magicpodscore",
            ),
            (
                "flatpak_steam",
                home
                / ".var"
                / "app"
                / "com.valvesoftware.Steam"
                / ".local"
                / "share"
                / "Steam"
                / "steamapps"
                / "common"
                / "MagicPods"
                / "bin"
                / "modules"
                / "magicpodscore",
            ),
        ]
        targets = [(kind, p) for kind, p in candidates if p.is_file() or p.parent.is_dir()]
        if not targets:
            return {
                "ok": False,
                "error": "No MagicPods installation found. Install MagicPods (Decky Store or Steam) first.",
            }

        raw = self._http_get_bytes(
            f"https://api.github.com/repos/{MAGICPODS_CORE_REPO}/releases/latest",
            timeout=12.0,
        )
        release = json.loads(raw.decode("utf-8"))
        tag = str(release.get("tag_name") or "").strip() or "latest"
        assets = release.get("assets") or []

        bin_url = None
        sha_url = None
        for asset in assets:
            name = str(asset.get("name") or "")
            dl = str(asset.get("browser_download_url") or "")
            if name == "magicpodscore" and dl:
                bin_url = dl
            elif name == "magicpodscore.sha256" and dl:
                sha_url = dl

        if not bin_url:
            return {
                "ok": False,
                "error": f"Release {tag} on {MAGICPODS_CORE_REPO} does not contain magicpodscore yet.",
            }

        bin_bytes = self._http_get_bytes(bin_url, timeout=90.0)
        if sha_url:
            sha_text = self._http_get_bytes(sha_url, timeout=15.0).decode("utf-8", errors="replace").strip()
            expected_sha = sha_text.split()[0].lower() if sha_text else ""
            if expected_sha:
                actual_sha = hashlib.sha256(bin_bytes).hexdigest().lower()
                if actual_sha != expected_sha:
                    return {
                        "ok": False,
                        "error": "SHA-256 verification failed for downloaded magicpodscore.",
                    }

        installed_kinds = []
        needs_decky_restart = False
        needs_steam_restart = False
        for kind, dest in targets:
            orig_bak = dest.with_name(dest.name + ".orig")
            stock_bak = dest.with_name(dest.name + ".stock.bak")
            if dest.is_file() and not orig_bak.exists() and not stock_bak.exists():
                shutil.copy2(dest, orig_bak)
                if os.geteuid() == 0 and uid != 0:
                    try:
                        os.chown(orig_bak, uid, gid)
                    except OSError:
                        pass

            staged = dest.with_name(dest.name + ".new")
            staged.write_bytes(bin_bytes)
            staged.chmod(0o755)
            if os.geteuid() == 0 and uid != 0:
                try:
                    os.chown(staged, uid, gid)
                except OSError:
                    pass
            # Atomic rename replaces running ELF safely without ETXTBSY.
            staged.replace(dest)
            installed_kinds.append(kind)
            if kind == "decky":
                needs_decky_restart = True
            else:
                needs_steam_restart = True

        self._enable_magicpods_auto_switch_config(home, uid, gid)

        if needs_steam_restart:
            subprocess.Popen(
                [
                    "/bin/sh",
                    "-c",
                    "systemctl --user restart app-app.magicpods@autostart.service 2>/dev/null || pkill -x magicpodscore 2>/dev/null || true",
                ],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                start_new_session=True,
            )

        if needs_decky_restart:
            if os.geteuid() == 0:
                subprocess.Popen(
                    ["/bin/sh", "-c", "sleep 1 && systemctl restart plugin_loader.service"],
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    start_new_session=True,
                )
            else:
                subprocess.Popen(
                    ["/bin/sh", "-c", "pkill -x magicpodscore 2>/dev/null || true"],
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    start_new_session=True,
                )

        bluez = self._check_bluez_device_id()
        hint = f"Installed patched MagicPodsCore ({tag}) and enabled auto-switch."
        if needs_decky_restart and os.geteuid() == 0:
            hint += " Decky is reloading to start the new binary."
        if not bluez.get("apple_device_id_configured"):
            hint += " Enable Apple DeviceID (004C) for 2-device multipoint."
        return {
            "ok": True,
            "tag_name": tag,
            "targets": installed_kinds,
            "message": hint,
        }

    def _enable_apple_device_id_sync(self) -> Dict[str, Any]:
        if os.geteuid() != 0:
            return {
                "ok": False,
                "error": "Requires root privileges. Run install.sh from Konsole to configure /etc/bluetooth/main.conf.",
            }
        conf_path = Path("/etc/bluetooth/main.conf")
        if not conf_path.is_file():
            return {"ok": False, "error": f"{conf_path} not found"}

        if self._check_bluez_device_id().get("apple_device_id_configured"):
            return {"ok": True, "message": "Apple DeviceID (004C) is already configured."}

        bak_path = Path("/etc/bluetooth/main.conf.bak-pre-deviceid")
        if not bak_path.exists():
            shutil.copy2(conf_path, bak_path)

        lines = conf_path.read_text(encoding="utf-8", errors="ignore").splitlines(keepends=True)
        target = "DeviceID = bluetooth:004C:0000:0000\n"
        out = []
        in_general = False
        replaced = False
        has_general = False
        for line in lines:
            stripped = line.strip()
            if stripped.startswith("[") and stripped.endswith("]"):
                if in_general and not replaced:
                    out.append(target)
                    replaced = True
                in_general = stripped == "[General]"
                if in_general:
                    has_general = True
                out.append(line)
                continue
            if in_general and re.match(r"^[#;\s]*DeviceID\s*=", line):
                if not replaced:
                    out.append(target)
                    replaced = True
                continue
            out.append(line)
        if in_general and not replaced:
            out.append(target)
        if not has_general:
            out.insert(0, "[General]\n" + target + "\n")
        conf_path.write_text("".join(out), encoding="utf-8")

        subprocess.run(["systemctl", "restart", "bluetooth.service"], check=False)
        time.sleep(1.0)
        subprocess.run(["bluetoothctl", "power", "on"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
        return {
            "ok": True,
            "message": "Configured Apple DeviceID (004C) and restarted Bluetooth. Forget and re-pair your AirPods once.",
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
    def _ssl_context() -> ssl.SSLContext:
        """Build a verified SSL context that works inside Decky's frozen PyInstaller Python on SteamOS."""
        ctx = ssl.create_default_context()
        # Decky's bundled OpenSSL often points at /usr/lib/ssl, which is absent on SteamOS.
        # Load certifi (bundled by Decky) plus standard Linux system CA bundles if present.
        try:
            import certifi  # type: ignore

            ca = certifi.where()
            if ca and os.path.isfile(ca):
                ctx.load_verify_locations(cafile=ca)
        except Exception:
            pass
        for ca_path in (
            "/etc/ssl/cert.pem",
            "/etc/ssl/certs/ca-certificates.crt",
            "/etc/pki/tls/certs/ca-bundle.crt",
            "/etc/ssl/ca-bundle.pem",
        ):
            if os.path.isfile(ca_path):
                try:
                    ctx.load_verify_locations(cafile=ca_path)
                    break
                except Exception:
                    pass
        return ctx

    @classmethod
    def _http_get_bytes(cls, url: str, timeout: float = 20.0) -> bytes:
        req = urllib.request.Request(
            url,
            headers={
                "User-Agent": UPDATE_USER_AGENT,
                "Accept": "application/vnd.github+json, application/octet-stream, */*",
            },
        )
        try:
            with urllib.request.urlopen(req, timeout=timeout, context=cls._ssl_context()) as resp:
                return resp.read()
        except Exception as primary_exc:
            # Fallback to system curl (uses OS libcurl + CA store directly) if frozen Python TLS fails.
            curl_bin = shutil.which("curl")
            if not curl_bin:
                raise primary_exc
            proc = subprocess.run(
                [
                    curl_bin,
                    "-fsSL",
                    "--max-time",
                    str(max(5, int(timeout))),
                    "-A",
                    UPDATE_USER_AGENT,
                    "-H",
                    "Accept: application/vnd.github+json, application/octet-stream, */*",
                    url,
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            if proc.returncode == 0:
                return proc.stdout
            err_tail = proc.stderr.decode("utf-8", errors="replace").strip()
            raise RuntimeError(f"{primary_exc} (curl fallback failed: {err_tail or proc.returncode})") from primary_exc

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
                if (app_src / "scripts").is_dir():
                    shutil.copytree(app_src / "scripts", app_dest / "scripts", dirs_exist_ok=True)
                    recenter_dst = app_dest / "scripts" / "recenter.sh"
                    if recenter_dst.is_file():
                        recenter_dst.chmod(0o755)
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
                        "sleep 1 && (systemctl --user restart spatialpods.service 2>/dev/null || systemctl --user restart spatialpods-millennium.service)",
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
            if not os.access(self._plugin_dir, os.W_OK):
                return {
                    "ok": False,
                    "error": (
                        f"Plugin directory {self._plugin_dir} is not writable "
                        f"(running as uid={os.geteuid()}; requires plugin.json flags=[\"root\"])."
                    ),
                }
            self._stop_daemon()
            try:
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
                        if item.name == "dist" and dest.is_dir():
                            shutil.rmtree(dest, ignore_errors=True)
                        shutil.copytree(item, dest, dirs_exist_ok=True)
                    else:
                        shutil.copy2(item, dest)
            except Exception:
                self._start_daemon()
                raise
            self._start_daemon()
            # Trigger a clean asynchronous Decky reload so the updated main.py + dist/index.js load automatically.
            if os.geteuid() == 0 and shutil.which("systemctl"):
                subprocess.Popen(
                    [
                        "/bin/sh",
                        "-c",
                        "sleep 1.2 && systemctl restart plugin_loader.service",
                    ],
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    start_new_session=True,
                )
                hint = f"Updated to v{info.get('latest_version')}! Reloading Decky Loader…"
            else:
                hint = f"Updated to v{info.get('latest_version')}! Reload SpatialPods or restart Decky to load the updated UI."
            return {
                "ok": True,
                "updated_to": info.get("latest_version"),
                "restart_hint": hint,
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
            resp = self._send_ipc({"cmd": "set_config", "config": cfg}, timeout=6.0)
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
            resp = self._send_ipc({"cmd": "set_codec", "profile": str(profile)}, timeout=8.0)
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

    async def apply_preset(self, preset_id: str) -> Dict[str, Any]:
        preset = ACOUSTIC_PRESETS.get(str(preset_id).strip().lower())
        if not preset:
            return self._decorate({"ok": False, "error": f"Unknown preset: {preset_id}"})
        return await self.set_config(dict(preset))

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
            resp = self._send_ipc(
                {"cmd": "set_config", "config": self._effective_config()}, timeout=6.0
            )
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
            decky.logger.exception("SpatialPods self-update failed")
            return {"ok": False, "error": f"Update failed: {exc}"}

    async def install_magicpods_core(self) -> Dict[str, Any]:
        try:
            res = await asyncio.to_thread(self._install_magicpods_core_sync)
            return res
        except Exception as exc:
            return {"ok": False, "error": f"Failed to install MagicPodsCore: {exc}"}

    async def enable_apple_device_id(self) -> Dict[str, Any]:
        try:
            res = await asyncio.to_thread(self._enable_apple_device_id_sync)
            return res
        except Exception as exc:
            return {"ok": False, "error": f"Failed to configure BlueZ DeviceID: {exc}"}

    async def restart_daemon(self) -> Dict[str, Any]:
        self._stop_daemon()
        await asyncio.sleep(0.2)
        if self._start_daemon():
            resp = await self._sync_config_with_retry(attempts=25)
            return self._decorate(resp)
        return self._decorate({"ok": False, "error": "Failed to restart spatialpods-daemon"})
