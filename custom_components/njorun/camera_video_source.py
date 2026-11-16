# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Bounded JPEG frame sources for Home Assistant camera entities."""

from __future__ import annotations

import asyncio
from collections.abc import Callable
from contextlib import suppress
from fractions import Fraction
from queue import Empty, Full, Queue
import secrets
import threading
import time
from typing import Any, Final

from aiortc import (
    MediaStreamError,
    MediaStreamTrack,
    RTCConfiguration,
    RTCIceServer,
    RTCPeerConnection,
    RTCSessionDescription,
)
from aiortc.sdp import candidate_from_sdp
from av import VideoFrame

from homeassistant.components.camera.webrtc import (
    WebRTCAnswer,
    WebRTCCandidate,
    WebRTCError,
)
from homeassistant.exceptions import HomeAssistantError

_MAX_WIDTH: Final = 640
_MAX_HEIGHT: Final = 480
_MAX_JPEG_BYTES: Final = 52_800
_MAX_FRAME_RATE: Final = 6
_FRAME_INTERVAL: Final = 1 / _MAX_FRAME_RATE
_MAX_INPUT_PIXELS: Final = 16_000_000
_MAX_INPUT_DIMENSION: Final = 8_192
_SIGNAL_QUEUE_SIZE: Final = 32
_SOURCE_TIMEOUT: Final = 10
_WEBRTC_CONNECT_TIMEOUT: Final = 20
_PYAV_OPEN_TIMEOUT: Final = 5.0
_PYAV_QUEUE_SIZE: Final = 1


class CameraVideoSourceError(HomeAssistantError):
    """A camera source could not provide a usable video frame."""


def _rtc_configuration(camera: Any) -> RTCConfiguration:
    """Translate Home Assistant's camera ICE configuration for aiortc."""
    configuration = camera.async_get_webrtc_client_configuration().configuration
    servers = [
        RTCIceServer(
            urls=item.urls,
            username=getattr(item, "username", None),
            credential=getattr(item, "credential", None),
        )
        for item in configuration.ice_servers
    ]
    return RTCConfiguration(iceServers=servers)


def _candidate(message: WebRTCCandidate) -> Any:
    """Convert one Home Assistant ICE event to aiortc's candidate model."""
    value = message.candidate
    text = value.candidate
    if text.startswith("candidate:"):
        text = text.removeprefix("candidate:")
    candidate = candidate_from_sdp(text)
    candidate.sdpMid = getattr(value, "sdp_mid", None)
    candidate.sdpMLineIndex = getattr(value, "sdp_m_line_index", None)
    return candidate


class _JpegEncoder:
    """Encode bounded baseline JPEG frames with one reusable PyAV context."""

    def __init__(self) -> None:
        import av

        self._av = av
        self._codec: Any = None
        self._dimensions: tuple[int, int] | None = None
        self._pts = 0

    def encode(self, frame: VideoFrame) -> bytes | None:
        """Scale and encode one frame, dropping it if it cannot meet the byte cap."""
        width, height = frame.width, frame.height
        if (
            width <= 0
            or height <= 0
            or width > _MAX_INPUT_DIMENSION
            or height > _MAX_INPUT_DIMENSION
            or width * height > _MAX_INPUT_PIXELS
        ):
            return None

        scale = min(1.0, _MAX_WIDTH / width, _MAX_HEIGHT / height)
        target_width = max(2, int(width * scale) & ~1)
        target_height = max(2, int(height * scale) & ~1)

        while target_width >= 80 and target_height >= 60:
            encoded = self._encode_at(frame, target_width, target_height)
            if encoded is not None and len(encoded) <= _MAX_JPEG_BYTES:
                return encoded

            # Preserve aspect ratio while reducing noisy frames until they fit the
            # network's fixed datagram budget. The final size remains dimension-bounded.
            target_width = max(2, int(target_width * 0.8) & ~1)
            target_height = max(2, int(target_height * 0.8) & ~1)
        return None

    def _encode_at(self, frame: VideoFrame, width: int, height: int) -> bytes | None:
        dimensions = (width, height)
        if self._dimensions != dimensions:
            self._codec = self._av.CodecContext.create("mjpeg", "w")
            self._codec.width = width
            self._codec.height = height
            self._codec.pix_fmt = "yuvj420p"
            self._codec.time_base = Fraction(1, _MAX_FRAME_RATE)
            self._dimensions = dimensions

        scaled = frame.reformat(width=width, height=height, format="yuvj420p")
        scaled.pts = self._pts
        scaled.time_base = Fraction(1, _MAX_FRAME_RATE)
        self._pts += 1
        packets = self._codec.encode(scaled)
        if not packets:
            return None
        return b"".join(bytes(packet) for packet in packets)


