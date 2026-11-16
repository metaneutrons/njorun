# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Door intercom bridge between HA camera WebRTC and the D1001 PCM transport."""

from __future__ import annotations

import asyncio
from collections.abc import Callable
from contextlib import suppress
from fractions import Fraction
import secrets
from typing import Any, Final
from urllib.parse import urlsplit

from aiortc import (
    MediaStreamError,
    MediaStreamTrack,
    RTCConfiguration,
    RTCIceServer,
    RTCPeerConnection,
    RTCSessionDescription,
)
from aiortc.sdp import candidate_from_sdp
from av import AudioFrame, AudioResampler

from homeassistant.components.camera.helper import get_camera_from_entity_id
from homeassistant.components.camera.webrtc import (
    WebRTCAnswer,
    WebRTCCandidate,
    WebRTCError,
)
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers.network import get_url

from .audio_transport import AudioDatagramSession, create_audio_session
from .runtime import NjorunRuntime, RuntimeError

_PCM_RATE: Final = 16_000
_PCM_BYTES_PER_SAMPLE: Final = 2
_PCM_FRAME_BYTES: Final = 640
_SESSION_CONNECT_TIMEOUT: Final = 15


class TabletMicrophoneTrack(MediaStreamTrack):
    """Expose authenticated tablet PCM as a monotonically timed WebRTC audio track."""

    kind = "audio"

    def __init__(self, session: AudioDatagramSession) -> None:
        super().__init__()
        self._frames = session.audio_frames().__aiter__()
        self._pts = 0

    async def recv(self) -> AudioFrame:
        """Return one 16-kHz mono frame, or end when the tablet closes its stream."""
        try:
            payload = await anext(self._frames)
        except StopAsyncIteration as err:
            raise MediaStreamError from err
        samples = len(payload) // _PCM_BYTES_PER_SAMPLE
        frame = AudioFrame(format="s16", layout="mono", samples=samples)
        frame.planes[0].update(payload)
        frame.sample_rate = _PCM_RATE
        frame.pts = self._pts
        frame.time_base = Fraction(1, _PCM_RATE)
        self._pts += samples
        return frame


def _rtc_configuration(camera: Any) -> RTCConfiguration:
    """Translate HA's public WebRTC client configuration to aiortc."""
    source = camera.async_get_webrtc_client_configuration().configuration
    servers = []
    for item in source.ice_servers:
        servers.append(
            RTCIceServer(
                urls=item.urls,
                username=getattr(item, "username", None),
                credential=getattr(item, "credential", None),
            )
        )
    return RTCConfiguration(iceServers=servers)


def _candidate(message: WebRTCCandidate) -> Any:
    """Convert one HA candidate event to aiortc's candidate model."""
    value = message.candidate
    text = value.candidate
    if text.startswith("candidate:"):
        text = text.removeprefix("candidate:")
    candidate = candidate_from_sdp(text)
    candidate.sdpMid = getattr(value, "sdp_mid", None)
    candidate.sdpMLineIndex = getattr(value, "sdp_m_line_index", None)
    return candidate


