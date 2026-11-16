# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Standard Home Assistant Assist satellite backed by D1001 duplex audio."""

from __future__ import annotations

import asyncio
from io import BytesIO
import secrets
from typing import Any
from urllib.parse import urlsplit
import wave

from homeassistant.components import tts
from homeassistant.components.assist_pipeline import PipelineEvent, PipelineEventType, PipelineStage
from homeassistant.components.assist_satellite import (
    AssistSatelliteAnnouncement,
    AssistSatelliteConfiguration,
    AssistSatelliteEntity,
    AssistSatelliteEntityFeature,
)
from homeassistant.components.media_player import async_process_play_media_url
from homeassistant.config_entries import ConfigEntry
from homeassistant.core import HomeAssistant, callback
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers.aiohttp_client import async_get_clientsession
from homeassistant.helpers.entity_platform import AddEntitiesCallback
from homeassistant.helpers.network import get_url

from .audio_transport import AudioDatagramSession, create_audio_session
from .const import DOMAIN
from .entity import NjorunTabletEntity
from .runtime import NjorunRuntime, RuntimeError

_MAX_WAV_BYTES = 16 * 1024 * 1024
_PCM_FRAME_BYTES = 640
_SESSION_CONNECT_TIMEOUT = 5


async def async_setup_entry(
    hass: HomeAssistant,
    entry: ConfigEntry,
    async_add_entities: AddEntitiesCallback,
) -> None:
    """Expose Assist only when the tablet reports full-duplex input and output."""
    runtime: NjorunRuntime = hass.data[DOMAIN]["entries"][entry.entry_id]
    runtime.register_platform("assist_satellite", async_add_entities)


def create_entities(runtime: NjorunRuntime, tablet_id: str) -> list[AssistSatelliteEntity]:
    """Create the standard satellite for duplex D1001 firmware."""
    audio = runtime.configuration.tablets[tablet_id]["capabilities"].get("audio", {})
    supported = audio.get("duplex") is True and 16000 in audio.get("sample_rates", ())
    return [NjorunAssistSatellite(runtime, tablet_id)] if supported else []