async def publish_video_track(
    track: MediaStreamTrack, publish: Callable[[bytes], Any]
) -> None:
    """Consume an aiortc video track and publish latest-only bounded JPEG frames."""
    encoder = _JpegEncoder()
    last_frame_at = 0.0
    try:
        while True:
            frame = await track.recv()
            now = time.monotonic()
            if now - last_frame_at < _FRAME_INTERVAL:
                continue
            jpeg = await asyncio.to_thread(encoder.encode, frame)
            if jpeg is None:
                continue
            if len(jpeg) > _MAX_JPEG_BYTES:
                continue
            publish(jpeg)
            last_frame_at = now
    except MediaStreamError as err:
        raise CameraVideoSourceError("Camera video track ended") from err


def _offer_latest(
    frames: Queue[bytes | CameraVideoSourceError | None],
    wake: asyncio.Event,
    loop: asyncio.AbstractEventLoop,
    item: bytes | CameraVideoSourceError | None,
) -> None:
    """Replace a queued frame or terminal result and wake the async reader."""
    while True:
        try:
            frames.put_nowait(item)
            break
        except Full:
            with suppress(Empty):
                frames.get_nowait()
    with suppress(RuntimeError):
        loop.call_soon_threadsafe(wake.set)


def _decode_stream(
    source: str,
    stop: threading.Event,
    frames: Queue[bytes | CameraVideoSourceError | None],
    wake: asyncio.Event,
    loop: asyncio.AbstractEventLoop,
) -> None:
    """Read and decode one HLS/RTSP stream on a bounded worker thread."""
    container = None
    log_capture = None
    try:
        import av

        # PyAV/FFmpeg diagnostics can include credentials from camera source URLs.
        log_capture = av.logging.Capture(local=True)
        log_capture.__enter__()
        container = av.open(source, timeout=_PYAV_OPEN_TIMEOUT)
        try:
            video = container.streams.video[0]
        except (IndexError, KeyError) as err:
            raise CameraVideoSourceError("Camera stream has no video track") from err

        encoder = _JpegEncoder()
        last_frame_at = 0.0
        for packet in container.demux(video):
            if stop.is_set():
                return
            for frame in packet.decode():
                if stop.is_set():
                    return
                now = time.monotonic()
                if now - last_frame_at < _FRAME_INTERVAL:
                    continue
                jpeg = encoder.encode(frame)
                if jpeg is not None and len(jpeg) <= _MAX_JPEG_BYTES:
                    _offer_latest(frames, wake, loop, jpeg)
                    last_frame_at = now
        if not stop.is_set():
            _offer_latest(
                frames,
                wake,
                loop,
                CameraVideoSourceError("Camera stream ended"),
            )
    except CameraVideoSourceError as err:
        if not stop.is_set():
            _offer_latest(frames, wake, loop, err)
    except Exception:
        # Never pass decoder errors through: they may contain the signed source URL.
        if not stop.is_set():
            _offer_latest(
                frames,
                wake,
                loop,
                CameraVideoSourceError("Camera stream could not be decoded"),
            )
    finally:
        if container is not None:
            with suppress(Exception):
                container.close()
        if log_capture is not None:
            with suppress(Exception):
                log_capture.__exit__(None, None, None)


async def _run_pyav_stream(source: str, publish: Callable[[bytes], Any]) -> None:
    """Bridge a decoded camera stream through one worker and a latest-frame queue."""
    loop = asyncio.get_running_loop()
    frames: Queue[bytes | CameraVideoSourceError | None] = Queue(_PYAV_QUEUE_SIZE)
    wake = asyncio.Event()
    stop = threading.Event()
    worker = threading.Thread(
        target=_decode_stream,
        args=(source, stop, frames, wake, loop),
        name="njorun-camera-video",
        daemon=True,
    )
    worker.start()
    try:
        while True:
            await wake.wait()
            wake.clear()
            try:
                item = frames.get_nowait()
            except Empty:
                continue
            if item is None:
                return
            if isinstance(item, CameraVideoSourceError):
                raise item
            if len(item) <= _MAX_JPEG_BYTES:
                publish(item)
    finally:
        stop.set()
        await asyncio.to_thread(worker.join, _PYAV_OPEN_TIMEOUT + 1)