class IntercomSession:
    """One bounded camera/talkback session for one tablet."""

    def __init__(
        self,
        runtime: NjorunRuntime,
        tablet_id: str,
        camera: Any,
        on_closed: Callable[[IntercomSession], None],
    ) -> None:
        self.runtime = runtime
        self.tablet_id = tablet_id
        self.camera = camera
        self.camera_entity_id = camera.entity_id
        self.on_closed = on_closed
        self.session_id = secrets.token_hex(16)
        self.audio: AudioDatagramSession | None = None
        self.peer: RTCPeerConnection | None = None
        self.input_was_enabled = False
        self.closed = False
        self._signals: asyncio.Queue[Any] = asyncio.Queue(32)
        self._tasks: set[asyncio.Task[Any]] = set()
        self._answer: asyncio.Future[None] | None = None
        self._connected = asyncio.Event()
        self._failed = asyncio.Event()

    async def start(self) -> None:
        """Start tablet PCM first, then negotiate send/receive audio with the camera."""
        telemetry = self.runtime.telemetry(self.tablet_id)
        audio_state = telemetry.get("audio") if telemetry else None
        self.input_was_enabled = bool(audio_state and audio_state.get("input_enabled"))
        if not self.input_was_enabled:
            await self.runtime.async_send_command(
                self.tablet_id, "audio", {"operation": "set_input", "enabled": True}
            )

        key = secrets.token_bytes(32)
        self.audio, port = await create_audio_session(key)
        host = urlsplit(
            get_url(self.runtime.hass, prefer_external=False, allow_cloud=False)
        ).hostname
        if host is None:
            raise HomeAssistantError("Home Assistant has no local intercom endpoint")
        await self.runtime.async_send_command(
            self.tablet_id,
            "audio",
            {
                "operation": "stream_start",
                "host": host,
                "port": port,
                "key": key.hex(),
                "mode": "intercom",
            },
        )
        async with asyncio.timeout(_SESSION_CONNECT_TIMEOUT):
            await self.audio.connected.wait()

        self.peer = RTCPeerConnection(_rtc_configuration(self.camera))
        self.peer.addTrack(TabletMicrophoneTrack(self.audio))
        # Use the same camera peer for picture and talkback.
        self.peer.addTransceiver("video", direction="recvonly")

        @self.peer.on("track")
        def track_received(track: MediaStreamTrack) -> None:
            if track.kind == "audio":
                self._start_task(self._play_camera_audio(track), "camera-audio")
            elif track.kind == "video" and (manager := getattr(self.runtime, "video", None)):
                from .camera_video_source import publish_video_track  # noqa: PLC0415

                def publish(jpeg: bytes) -> None:
                    manager.publish_intercom(self.tablet_id, self.camera_entity_id, jpeg)

                self._start_task(publish_video_track(track, publish), "camera-video")

        @self.peer.on("connectionstatechange")
        def connection_changed() -> None:
            if self.peer is None or self.closed:
                return
            if self.peer.connectionState == "connected":
                self._connected.set()
            elif self.peer.connectionState in {"failed", "closed"}:
                self._failed.set()

        loop = asyncio.get_running_loop()
        self._answer = loop.create_future()
        self._start_task(self._consume_signals(), "camera-signaling")
        self._start_task(self._watch_failure(), "camera-lifecycle")

        offer = await self.peer.createOffer()
        await self.peer.setLocalDescription(offer)
        local = self.peer.localDescription
        if local is None:
            raise HomeAssistantError("WebRTC did not create a local offer")

        def receive_message(message: Any) -> None:
            loop.call_soon_threadsafe(self._enqueue_signal, message)

        await self.camera.async_handle_async_webrtc_offer(
            local.sdp, self.session_id, receive_message
        )
        async with asyncio.timeout(_SESSION_CONNECT_TIMEOUT):
            await self._answer
            await self._wait_for_connection()

    async def _wait_for_connection(self) -> None:
        connected = asyncio.create_task(self._connected.wait())
        failed = asyncio.create_task(self._failed.wait())
        try:
            done, _pending = await asyncio.wait(
                {connected, failed}, return_when=asyncio.FIRST_COMPLETED
            )
            if failed in done and failed.result():
                raise HomeAssistantError("Camera WebRTC connection failed")
        finally:
            for task in (connected, failed):
                if not task.done():
                    task.cancel()
            await asyncio.gather(connected, failed, return_exceptions=True)

    def _enqueue_signal(self, message: Any) -> None:
        if self.closed:
            return
        if self._signals.full():
            self._failed.set()
            return
        self._signals.put_nowait(message)

    async def _consume_signals(self) -> None:
        while not self.closed:
            message = await self._signals.get()
            try:
                if isinstance(message, WebRTCAnswer):
                    if self.peer is None:
                        return
                    await self.peer.setRemoteDescription(
                        RTCSessionDescription(sdp=message.answer, type="answer")
                    )
                    if self._answer is not None and not self._answer.done():
                        self._answer.set_result(None)
                elif isinstance(message, WebRTCCandidate):
                    if self.peer is not None:
                        await self.peer.addIceCandidate(_candidate(message))
                elif isinstance(message, WebRTCError):
                    error = HomeAssistantError(message.message)
                    if self._answer is not None and not self._answer.done():
                        self._answer.set_exception(error)
                    self._failed.set()
            except Exception as err:
                if self._answer is not None and not self._answer.done():
                    self._answer.set_exception(err)
                self._failed.set()

    async def _play_camera_audio(self, track: MediaStreamTrack) -> None:
        """Resample remote audio and keep the tablet queue close to real time."""
        if self.audio is None:
            return
        resampler = AudioResampler(format="s16", layout="mono", rate=_PCM_RATE)
        buffered = bytearray()
        try:
            while not self.closed:
                frame = await track.recv()
                for output in resampler.resample(frame):
                    buffered.extend(bytes(output.planes[0])[: output.samples * 2])
                    while len(buffered) >= _PCM_FRAME_BYTES:
                        if not self.audio.send_pcm(bytes(buffered[:_PCM_FRAME_BYTES])):
                            return
                        del buffered[:_PCM_FRAME_BYTES]
        except MediaStreamError:
            self._failed.set()

    async def _watch_failure(self) -> None:
        await self._failed.wait()
        if not self.closed:
            await self.close()

    def _start_task(self, coro: Any, suffix: str) -> None:
        task = self.runtime.entry.async_create_background_task(
            self.runtime.hass,
            coro,
            f"njorun_intercom_{self.tablet_id}_{suffix}",
        )
        self._tasks.add(task)
        task.add_done_callback(self._tasks.discard)

    async def close(self) -> None:
        """Release the camera, WebRTC peer, UDP endpoint and temporary microphone state."""
        if self.closed:
            return
        self.closed = True
        current = asyncio.current_task()
        for task in tuple(self._tasks):
            if task is not current:
                task.cancel()
        for task in tuple(self._tasks):
            if task is not current:
                with suppress(asyncio.CancelledError):
                    await task
        self._tasks.clear()
        if self.peer is not None:
            await self.peer.close()
            self.peer = None
        self.camera.close_webrtc_session(self.session_id)
        if self.audio is not None:
            self.audio.close()
            self.audio = None
        with suppress(RuntimeError):
            await self.runtime.async_send_command(
                self.tablet_id, "audio", {"operation": "stream_stop"}
            )
        if not self.input_was_enabled:
            with suppress(RuntimeError):
                await self.runtime.async_send_command(
                    self.tablet_id, "audio", {"operation": "set_input", "enabled": False}
                )
        self.on_closed(self)


