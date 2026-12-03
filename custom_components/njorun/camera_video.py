# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Transient HA camera previews for tablets with a live management session."""

from __future__ import annotations

import asyncio
import secrets
import time
from typing import Any
from urllib.parse import urlsplit

from homeassistant.helpers.network import get_url

from .camera_video_source import run_camera_source
from .runtime import NjorunRuntime, RuntimeError
from .video_transport import create_video_session

_CLIENT_TIMEOUT = 6
_STARTUP_TIMEOUT = 36
_FRAME_TIMEOUT = 5


class Preview:
    """At most one JPEG waiting for the network, even on a slow connection."""

    def __init__(self, request_id: int, camera: Any, talkback: bool) -> None:
        self.request_id = request_id
        self.camera = camera
        self.talkback = talkback
        self.jpeg: bytes | None = None
        self.ready = asyncio.Event()
        self.task: asyncio.Task[None] | None = None

    def publish(self, jpeg: bytes) -> None:
        self.jpeg = jpeg
        self.ready.set()


class CameraVideoManager:
    """Own each preview for the duration of its receiving tablet's lease."""

    def __init__(self, runtime: NjorunRuntime) -> None:
        self.runtime = runtime
        self.previews: dict[str, Preview] = {}

    def start(self, tablet: str, request_id: int, camera: Any, talkback: bool) -> None:
        if not self.runtime.live_part_offered(tablet, "video"):
            raise RuntimeError("Tablet video management is unavailable")
        old = self.previews.get(tablet)
        if old is not None and old.request_id == request_id:
            return
        preview = Preview(request_id, camera, talkback)
        self.previews[tablet] = preview
        if old is not None and old.task is not None:
            old.task.cancel()
        preview.task = self.runtime.entry.async_create_background_task(
            self.runtime.hass, self._run(tablet, preview, old), "njorun_camera_video"
        )
        preview.task.add_done_callback(lambda _done: self._finished(tablet, preview))

    def stop(self, tablet: str, request_id: int) -> None:
        preview = self.previews.get(tablet)
        if preview is not None and preview.request_id == request_id and preview.task is not None:
            preview.task.cancel()

    def publish_intercom(self, tablet: str, entity_id: str, jpeg: bytes) -> None:
        preview = self.previews.get(tablet)
        if preview is not None and preview.talkback and preview.camera.entity_id == entity_id:
            preview.publish(jpeg)

    async def close(self) -> None:
        tasks = [p.task for p in self.previews.values() if p.task is not None]
        for task in tasks:
            task.cancel()
        if tasks:
            await asyncio.gather(*tasks, return_exceptions=True)
        self.previews.clear()

    def _finished(self, tablet: str, preview: Preview) -> None:
        if self.previews.get(tablet) is preview:
            del self.previews[tablet]

    async def _run(self, tablet: str, preview: Preview, old: Preview | None) -> None:
        transport = None
        source = None
        try:
            if old is not None and old.task is not None:
                await asyncio.gather(old.task, return_exceptions=True)
            host = urlsplit(
                get_url(self.runtime.hass, prefer_external=False, allow_cloud=False)
            ).hostname
            if host is None:
                return
            key = secrets.token_bytes(32)
            transport, port = await create_video_session(key)
            await self.runtime.async_send_command(
                tablet, "video",
                {"request_id": preview.request_id, "host": host, "port": port, "key": key.hex()},
            )
            async with asyncio.timeout(_CLIENT_TIMEOUT):
                await transport.connected.wait()
            if not preview.talkback:
                source = asyncio.create_task(
                    run_camera_source(self.runtime.hass, preview.camera, preview.publish)
                )
            last_frame = None
            started = time.monotonic()
            while (
                self.runtime.live_part_offered(tablet, "video")
                and time.monotonic() - transport.last_seen <= _CLIENT_TIMEOUT
                and (time.monotonic() - started <= _STARTUP_TIMEOUT if last_frame is None
                     else time.monotonic() - last_frame <= _FRAME_TIMEOUT)
                and (source is None or not source.done())
            ):
                try:
                    async with asyncio.timeout(1):
                        await preview.ready.wait()
                except TimeoutError:
                    continue
                preview.ready.clear()
                jpeg = preview.jpeg
                preview.jpeg = None
                if jpeg is not None and await transport.send_jpeg(jpeg):
                    last_frame = time.monotonic()
        except Exception:
            # Camera/provider exceptions may embed credentials or camera URLs.
            # The tablet detects loss of frames and returns to its still preview.
            pass
        finally:
            if transport is not None:
                transport.close()
            if source is not None:
                source.cancel()
                await asyncio.gather(source, return_exceptions=True)