async def _run_webrtc(camera: Any, publish: Callable[[bytes], Any]) -> None:
    """Receive a camera's native/provider WebRTC video via Home Assistant's API."""
    peer = RTCPeerConnection(_rtc_configuration(camera))
    session_id = secrets.token_hex(16)
    loop = asyncio.get_running_loop()
    signals: asyncio.Queue[Any] = asyncio.Queue(_SIGNAL_QUEUE_SIZE)
    answer: asyncio.Future[None] = loop.create_future()
    connected = asyncio.Event()
    failed = asyncio.Event()
    track_ready = asyncio.Event()
    video_task: asyncio.Task[None] | None = None

    def receive_message(message: Any) -> None:
        def enqueue() -> None:
            if signals.full():
                failed.set()
                if not answer.done():
                    answer.set_exception(
                        CameraVideoSourceError("Camera WebRTC signaling overflow")
                    )
                return
            signals.put_nowait(message)

        with suppress(RuntimeError):
            loop.call_soon_threadsafe(enqueue)

    @peer.on("track")
    def track_received(track: MediaStreamTrack) -> None:
        nonlocal video_task
        if track.kind == "video" and video_task is None:
            video_task = asyncio.create_task(publish_video_track(track, publish))
            track_ready.set()

    @peer.on("connectionstatechange")
    def connection_changed() -> None:
        if peer.connectionState == "connected":
            connected.set()
        elif peer.connectionState in {"failed", "closed"}:
            failed.set()

    async def consume_signals() -> None:
        while True:
            message = await signals.get()
            try:
                if isinstance(message, WebRTCAnswer):
                    await peer.setRemoteDescription(
                        RTCSessionDescription(sdp=message.answer, type="answer")
                    )
                    if not answer.done():
                        answer.set_result(None)
                elif isinstance(message, WebRTCCandidate):
                    await peer.addIceCandidate(_candidate(message))
                elif isinstance(message, WebRTCError):
                    if not answer.done():
                        answer.set_exception(
                            CameraVideoSourceError("Camera WebRTC negotiation failed")
                        )
                    failed.set()
            except Exception:
                if not answer.done():
                    answer.set_exception(
                        CameraVideoSourceError("Camera WebRTC negotiation failed")
                    )
                failed.set()

    signal_task = asyncio.create_task(consume_signals())
    try:
        peer.addTransceiver("video", direction="recvonly")
        offer = await peer.createOffer()
        await peer.setLocalDescription(offer)
        local = peer.localDescription
        if local is None:
            raise CameraVideoSourceError("Camera WebRTC offer was not created")

        await camera.async_handle_async_webrtc_offer(
            local.sdp, session_id, receive_message
        )
        async with asyncio.timeout(_WEBRTC_CONNECT_TIMEOUT):
            await answer
            connected_wait = asyncio.create_task(connected.wait())
            failed_wait = asyncio.create_task(failed.wait())
            try:
                done, _pending = await asyncio.wait(
                    {connected_wait, failed_wait},
                    return_when=asyncio.FIRST_COMPLETED,
                )
                if failed_wait in done and failed_wait.result():
                    raise CameraVideoSourceError("Camera WebRTC connection failed")
            finally:
                for task in (connected_wait, failed_wait):
                    if not task.done():
                        task.cancel()
                await asyncio.gather(
                    connected_wait, failed_wait, return_exceptions=True
                )
            await track_ready.wait()

        if video_task is None:
            raise CameraVideoSourceError("Camera WebRTC supplied no video track")
        await video_task
    except CameraVideoSourceError:
        raise
    except asyncio.CancelledError:
        raise
    except Exception:
        # Home Assistant/provider exceptions can contain a camera source URL.
        raise CameraVideoSourceError("Camera WebRTC source is unavailable") from None
    finally:
        signal_task.cancel()
        with suppress(asyncio.CancelledError):
            await signal_task
        if video_task is not None and not video_task.done():
            video_task.cancel()
            with suppress(asyncio.CancelledError):
                await video_task
        await peer.close()
        camera.close_webrtc_session(session_id)


async def run_camera_source(
    hass: Any, camera: Any, publish: Callable[[bytes], Any]
) -> None:
    """Publish bounded JPEG frames from a camera stream or its WebRTC peer.

    A stream source is decoded by PyAV on a single worker thread. If the entity has no
    usable stream source, or that source cannot be opened, a receive-only WebRTC session
    uses Home Assistant's public camera methods. The caller owns task lifetime and the
    authenticated transport behind ``publish``.
    """
    del hass  # Reserved for the Home Assistant-facing source API.
    source: str | None = None
    try:
        async with asyncio.timeout(_SOURCE_TIMEOUT):
            source = await camera.stream_source()
    except asyncio.CancelledError:
        raise
    except Exception:
        # A camera may implement WebRTC without exposing a stream source.
        source = None

    if source:
        try:
            await _run_pyav_stream(source, publish)
            return
        except asyncio.CancelledError:
            raise
        except CameraVideoSourceError:
            # Some camera providers expose a stream source that only their WebRTC
            # provider can consume. Try the official WebRTC path before giving up.
            pass

    try:
        await _run_webrtc(camera, publish)
    except asyncio.CancelledError:
        raise
    except CameraVideoSourceError:
        raise
    except Exception:
        raise CameraVideoSourceError("Camera video source is unavailable") from None