class IntercomManager:
    """Own at most one intercom call per tablet and enforce the HA profile mapping."""

    def __init__(self, runtime: NjorunRuntime) -> None:
        self.runtime = runtime
        self.sessions: dict[str, IntercomSession] = {}
        self.jobs: dict[str, asyncio.Task[Any]] = {}
        self.states: dict[str, dict[str, Any]] = {}
        self._lock = asyncio.Lock()

    def request_start(self, tablet_id: str) -> dict[str, Any]:
        """Validate synchronously, then negotiate without blocking the tablet WebSocket."""
        camera = self._resolve_camera(tablet_id)
        current = self.jobs.get(tablet_id)
        if current is not None and not current.done():
            return self.status(tablet_id)
        self.states[tablet_id] = {
            "state": "starting",
            "camera_entity_id": camera.entity_id,
            "error": "",
        }
        task = self.runtime.entry.async_create_background_task(
            self.runtime.hass,
            self._run_start(tablet_id),
            f"njorun_intercom_{tablet_id}_start",
        )
        self.jobs[tablet_id] = task
        task.add_done_callback(lambda done: self._job_done(tablet_id, done))
        return self.status(tablet_id)

    def request_stop(self, tablet_id: str) -> dict[str, Any]:
        """Schedule teardown so the request connection remains available for live commands."""
        current = self.jobs.get(tablet_id)
        if current is not None and not current.done():
            current.cancel()
        self.states[tablet_id] = {
            "state": "stopping",
            "camera_entity_id": self.active_camera(tablet_id) or "",
            "error": "",
        }
        task = self.runtime.entry.async_create_background_task(
            self.runtime.hass,
            self._run_stop(tablet_id),
            f"njorun_intercom_{tablet_id}_stop",
        )
        self.jobs[tablet_id] = task
        task.add_done_callback(lambda done: self._job_done(tablet_id, done))
        return self.status(tablet_id)

    async def _run_start(self, tablet_id: str) -> None:
        try:
            camera = await self.start(tablet_id)
            self.states[tablet_id] = {
                "state": "active",
                "camera_entity_id": camera,
                "error": "",
            }
        except asyncio.CancelledError:
            await self.stop(tablet_id)
            raise
        except Exception:
            self.states[tablet_id] = {
                "state": "error",
                "camera_entity_id": "",
                "error": "Could not establish camera talkback",
            }

    async def _run_stop(self, tablet_id: str) -> None:
        await self.stop(tablet_id)
        self.states[tablet_id] = {
            "state": "idle",
            "camera_entity_id": "",
            "error": "",
        }

    def _job_done(self, tablet_id: str, task: asyncio.Task[Any]) -> None:
        if self.jobs.get(tablet_id) is task:
            self.jobs.pop(tablet_id, None)

    def status(self, tablet_id: str) -> dict[str, Any]:
        """Return bounded UI state without session, ICE or camera credentials."""
        return dict(
            self.states.get(
                tablet_id,
                {"state": "idle", "camera_entity_id": "", "error": ""},
            )
        )

    def _resolve_camera(self, tablet_id: str) -> Any:
        tablet = self.runtime.configuration.tablets.get(tablet_id)
        if tablet is None:
            raise HomeAssistantError("Unknown tablet")
        audio = tablet["capabilities"].get("audio", {})
        if audio.get("duplex") is not True:
            raise HomeAssistantError("Tablet does not support duplex audio")
        camera_entity_id = self.runtime.configuration.snapshot(tablet_id).settings[
            "intercom_camera"
        ]
        if not camera_entity_id:
            raise HomeAssistantError("No door intercom camera is configured")
        camera = get_camera_from_entity_id(self.runtime.hass, camera_entity_id)
        if not getattr(camera.camera_capabilities, "two_way_audio", False):
            raise HomeAssistantError(
                "Camera two-way audio is unavailable; enable the Home Assistant Labs feature"
            )
        return camera

    async def start(self, tablet_id: str) -> str:
        """Start the configured camera only when HA exposes two-way audio."""
        async with self._lock:
            await self._stop_locked(tablet_id)
            camera = self._resolve_camera(tablet_id)
            session = IntercomSession(self.runtime, tablet_id, camera, self._closed)
            self.sessions[tablet_id] = session
            try:
                await session.start()
            except Exception:
                await session.close()
                raise
            return camera.entity_id

    async def stop(self, tablet_id: str) -> None:
        """Stop an active call; stopping an idle tablet is idempotent."""
        async with self._lock:
            await self._stop_locked(tablet_id)

    async def _stop_locked(self, tablet_id: str) -> None:
        session = self.sessions.pop(tablet_id, None)
        if session is not None:
            await session.close()

    def _closed(self, session: IntercomSession) -> None:
        if self.sessions.get(session.tablet_id) is session:
            self.sessions.pop(session.tablet_id, None)
        if session._failed.is_set():
            self.states[session.tablet_id] = {
                "state": "error",
                "camera_entity_id": "",
                "error": "Camera talkback connection ended",
            }
        elif self.states.get(session.tablet_id, {}).get("state") == "active":
            self.states[session.tablet_id] = {
                "state": "idle",
                "camera_entity_id": "",
                "error": "",
            }

    def active_camera(self, tablet_id: str) -> str | None:
        """Return the active camera without exposing session or ICE data."""
        session = self.sessions.get(tablet_id)
        return None if session is None or session.closed else session.camera_entity_id

    async def close(self) -> None:
        """Close every ephemeral session during integration unload."""
        for task in tuple(self.jobs.values()):
            task.cancel()
        for task in tuple(self.jobs.values()):
            with suppress(asyncio.CancelledError):
                await task
        self.jobs.clear()
        async with self._lock:
            for tablet_id in tuple(self.sessions):
                await self._stop_locked(tablet_id)
        self.states.clear()
