# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0
"""Converted notification sounds, durable HA library and authenticated tablet transfer."""
from __future__ import annotations

import asyncio
import base64
from copy import deepcopy
from datetime import timedelta
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time
from typing import Any
import wave

BUILTINS = ("chime", "success", "warning", "error", "alarm")
PCM_BYTES_PER_SECOND = 32000
MAX_SOUND_BYTES = 960000
MAX_UPLOAD_BYTES = 10 * 1024 * 1024
MAX_SOUNDS = 32
CHUNK_BYTES = 2048
_ID = re.compile(r"[A-Za-z0-9_-]{1,48}\Z")
_SHA = re.compile(r"[0-9a-f]{64}\Z")

class SoundError(ValueError):
    """A bounded, user-facing sound library or conversion error."""


def valid_sound_command(name: str, value: Any) -> bool:
    if not isinstance(value, dict):
        return False
    if name == "sound_status":
        return value == {}
    if not isinstance(value.get("id"), str) or not _ID.fullmatch(value["id"]):
        return False
    if name in ("sound_commit", "sound_delete"):
        return set(value) == {"id"}
    if name == "sound_begin":
        return (set(value) == {"id", "bytes", "sha256"}
                and type(value["bytes"]) is int and 2 <= value["bytes"] <= MAX_SOUND_BYTES
                and value["bytes"] % 2 == 0 and isinstance(value["sha256"], str)
                and _SHA.fullmatch(value["sha256"]) is not None)
    if name != "sound_chunk" or set(value) != {"id", "offset", "data"}:
        return False
    if (type(value["offset"]) is not int or not 0 <= value["offset"] < MAX_SOUND_BYTES
            or value["offset"] % 2 or not isinstance(value["data"], str)
            or len(value["data"]) > 2732):
        return False
    try:
        data = base64.b64decode(value["data"], validate=True)
    except (ValueError, UnicodeEncodeError):
        return False
    return (0 < len(data) <= CHUNK_BYTES and len(data) % 2 == 0
            and value["offset"] + len(data) <= MAX_SOUND_BYTES)


def convert_audio(path: Path, ffmpeg: str) -> bytes:
    """Decode a local bounded upload in an executor; no remote or playlist inputs."""
    if not path.is_file() or not 0 < path.stat().st_size <= MAX_UPLOAD_BYTES:
        raise SoundError("Upload must contain at most 10 MiB")
    # A fixed demuxer allowlist excludes playlists and external resource protocols. Output is
    # capped just beyond 30 seconds so long files are rejected rather than silently truncated.
    command = [ffmpeg, "-nostdin", "-hide_banner", "-loglevel", "error",
               "-protocol_whitelist", "file,pipe", "-format_whitelist",
               "wav,mp3,flac,ogg,mov,aac,matroska,webm", "-i", str(path),
               "-map", "0:a:0", "-vn", "-sn", "-dn", "-ac", "1", "-ar", "16000",
               "-t", "30.001", "-c:a", "pcm_s16le", "-f", "s16le", "pipe:1"]
    try:
        result = subprocess.run(command, capture_output=True, timeout=30, check=False)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise SoundError("Audio conversion unavailable or timed out") from error
    if result.returncode or not result.stdout:
        raise SoundError("The file does not contain a supported audio stream")
    if len(result.stdout) > MAX_SOUND_BYTES or len(result.stdout) % 2:
        raise SoundError("Sound must be at most 30 seconds long")
    return result.stdout


def _name(value: str) -> str:
    if (not isinstance(value, str) or not value.strip() or len(value) > 80
            or any(ord(char) < 32 or ord(char) == 127 for char in value)):
        raise SoundError("Sound name must contain 1–80 printable characters")
    return value.strip()