class NjorunAssistSatellite(NjorunTabletEntity, AssistSatelliteEntity):
    """D1001 microphone/speaker endpoint for Home Assistant pipelines."""

    _attr_translation_key = "assist"
    _attr_supported_features = (
        AssistSatelliteEntityFeature.ANNOUNCE
        | AssistSatelliteEntityFeature.START_CONVERSATION
    )
    _attr_tts_options = {
        tts.ATTR_PREFERRED_FORMAT: "wav",
        tts.ATTR_PREFERRED_SAMPLE_RATE: 16000,
        tts.ATTR_PREFERRED_SAMPLE_CHANNELS: 1,
        tts.ATTR_PREFERRED_SAMPLE_BYTES: 2,
    }

    def __init__(self, runtime: NjorunRuntime, tablet_id: str) -> None:
        self.runtime = runtime
        self.tablet_id = tablet_id
        self._attr_unique_id = f"{tablet_id}_assist"
        self._session: AudioDatagramSession | None = None
        self._tts_task: asyncio.Task[None] | None = None
        self._session_lock = asyncio.Lock()
        self._configuration = AssistSatelliteConfiguration([], [], 0)

    def supported_by(self, capabilities: dict[str, Any]) -> bool:
        audio = capabilities.get("audio", {})
        return audio.get("duplex") is True and 16000 in audio.get("sample_rates", ())

    @property
    def available(self) -> bool:
        return self.runtime.live_part_offered(self.tablet_id, "audio")

    @callback
    def async_get_configuration(self) -> AssistSatelliteConfiguration:
        """The firmware currently relies on push-to-talk, not an on-device wake word."""
        return self._configuration

    async def async_set_configuration(self, config: AssistSatelliteConfiguration) -> None:
        if config.active_wake_words:
            raise HomeAssistantError("This firmware has no on-device wake-word engine")
        self._configuration = config

    async def async_announce(self, announcement: AssistSatelliteAnnouncement) -> None:
        """Stream a resolved 16-kHz WAV announcement and wait for playback."""
        async with self._session_lock:
            session = await self._start_stream("announcement")
            try:
                await self._play_announcement(session, announcement)
            finally:
                await self._stop_stream(session)

    async def async_start_conversation(
        self,
        start_announcement: AssistSatelliteAnnouncement,
    ) -> None:
        """Play the prompt, then start a microphone pipeline in the background."""
        telemetry = self.runtime.telemetry(self.tablet_id)
        audio = telemetry.get("audio") if telemetry else None
        if not audio or audio.get("input_enabled") is not True:
            raise HomeAssistantError("Enable the tablet microphone before starting Assist")
        await self.async_announce(start_announcement)
        async with self._session_lock:
            session = await self._start_stream("assist")
            session.clear_frames()
            self.platform.config_entry.async_create_background_task(
                self.hass,
                self._run_pipeline(session),
                f"{self.entity_id}_audio_pipeline",
            )

    async def _run_pipeline(self, session: AudioDatagramSession) -> None:
        try:
            await self.async_accept_pipeline_from_satellite(
                session.audio_frames(),
                start_stage=PipelineStage.STT,
                end_stage=PipelineStage.TTS,
            )
        finally:
            if self._tts_task is None:
                await self._stop_stream(session)

    @callback
    def on_pipeline_event(self, event: PipelineEvent) -> None:
        """Forward TTS audio over the existing duplex session."""
        if event.type is PipelineEventType.TTS_END and event.data:
            output = event.data.get("tts_output")
            token = output.get("token") if isinstance(output, dict) else None
            result = tts.async_get_stream(self.hass, token) if isinstance(token, str) else None
            if result is not None and self._session is not None:
                self._tts_task = self.platform.config_entry.async_create_background_task(
                    self.hass,
                    self._stream_tts(self._session, result),
                    f"{self.entity_id}_tts",
                )
        elif event.type is PipelineEventType.ERROR and self._session is not None:
            self.platform.config_entry.async_create_background_task(
                self.hass,
                self._stop_stream(self._session),
                f"{self.entity_id}_audio_error",
            )

    async def _stream_tts(self, session: AudioDatagramSession, result: tts.ResultStream) -> None:
        try:
            await self._play_result_stream(session, result)
            self.tts_response_finished()
        finally:
            self._tts_task = None
            await self._stop_stream(session)

    async def _start_stream(self, mode: str) -> AudioDatagramSession:
        if self._session is not None:
            await self._stop_stream(self._session)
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
                    "mode": mode,
                },
            )
            async with asyncio.timeout(_SESSION_CONNECT_TIMEOUT):
                await session.connected.wait()
        except (RuntimeError, TimeoutError) as err:
            session.close()
            raise HomeAssistantError(f"Could not start tablet audio: {err}") from err
        self._session = session
        return session

    async def _stop_stream(self, session: AudioDatagramSession) -> None:
        if self._session is session:
            self._session = None
            try:
                await self.runtime.async_send_command(
                    self.tablet_id,
                    "audio",
                    {"operation": "stream_stop"},
                )
            except RuntimeError:
                pass
        session.close()

    async def _play_announcement(
        self,
        session: AudioDatagramSession,
        announcement: AssistSatelliteAnnouncement,
    ) -> None:
        if announcement.preannounce_media_id:
            await self._play_url(session, announcement.preannounce_media_id)
        if announcement.tts_token:
            result = tts.async_get_stream(self.hass, announcement.tts_token)
            if result is None:
                raise HomeAssistantError("The TTS stream expired before playback")
            await self._play_result_stream(session, result)
            return
        await self._play_url(session, announcement.media_id)

    async def _play_result_stream(
        self,
        session: AudioDatagramSession,
        result: tts.ResultStream,
    ) -> None:
        if result.extension != "wav":
            raise HomeAssistantError(f"Expected WAV audio, got {result.extension}")
        data = bytearray()
        async for chunk in result.async_stream_result():
            data.extend(chunk)
            if len(data) > _MAX_WAV_BYTES:
                raise HomeAssistantError("Audio exceeds the 16 MiB limit")
        await self._play_wav(session, bytes(data))

    async def _play_url(self, session: AudioDatagramSession, media_id: str) -> None:
        url = async_process_play_media_url(self.hass, media_id)
        async with async_get_clientsession(self.hass).get(url) as response:
            response.raise_for_status()
            if response.content_length and response.content_length > _MAX_WAV_BYTES:
                raise HomeAssistantError("Audio exceeds the 16 MiB limit")
            data = await response.read()
        if len(data) > _MAX_WAV_BYTES:
            raise HomeAssistantError("Audio exceeds the 16 MiB limit")
        await self._play_wav(session, data)

    async def _play_wav(self, session: AudioDatagramSession, data: bytes) -> None:
        try:
            with wave.open(BytesIO(data), "rb") as wav:
                if (
                    wav.getcomptype() != "NONE"
                    or wav.getnchannels() != 1
                    or wav.getsampwidth() != 2
                    or wav.getframerate() != 16000
                ):
                    raise HomeAssistantError("Audio must be 16-kHz mono PCM16 WAV")
                pcm = wav.readframes(wav.getnframes())
        except (EOFError, wave.Error) as err:
            raise HomeAssistantError("Audio is not a valid WAV file") from err

        loop = asyncio.get_running_loop()
        started = loop.time()
        sent_seconds = 0.0
        for offset in range(0, len(pcm), _PCM_FRAME_BYTES):
            frame = pcm[offset : offset + _PCM_FRAME_BYTES]
            if not session.send_pcm(frame):
                raise HomeAssistantError("Tablet audio session ended during playback")
            sent_seconds += len(frame) / (16000 * 2)
            wait = sent_seconds - 0.2 - (loop.time() - started)
            if wait > 0:
                await asyncio.sleep(wait)
        remaining = sent_seconds - (loop.time() - started)
        if remaining > 0:
            await asyncio.sleep(remaining)

    async def async_will_remove_from_hass(self) -> None:
        if self._tts_task is not None:
            self._tts_task.cancel()
            self._tts_task = None
        if self._session is not None:
            await self._stop_stream(self._session)
        await super().async_will_remove_from_hass()
