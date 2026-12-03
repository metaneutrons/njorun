# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Native Home Assistant media player for the D1001 speaker."""

from __future__ import annotations

import asyncio
from datetime import datetime
import math
import secrets
from typing import Any
from urllib.parse import urlsplit

from homeassistant.components import media_source
from homeassistant.components.media_player import (
    MediaPlayerDeviceClass,
    MediaPlayerEntity,
    MediaPlayerEntityFeature,
    MediaPlayerState,
    MediaType,
    async_process_play_media_url,
)
from homeassistant.config_entries import ConfigEntry
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers.entity_platform import AddEntitiesCallback
from homeassistant.helpers.network import get_url
from homeassistant.util import dt as dt_util

from .audio_transport import AudioDatagramSession, create_audio_session
from .const import DOMAIN
from .entity import NjorunTabletEntity
from .media_stream import MediaDecodeError, PcmMediaDecoder
from .runtime import NjorunRuntime, RuntimeError

_LOCAL_MEDIA = {
    "njorun://doorbell": ("doorbell", "Doorbell"),
    "njorun://emergency": ("emergency_start", "Emergency alarm"),
}
_ACTIVITY_TITLES = {
    "media": "Media",
    "assist": "Assist",
    "doorbell": "Doorbell",
    "intercom": "Intercom",
    "emergency": "Emergency alarm",
}
_SESSION_CONNECT_TIMEOUT = 5
_PCM_BYTES_PER_SECOND = 16000 * 2
# Allow a small head start without filling the panel's six-packet UDP mailbox.
_PREBUFFER_SECONDS = 0.04
# The panel's six 240-frame I²S descriptors hold 90 ms at 16 kHz. Let the
# last samples reach the speaker before sending END, which clears the queue.
_OUTPUT_DRAIN_SECONDS = 0.12


async def async_setup_entry(
    hass: HomeAssistant,
    entry: ConfigEntry,
    async_add_entities: AddEntitiesCallback,
) -> None:
    """Expose the speaker on every audio-capable tablet."""
    runtime: NjorunRuntime = hass.data[DOMAIN]["entries"][entry.entry_id]
    runtime.register_platform("media_player", async_add_entities)


def create_entities(runtime: NjorunRuntime, tablet_id: str) -> list[MediaPlayerEntity]:
    """Create one standard media player when the tablet has an output codec."""
    audio = runtime.configuration.tablets[tablet_id]["capabilities"].get("audio", {})
    return [NjorunSpeaker(runtime, tablet_id)] if audio.get("output_channels", 0) > 0 else []


