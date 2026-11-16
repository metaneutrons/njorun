# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Bounded media decoding for the authenticated D1001 PCM transport."""

from __future__ import annotations

import asyncio
from collections.abc import AsyncIterator
from dataclasses import dataclass
import math
from queue import Empty, Full, Queue
import threading
from typing import Final

PCM_FRAME_BYTES: Final = 1280
_MAX_QUEUED_FRAMES: Final = 20
_QUEUE_WAIT_SECONDS: Final = 0.1
_LIVE_FORMATS: Final = frozenset({"dash", "hls", "icecast", "rtmp", "rtp", "rtsp"})
_ALWAYS_LIVE_FORMATS: Final = frozenset({"icecast", "rtmp", "rtp", "rtsp"})


@dataclass(frozen=True)
class MediaInfo:
    """Duration and playback controls discovered from the opened source."""

    duration: float | None
    seekable: bool
    live: bool


class MediaDecodeError(Exception):
    """A media source could not produce supported audio."""


class PcmMediaDecoder:
    """Decode one finite or live source to bounded 16-kHz mono PCM16 frames."""

    def __init__(self, url: str, start_seconds: float = 0) -> None:
        self._url = url
        self._start_seconds = max(0.0, start_seconds)
        self._queue: Queue[bytes | MediaDecodeError | None] = Queue(_MAX_QUEUED_FRAMES)
        self._stop = threading.Event()
        self._info_ready = threading.Event()
        self._info: MediaInfo | None = None
        self._startup_error: MediaDecodeError | None = None
        self._thread = threading.Thread(
            target=self._decode,
            name="njorun-media-decode",
            daemon=True,
        )

    def start(self) -> None:
        """Start the dedicated decoder thread."""
        self._thread.start()

    async def wait_until_ready(self) -> MediaInfo:
        """Wait until source duration and seek support have been inspected."""
        ready = await asyncio.to_thread(self._info_ready.wait, 5)
        if not ready or self._startup_error is not None or self._info is None:
            raise MediaDecodeError("Media source could not be opened")
        return self._info

    async def frames(self) -> AsyncIterator[bytes]:
        """Yield bounded PCM frames with decoder backpressure."""
        while True:
            item = await asyncio.to_thread(self._next_item)
            if item is None:
                return
            if isinstance(item, MediaDecodeError):
                raise item
            yield item

    async def stop(self) -> None:
        """Stop decoding and wait a bounded time for resource release."""
        self._stop.set()
        await asyncio.to_thread(self._thread.join, 5)

    def _next_item(self) -> bytes | MediaDecodeError | None:
        while not self._stop.is_set() or not self._queue.empty():
            try:
                return self._queue.get(timeout=_QUEUE_WAIT_SECONDS)
            except Empty:
                continue
        return None

    def _put(self, item: bytes | MediaDecodeError | None) -> bool:
        while not self._stop.is_set():
            try:
                self._queue.put(item, timeout=_QUEUE_WAIT_SECONDS)
                return True
            except Full:
                continue
        return False

    def _decode(self) -> None:
        container = None
        log_capture = None
        try:
            # PyAV is supplied by Home Assistant's stream integration. Importing it here keeps
            # config validation and non-media platforms independent of the optional decoder.
            import av  # noqa: PLC0415

            # FFmpeg diagnostics can contain signed HA URLs. Capture and discard them locally;
            # callers receive a credential-free error below.
            log_capture = av.logging.Capture(local=True)
            log_capture.__enter__()
            container = av.open(self._url, timeout=5.0)
            try:
                audio = container.streams.audio[0]
            except (IndexError, KeyError) as err:
                raise MediaDecodeError("Media source has no audio track") from err
            self._info = _inspect_media(container, audio, av)
            if self._start_seconds > 0:
                if not self._info.seekable:
                    raise MediaDecodeError("Media source does not support seeking")
                try:
                    _seek(container, audio, self._start_seconds, av)
                except Exception as err:
                    raise MediaDecodeError("Media source could not seek to that position") from err
            self._info_ready.set()
            resampler = av.AudioResampler(format="s16", layout="mono", rate=16000)
            buffered = bytearray()
            skip_until = self._start_seconds
            source_start = _stream_start_seconds(audio)
            for packet in container.demux(audio):
                if self._stop.is_set():
                    return
                for decoded in packet.decode():
                    for frame in resampler.resample(decoded):
                        byte_count = frame.samples * 2
                        pcm = bytes(frame.planes[0])[:byte_count]
                        if skip_until > 0:
                            frame_time = _frame_time_seconds(frame)
                            if frame_time is not None:
                                frame_start = frame_time - source_start
                                samples_to_skip = math.ceil(
                                    max(0.0, skip_until - frame_start) * 16000
                                )
                                if samples_to_skip >= frame.samples:
                                    continue
                                if samples_to_skip:
                                    pcm = pcm[samples_to_skip * 2 :]
                                skip_until = 0
                        buffered.extend(pcm)
                        while len(buffered) >= PCM_FRAME_BYTES:
                            if not self._put(bytes(buffered[:PCM_FRAME_BYTES])):
                                return
                            del buffered[:PCM_FRAME_BYTES]
            for frame in resampler.resample(None):
                byte_count = frame.samples * 2
                buffered.extend(bytes(frame.planes[0])[:byte_count])
            if buffered and not self._put(bytes(buffered)):
                return
            self._put(None)
        except MediaDecodeError as err:
            if not self._info_ready.is_set():
                self._startup_error = err
            self._put(err)
        except Exception:
            # Decoder exceptions can contain signed URLs or credentials. Never propagate them.
            if not self._info_ready.is_set():
                self._startup_error = MediaDecodeError("Media source could not be opened")
            self._put(MediaDecodeError("Media source could not be decoded"))
        finally:
            if container is not None:
                try:
                    container.close()
                except Exception:  # Closing must not strand the async consumer.
                    pass
            if log_capture is not None:
                try:
                    log_capture.__exit__(None, None, None)
                except Exception:  # Logging cleanup must not strand the async consumer.
                    pass
            self._info_ready.set()