def _atomic(path: Path, data: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    descriptor, temporary = tempfile.mkstemp(prefix=".pending-", dir=path.parent)
    try:
        with os.fdopen(descriptor, "wb") as output:
            output.write(data)
            output.flush()
            os.fsync(output.fileno())
        os.replace(temporary, path)
    finally:
        Path(temporary).unlink(missing_ok=True)


class SoundLibrary:
    """Filesystem work only; callers run these methods in HA's executor."""
    def __init__(self, root: Path) -> None:
        self.root = root
        self.assets: dict[str, dict[str, Any]] = {}
        self.deleted: set[str] = set()

    def load(self) -> None:
        path = self.root / "catalog.json"
        if not path.exists():
            return
        if path.stat().st_size > 32768:
            raise SoundError("Sound catalogue is too large")
        try:
            catalog = json.loads(path.read_text())
            if set(catalog) != {"version", "assets", "deleted"} or type(catalog["version"]) is not int or catalog["version"] != 1:
                raise ValueError
            assets, deleted = catalog["assets"], catalog["deleted"]
            if not isinstance(assets, list) or len(assets) > MAX_SOUNDS:
                raise ValueError
            if not isinstance(deleted, list) or len(deleted) > 256:
                raise ValueError
            parsed = {}
            for asset in assets:
                if (not isinstance(asset, dict) or set(asset) != {"id", "name", "bytes", "sha256"}
                        or not valid_sound_command("sound_begin", {k: asset[k] for k in ("id", "bytes", "sha256")})
                        or asset["id"] in parsed):
                    raise ValueError
                _name(asset["name"])
                parsed[asset["id"]] = asset
            if any(not isinstance(item, str) or not _ID.fullmatch(item) for item in deleted):
                raise ValueError
            self.assets = parsed
            self.deleted = set(deleted)
        except (ValueError, KeyError, TypeError) as error:
            raise SoundError("Invalid stored sound catalogue") from error

    def save(self) -> None:
        catalog = {"version": 1, "assets": list(self.assets.values()), "deleted": sorted(self.deleted)}
        _atomic(self.root / "catalog.json", json.dumps(catalog, ensure_ascii=False).encode())

    def add(self, name: str, pcm: bytes) -> dict[str, Any]:
        name = _name(name)
        digest = hashlib.sha256(pcm).hexdigest()
        identity = digest[:32]
        if not 0 < len(pcm) <= MAX_SOUND_BYTES or len(pcm) % 2:
            raise SoundError("Invalid converted audio")
        if identity not in self.assets and len(self.assets) >= MAX_SOUNDS:
            raise SoundError("The sound library is full (32 sounds)")
        asset = {"id": identity, "name": name, "bytes": len(pcm), "sha256": digest}
        _atomic(self.root / f"{identity}.pcm", pcm)
        previous, deleted = deepcopy(self.assets), set(self.deleted)
        self.assets = {**self.assets, identity: asset}
        self.deleted = self.deleted - {identity}
        try:
            self.save()
        except OSError:
            self.assets, self.deleted = previous, deleted
            raise
        return deepcopy(asset)

    def read(self, identity: str) -> bytes:
        asset = self.assets.get(identity)
        if asset is None:
            raise SoundError("Unknown sound")
        path = self.root / f"{identity}.pcm"
        if not path.is_file() or path.stat().st_size != asset["bytes"]:
            raise SoundError("Stored sound is missing or damaged")
        data = path.read_bytes()
        if hashlib.sha256(data).hexdigest() != asset["sha256"]:
            raise SoundError("Stored sound checksum mismatch")
        return data

    def rename(self, identity: str, name: str) -> None:
        if identity not in self.assets:
            raise SoundError("Unknown sound")
        previous = self.assets
        self.assets = {**self.assets, identity: {**self.assets[identity], "name": _name(name)}}
        try:
            self.save()
        except OSError:
            self.assets = previous
            raise

    def remove(self, identity: str) -> None:
        if identity not in self.assets:
            raise SoundError("Unknown sound")
        previous, deleted = self.assets, self.deleted
        self.assets = {key: value for key, value in self.assets.items() if key != identity}
        # The catalog is authoritative on reconnect; this bounded history is diagnostic only.
        self.deleted = set(sorted(self.deleted - {identity})[-255:]) | {identity}
        try:
            self.save()
        except OSError:
            self.assets, self.deleted = previous, deleted
            raise
        (self.root / f"{identity}.pcm").unlink(missing_ok=True)


def referenced_sounds(profiles: dict[str, Any]) -> set[str]:
    return {profile["sound"][7:] for profile in profiles.values()
            if isinstance(profile, dict) and isinstance(profile.get("sound"), str)
            and profile["sound"].startswith("custom:")}


class SoundsManager:
    """HA-facing library; commands carry assets only inside the paired encrypted session."""
    def __init__(self, runtime: Any) -> None:
        self.runtime = runtime
        self.hass = runtime.hass
        self.library = SoundLibrary(Path(self.hass.config.path("njorun_assets", runtime.entry.entry_id)))
        self._lock = asyncio.Lock()
        self._transfers: dict[str, asyncio.Lock] = {}
        self._deleting: set[str] = set()

    async def async_load(self) -> None:
        await self.hass.async_add_executor_job(self.library.load)

    def options(self) -> list[str]:
        return [*BUILTINS, *(f"custom:{item}" for item in self.library.assets if item not in self._deleting)]

    def labels(self) -> dict[str, str]:
        return {**{name: name for name in BUILTINS}, **{f"custom:{key}": value["name"] for key, value in self.library.assets.items()}}

    def records(self) -> list[dict[str, Any]]:
        return [{**deepcopy(asset), "seconds": asset["bytes"] / PCM_BYTES_PER_SECOND} for asset in self.library.assets.values()]

    def validate_profiles(self, profiles: dict[str, Any]) -> None:
        if any(f"custom:{identity}" not in self.options() for identity in referenced_sounds(profiles)):
            raise SoundError("A selected custom sound is missing or being deleted")

    async def upload(self, file_id: str, name: str) -> dict[str, Any]:
        from homeassistant.components.ffmpeg import get_ffmpeg_manager
        from homeassistant.components.file_upload import process_uploaded_file
        binary = get_ffmpeg_manager(self.hass).binary
        _name(name)
        def consume() -> dict[str, Any]:
            with process_uploaded_file(self.hass, file_id) as path:
                return self.library.add(name, convert_audio(path, binary))
        async with self._lock:
            result = await self.hass.async_add_executor_job(consume)
        self._update_entities()
        return result

    async def rename(self, identity: str, name: str) -> None:
        async with self._lock:
            await self.hass.async_add_executor_job(self.library.rename, identity, name)
        self._update_entities()

    async def delete(self, identity: str) -> None:
        async with self._lock:
            async with self.runtime._lock:
                all_settings = [profile["settings"] for profile in self.runtime.configuration.profiles.values()]
                all_settings += [tablet["overrides"] for tablet in self.runtime.configuration.tablets.values()]
                all_settings += [record["settings"] for record in self.runtime.applied.values()]
                all_settings += [operation.settings for operation in self.runtime.pending_operations.values()
                                 if operation.expires_at > time.time()]
                if any(identity in referenced_sounds(settings.get("notification_audio", {})) for settings in all_settings):
                    raise SoundError("Sound is used by a profile or tablet; select another sound and wait for the tablet to apply it first")
                self._deleting.add(identity)
                try:
                    await self.hass.async_add_executor_job(self.library.remove, identity)
                finally:
                    self._deleting.discard(identity)
        self._update_entities()
        # Reconcile the authoritative library catalog again when disconnected tablets reconnect.
        for tablet_id in self.runtime.configuration.tablets:
            if self.runtime.is_available(tablet_id):
                try:
                    await self.ensure_for_tablet(tablet_id, self.runtime.applied.get(tablet_id, {}).get("settings", {}).get("notification_audio", {}))
                except (ValueError, RuntimeError):
                    pass

    def preview_url(self, identity: str) -> str:
        from homeassistant.components.http.auth import async_sign_path
        if identity not in self.library.assets:
            raise SoundError("Unknown sound")
        return async_sign_path(self.hass, f"/api/njorun/sounds/{self.runtime.entry.entry_id}/{identity}.wav", timedelta(minutes=5))

    async def preview_bytes(self, identity: str) -> bytes:
        def encode() -> bytes:
            data = self.library.read(identity)
            output = io.BytesIO()
            with wave.open(output, "wb") as wav:
                wav.setnchannels(1)
                wav.setsampwidth(2)
                wav.setframerate(16000)
                wav.writeframes(data)
            return output.getvalue()
        return await self.hass.async_add_executor_job(encode)

    async def ensure_for_tablet(self, tablet_id: str, profiles: dict[str, Any]) -> None:
        needed = referenced_sounds(profiles)
        capability = self.runtime.configuration.tablets[tablet_id]["capabilities"]
        if capability.get("asset_storage") is not True:
            if needed:
                raise SoundError("Tablet does not support custom sounds")
            return
        async with self._transfers.setdefault(tablet_id, asyncio.Lock()):
            async with self._lock:
                self.validate_profiles(profiles)
                await self.runtime.async_send_command(tablet_id, "sound_status", {})
                status = self.runtime.asset_status(tablet_id)
                if status is None:
                    raise SoundError("Tablet did not report asset storage")
                present = set(status["sounds"])
                active = referenced_sounds(self.runtime.applied.get(tablet_id, {}).get("settings", {}).get("notification_audio", {}))
                # Preserve the last acknowledged configuration until its replacement is applied.
                # Everything else is a cache; HA retains the converted source.
                desired = referenced_sounds(self.runtime.configuration.snapshot(tablet_id).settings.get("notification_audio", {}))
                # A post-ACK/delete cleanup can run while a newer desired revision is staged.
                # Protect its assets as well, even if this caller holds an older profile.
                pending: set[str] = set()
                for operation in self.runtime.pending_operations.values():
                    if operation.tablet_id == tablet_id and operation.expires_at > time.time():
                        pending |= referenced_sounds(operation.settings.get("notification_audio", {}))
                keep = needed | ((active | desired | pending) & self.library.assets.keys())
                for identity in present - keep:
                    await self.runtime.async_send_command(tablet_id, "sound_delete", {"id": identity})
                    present.discard(identity)
                missing = needed - present
                required = sum(self.library.assets[item]["bytes"] for item in missing)
                status = self.runtime.asset_status(tablet_id)
                if status is None or required > status["upload_free_bytes"]:
                    seconds = 0 if status is None else status["upload_free_bytes"] // PCM_BYTES_PER_SECOND
                    raise SoundError(f"Not enough asset storage; about {seconds} seconds of audio remain")
                for identity in sorted(missing):
                    asset = self.library.assets[identity]
                    pcm = await self.hass.async_add_executor_job(self.library.read, identity)
                    await self.runtime.async_send_command(tablet_id, "sound_begin", {key: asset[key] for key in ("id", "bytes", "sha256")})
                    for offset in range(0, len(pcm), CHUNK_BYTES):
                        await self.runtime.async_send_command(tablet_id, "sound_chunk", {"id": identity, "offset": offset,
                            "data": base64.b64encode(pcm[offset:offset+CHUNK_BYTES]).decode("ascii")})
                    await self.runtime.async_send_command(tablet_id, "sound_commit", {"id": identity})

    def _update_entities(self) -> None:
        for tablet_id in self.runtime.configuration.tablets:
            self.runtime.async_write_tablet_state(tablet_id)


def register_preview_view(hass: Any) -> None:
    from aiohttp import web
    from homeassistant.components.http import HomeAssistantView
    from .const import DOMAIN
    class SoundPreviewView(HomeAssistantView):
        url = "/api/njorun/sounds/{entry_id}/{sound_id}.wav"
        name = "api:njorun:sounds"
        requires_auth = True
        async def get(self, request: Any, entry_id: str, sound_id: str) -> Any:
            runtime = hass.data.get(DOMAIN, {}).get("entries", {}).get(entry_id)
            manager = getattr(runtime, "sound_library", None)
            if manager is None:
                raise web.HTTPNotFound
            try:
                data = await manager.preview_bytes(sound_id)
            except (SoundError, OSError) as error:
                raise web.HTTPNotFound from error
            return web.Response(body=data, content_type="audio/wav", headers={"Cache-Control": "private, no-store"})
    hass.http.register_view(SoundPreviewView())