class NjorunSpeaker(NjorunTabletEntity, MediaPlayerEntity):
    """D1001 speaker and its guaranteed local alert sounds."""

    _attr_translation_key = "speaker"
    _attr_device_class = MediaPlayerDeviceClass.SPEAKER
    _base_supported_features = (
        MediaPlayerEntityFeature.TURN_ON
        | MediaPlayerEntityFeature.TURN_OFF
        | MediaPlayerEntityFeature.VOLUME_SET
        | MediaPlayerEntityFeature.VOLUME_MUTE
        | MediaPlayerEntityFeature.PLAY_MEDIA
        | MediaPlayerEntityFeature.STOP
    )

    def __init__(self, runtime: NjorunRuntime, tablet_id: str) -> None:
        self.runtime = runtime
        self.tablet_id = tablet_id
        self._attr_unique_id = f"{tablet_id}_speaker"
        self._session: AudioDatagramSession | None = None
        self._media_task: asyncio.Task[None] | None = None
        self._media_error: str | None = None
        self._media_title: str | None = None
        self._media_url: str | None = None
        self._media_duration: float | None = None
        self._media_seekable = False
        self._media_live = False
        self._media_source_ready = False
        self._media_position: float | None = None
        self._media_position_updated_at: datetime | None = None
        self._media_sent_position: float | None = None
        self._playback_started: float | None = None
        self._paused = False
        self._session_lock = asyncio.Lock()

    def supported_by(self, capabilities: dict[str, Any]) -> bool:
        return capabilities.get("audio", {}).get("output_channels", 0) > 0

    def _audio(self) -> dict[str, Any] | None:
        telemetry = self.runtime.telemetry(self.tablet_id)
        return telemetry.get("audio") if telemetry else None

    @property
    def available(self) -> bool:
        return self.runtime.live_part_offered(self.tablet_id, "audio") and self._audio() is not None

    @property
    def state(self) -> MediaPlayerState | None:
        audio = self._audio()
        if audio is None:
            return None
        if self._paused and self._media_url is not None:
            return MediaPlayerState.PAUSED
        if (
            self._media_url is not None
            and self._media_task is not None
            and audio["activity"] == "media"
        ):
            return MediaPlayerState.PLAYING
        if not audio["output_enabled"]:
            return MediaPlayerState.OFF
        return (
            MediaPlayerState.IDLE
            if audio["activity"] == "idle"
            else MediaPlayerState.PLAYING
        )

    @property
    def supported_features(self) -> MediaPlayerEntityFeature:
        """Expose controls only after the opened source confirms their support."""
        features = self._base_supported_features
        supports_pause = self._media_source_ready and (
            self._media_live or self._media_seekable
        )
        if self._media_url is not None and supports_pause:
            features |= MediaPlayerEntityFeature.PAUSE | MediaPlayerEntityFeature.PLAY
            if self._media_seekable:
                features |= MediaPlayerEntityFeature.SEEK
        return features

    @property
    def volume_level(self) -> float | None:
        audio = self._audio()
        return None if audio is None else audio["output_volume"] / 100

    @property
    def is_volume_muted(self) -> bool | None:
        audio = self._audio()
        return None if audio is None else audio["output_muted"]

    @property
    def media_content_type(self) -> str | None:
        return MediaType.MUSIC if self.media_title is not None else None

    @property
    def media_duration(self) -> float | None:
        return self._media_duration if self._media_url is not None else None

    @property
    def media_position(self) -> float | None:
        return self._media_position if self._media_url is not None else None

    @property
    def media_position_updated_at(self) -> datetime | None:
        return self._media_position_updated_at if self._media_url is not None else None

    @property
    def media_title(self) -> str | None:
        audio = self._audio()
        if audio is None:
            return None
        if self._media_url is not None and self._media_title is not None:
            return self._media_title
        if audio["activity"] == "media" and self._media_title is not None:
            return self._media_title
        return _ACTIVITY_TITLES.get(audio["activity"])

    @property
    def extra_state_attributes(self) -> dict[str, str] | None:
        return {"last_error": self._media_error} if self._media_error else None

    async def async_turn_on(self) -> None:
        await self._send({"operation": "set_output", "enabled": True})

    async def async_turn_off(self) -> None:
        await self.async_media_stop()
        await self._send({"operation": "set_output", "enabled": False})

    async def async_set_volume_level(self, volume: float) -> None:
        if not isinstance(volume, (int, float)) or not 0 <= volume <= 1:
            raise HomeAssistantError("Volume must be between 0 and 1")
        await self._send({"operation": "set_volume", "percent": round(volume * 100)})

    async def async_mute_volume(self, mute: bool) -> None:
        await self._send({"operation": "set_muted", "muted": mute})

    async def async_play_media(
        self,
        media_type: str,
        media_id: str,
        **kwargs: Any,
    ) -> None:
        """Play a local signal or a finite/live source through authenticated PCM."""
        local = _LOCAL_MEDIA.get(media_id)
        if local is not None:
            operation, title = local
            volume = kwargs.get("volume", 1.0)
            if not isinstance(volume, (int, float)) or not 0 < volume <= 1:
                raise HomeAssistantError("Signal volume must be greater than 0 and at most 1")
            async with self._session_lock:
                await self._cancel_media_task()
                self._clear_media_track()
                self._media_title = title
                await self._send({"operation": operation, "volume": round(volume * 100)})
            return

        if media_source.is_media_source_id(media_id):
            resolved = await media_source.async_resolve_media(
                self.hass,
                media_id,
                self.entity_id,
            )
            media_id = resolved.url
        url = async_process_play_media_url(self.hass, media_id)
        parsed = urlsplit(url)
        if parsed.scheme not in {"http", "https"} or parsed.hostname is None:
            raise HomeAssistantError("Media must resolve to an HTTP or HTTPS source")
        await self._start_media(url, kwargs.get("title") or "Media stream")

    async def async_media_stop(self) -> None:
        async with self._session_lock:
            if self._media_task is not None or self._session is not None:
                await self._cancel_media_task()
            elif self._audio() and self._audio()["activity"] != "idle":
                await self._send({"operation": "stop"})
            self._clear_media_track()
            self.async_write_ha_state()

    async def async_media_pause(self) -> None:
        """Pause a finite seekable item or reconnect a live source on resume."""
        async with self._session_lock:
            if self._paused or self._media_task is None:
                return
            if self._media_url is None or not self._supports_pause:
                raise HomeAssistantError("The current media source cannot be paused")
            self._media_position = self._current_media_position()
            self._media_position_updated_at = (
                dt_util.utcnow() if self._media_position is not None else None
            )
            self._paused = True
            self._playback_started = None
            await self._cancel_media_task()
            self.async_write_ha_state()

    async def async_media_play(self) -> None:
        """Resume a paused source or replay a completed source."""
        async with self._session_lock:
            if self._media_url is None or (not self._paused and self._media_task is not None):
                return
            url = self._media_url
            position = self._media_position if self._media_seekable else None
            if (
                not self._paused
                and self._media_duration is not None
                and position is not None
                and position >= self._media_duration
            ):
                position = 0.0
            if self._media_seekable:
                self._media_position = position or 0.0
                self._media_position_updated_at = dt_util.utcnow()
            self._media_error = None
            self._playback_started = None
            if self._media_seekable:
                self._media_sent_position = position or 0.0
            await self._start_media_stream(url, position)
            self._paused = False
            self.async_write_ha_state()

    async def async_media_play_pause(self) -> None:
        """Toggle between play and pause when a source supports both controls."""
        if self._paused or self._media_task is None:
            await self.async_media_play()
        else:
            await self.async_media_pause()

    async def async_media_seek(self, position: float) -> None:
        """Restart a finite source at the requested position to discard old PCM."""
        if (
            isinstance(position, bool)
            or not isinstance(position, (int, float))
            or not math.isfinite(position)
            or position < 0
        ):
            raise HomeAssistantError("Seek position must be a finite non-negative number")
        async with self._session_lock:
            if self._media_url is None or not self._media_seekable:
                raise HomeAssistantError("The current media source does not support seeking")
            target = float(position)
            if self._media_duration is not None:
                target = min(target, self._media_duration)
            was_paused = self._paused
            url = self._media_url
            await self._cancel_media_task()
            self._media_position = target
            self._media_position_updated_at = dt_util.utcnow()
            self._media_sent_position = target
            self._playback_started = None
            self._media_error = None
            if not was_paused:
                await self._start_media_stream(url, target)
            self.async_write_ha_state()

    async def _start_media(self, url: str, title: str) -> None:
        async with self._session_lock:
            await self._cancel_media_task()
            self._clear_media_track()
            self._media_url = url
            self._media_title = title if isinstance(title, str) and title else "Media stream"
            self._media_position = 0.0
            self._media_sent_position = 0.0
            self._media_error = None
            self._paused = False
            try:
                await self._start_media_stream(url, 0)
            except HomeAssistantError:
                self._clear_media_track()
                raise

    @property
    def _supports_pause(self) -> bool:
        return self._media_source_ready and (self._media_live or self._media_seekable)

    def _clear_media_track(self) -> None:
        self._media_url = None
        self._media_title = None
        self._media_duration = None
        self._media_seekable = False
        self._media_live = False
        self._media_source_ready = False
        self._media_position = None
        self._media_position_updated_at = None
        self._media_sent_position = None
        self._playback_started = None
        self._paused = False

    async def _start_media_stream(self, url: str, position: float | None) -> None:
        session = await self._start_stream()
        start_position = position or 0.0
        self._media_sent_position = start_position
        self._playback_started = None
        try:
            self._media_task = self.platform.config_entry.async_create_background_task(
                self.hass,
                self._stream_media(session, url, start_position),
                f"{self.entity_id}_media",
            )
        except Exception:
            await self._stop_stream(session)
            raise

    def _current_media_position(self) -> float | None:
        if self._media_position is None:
            return None
        if self._playback_started is None or self._media_sent_position is None:
            return self._media_position
        elapsed = max(0.0, asyncio.get_running_loop().time() - self._playback_started)
        position = min(self._media_sent_position, self._media_position + elapsed)
        if self._media_duration is not None:
            position = min(position, self._media_duration)
        return position

    async def _start_stream(self) -> AudioDatagramSession:
        key = secrets.token_bytes(32)
        session, port = await create_audio_session(key)
        host = urlsplit(get_url(self.hass, prefer_external=False, allow_cloud=False)).hostname
        if host is None:
            session.close()
            raise HomeAssistantError("Home Assistant has no local audio endpoint")
        try:
            await self.runtime.async_send_command(
                self.tablet_id,
                "audio",
                {
                    "operation": "stream_start",
                    "host": host,
                    "port": port,
                    "key": key.hex(),
                    "mode": "media",
                },
            )
            async with asyncio.timeout(_SESSION_CONNECT_TIMEOUT):
                await session.connected.wait()
        except (RuntimeError, TimeoutError) as err:
            session.close()
            raise HomeAssistantError(f"Could not start tablet media: {err}") from err
        except Exception as err:
            session.close()
            raise HomeAssistantError("Could not start tablet media") from err
        self._session = session
        return session

    async def _stream_media(
        self,
        session: AudioDatagramSession,
        url: str,
        start_position: float,
    ) -> None:
        decoder = PcmMediaDecoder(url, start_seconds=start_position)
        decoder.start()
        loop = asyncio.get_running_loop()
        sent_seconds = 0.0
        completed = False
        try:
            info = await decoder.wait_until_ready()
            self._media_duration = info.duration
            self._media_seekable = info.seekable
            self._media_live = info.live
            self._media_source_ready = True
            if info.duration is None:
                self._media_position = None
                self._media_position_updated_at = None
                self._media_sent_position = None
            else:
                self._media_position = min(start_position, info.duration)
                self._media_position_updated_at = dt_util.utcnow()
                self._media_sent_position = self._media_position
            self.async_write_ha_state()
            async for frame in decoder.frames():
                if not session.send_pcm(frame):
                    raise MediaDecodeError("Tablet audio session ended during playback")
                frame_seconds = len(frame) / _PCM_BYTES_PER_SECOND
                sent_seconds += frame_seconds
                if self._media_duration is not None:
                    self._media_sent_position = min(
                        self._media_duration,
                        start_position + sent_seconds,
                    )
                if self._playback_started is None:
                    self._playback_started = loop.time()
                    if self._media_position is not None:
                        self._media_position_updated_at = dt_util.utcnow()
                    self.async_write_ha_state()
                wait = sent_seconds - _PREBUFFER_SECONDS - (
                    loop.time() - self._playback_started
                )
                if wait > 0:
                    await asyncio.sleep(wait)
            if self._playback_started is not None:
                remaining = sent_seconds - (loop.time() - self._playback_started)
                await asyncio.sleep(max(0.0, remaining) + _OUTPUT_DRAIN_SECONDS)
            completed = True
        except MediaDecodeError as err:
            self._media_error = str(err)
        except asyncio.CancelledError:
            raise
        except Exception:
            self._media_error = "Media source could not be decoded"
        finally:
            try:
                await decoder.stop()
            finally:
                try:
                    await self._stop_stream(session)
                finally:
                    if self._media_task is asyncio.current_task():
                        self._media_task = None
                    self._playback_started = None
                    if completed and self._media_duration is not None:
                        self._media_position = self._media_duration
                        self._media_position_updated_at = dt_util.utcnow()
                    self.async_write_ha_state()

    async def _cancel_media_task(self) -> None:
        task = self._media_task
        self._media_task = None
        if task is not None and task is not asyncio.current_task():
            task.cancel()
            try:
                await task
            except asyncio.CancelledError:
                pass
            except Exception:
                self._media_error = "Media stream did not stop cleanly"
        if self._session is not None:
            await self._stop_stream(self._session)

    async def _stop_stream(self, session: AudioDatagramSession) -> None:
        try:
            if self._session is session:
                self._session = None
                await self.runtime.async_send_command(
                    self.tablet_id,
                    "audio",
                    {"operation": "stream_stop"},
                )
        except (RuntimeError, TimeoutError):
            pass
        finally:
            session.close()

    async def _send(self, value: dict[str, Any]) -> None:
        try:
            await self.runtime.async_send_command(self.tablet_id, "audio", value)
        except RuntimeError as err:
            raise HomeAssistantError(str(err)) from err

    async def async_will_remove_from_hass(self) -> None:
        async with self._session_lock:
            await self._cancel_media_task()
        await super().async_will_remove_from_hass()