def _inspect_media(container: object, audio: object, av: object) -> MediaInfo:
    """Return only duration and seek controls that PyAV can substantiate."""
    duration: float | None = None
    container_duration = getattr(container, "duration", None)
    if isinstance(container_duration, (int, float)) and container_duration > 0:
        candidate = container_duration / av.time_base
        if math.isfinite(candidate) and candidate > 0:
            duration = float(candidate)
    if duration is None:
        stream_duration = getattr(audio, "duration", None)
        time_base = getattr(audio, "time_base", None)
        if stream_duration is not None and time_base is not None:
            candidate = float(stream_duration * time_base)
            if math.isfinite(candidate) and candidate > 0:
                duration = candidate

    format_names = {
        name.strip().lower()
        for name in getattr(getattr(container, "format", None), "name", "").split(",")
    }
    if format_names & _LIVE_FORMATS:
        # These demuxers can expose the current playlist/window length as duration. That is not
        # a stable track duration, and seeking within a moving window is not track seeking.
        live = bool(format_names & _ALWAYS_LIVE_FORMATS) or duration is None
        return MediaInfo(None, False, live)
    if duration is None:
        return MediaInfo(None, False, True)

    try:
        start_time = getattr(audio, "start_time", None) or 0
        container.seek(start_time, stream=audio, backward=True, any_frame=True)
    except Exception:
        return MediaInfo(duration, False, False)
    return MediaInfo(duration, True, False)


def _seek(container: object, audio: object, seconds: float, av: object) -> None:
    """Seek relative to the audio stream's start time."""
    time_base = getattr(audio, "time_base", None)
    if time_base is None:
        container.seek(int(seconds * av.time_base), backward=False, any_frame=True)
        return
    start_time = getattr(audio, "start_time", None) or 0
    target = start_time + int(seconds / float(time_base))
    container.seek(target, stream=audio, backward=False, any_frame=True)


def _stream_start_seconds(audio: object) -> float:
    """Get the audio stream's timestamp origin in seconds."""
    start_time = getattr(audio, "start_time", None)
    time_base = getattr(audio, "time_base", None)
    if start_time is None or time_base is None:
        return 0.0
    return float(start_time * time_base)


def _frame_time_seconds(frame: object) -> float | None:
    """Return a decoded frame timestamp when one is available."""
    pts = getattr(frame, "pts", None)
    time_base = getattr(frame, "time_base", None)
    if pts is None or time_base is None:
        return None
    return float(pts * time_base)

