# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Source-specific controls and timeline behavior of the speaker entity."""

from __future__ import annotations

import asyncio
from datetime import datetime, timezone
from enum import Enum, IntFlag
import importlib.util
from pathlib import Path
import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
INTEGRATION = ROOT / "custom_components" / "njorun"
PACKAGE_NAME = "njorun_media_player_test"
package = types.ModuleType(PACKAGE_NAME)
package.__path__ = [str(INTEGRATION)]
sys.modules[PACKAGE_NAME] = package


class _Feature(IntFlag):
    PAUSE = 1
    SEEK = 2
    VOLUME_SET = 4
    VOLUME_MUTE = 8
    TURN_ON = 128
    TURN_OFF = 256
    PLAY_MEDIA = 512
    STOP = 4096
    PLAY = 16384


class _State(str, Enum):
    OFF = "off"
    IDLE = "idle"
    PLAYING = "playing"
    PAUSED = "paused"


class _MediaType(str, Enum):
    MUSIC = "music"


class _HomeAssistantError(Exception):
    pass


def _load_player_module():
    ha = types.ModuleType("homeassistant")
    ha.__path__ = []
    components = types.ModuleType("homeassistant.components")
    components.__path__ = []
    media_source = types.ModuleType("homeassistant.components.media_source")
    media_source.is_media_source_id = lambda _media_id: False
    media_player = types.ModuleType("homeassistant.components.media_player")
    media_player.MediaPlayerDeviceClass = types.SimpleNamespace(SPEAKER="speaker")
    media_player.MediaPlayerEntity = type("MediaPlayerEntity", (), {})
    media_player.MediaPlayerEntityFeature = _Feature
    media_player.MediaPlayerState = _State
    media_player.MediaType = _MediaType
    media_player.async_process_play_media_url = lambda _hass, media_id: media_id
    components.media_source = media_source
    config_entries = types.ModuleType("homeassistant.config_entries")
    config_entries.ConfigEntry = type("ConfigEntry", (), {})
    core = types.ModuleType("homeassistant.core")
    core.HomeAssistant = type("HomeAssistant", (), {})
    exceptions = types.ModuleType("homeassistant.exceptions")
    exceptions.HomeAssistantError = _HomeAssistantError
    helpers = types.ModuleType("homeassistant.helpers")
    helpers.__path__ = []
    entity_platform = types.ModuleType("homeassistant.helpers.entity_platform")
    entity_platform.AddEntitiesCallback = object
    network = types.ModuleType("homeassistant.helpers.network")
    network.get_url = lambda *_args, **_kwargs: "http://ha.local"
    util = types.ModuleType("homeassistant.util")
    util.__path__ = []
    dt = types.ModuleType("homeassistant.util.dt")
    dt.utcnow = lambda: datetime.now(timezone.utc)

    entity = types.ModuleType(f"{PACKAGE_NAME}.entity")
    entity.NjorunTabletEntity = type("NjorunTabletEntity", (), {})
    runtime = types.ModuleType(f"{PACKAGE_NAME}.runtime")
    runtime.NjorunRuntime = type("NjorunRuntime", (), {})
    runtime.RuntimeError = type("RuntimeError", (ValueError,), {})
    stubs = {
        "homeassistant": ha,
        "homeassistant.components": components,
        "homeassistant.components.media_source": media_source,
        "homeassistant.components.media_player": media_player,
        "homeassistant.config_entries": config_entries,
        "homeassistant.core": core,
        "homeassistant.exceptions": exceptions,
        "homeassistant.helpers": helpers,
        "homeassistant.helpers.entity_platform": entity_platform,
        "homeassistant.helpers.network": network,
        "homeassistant.util": util,
        "homeassistant.util.dt": dt,
        f"{PACKAGE_NAME}.entity": entity,
        f"{PACKAGE_NAME}.runtime": runtime,
    }
    spec = importlib.util.spec_from_file_location(
        f"{PACKAGE_NAME}.media_player",
        INTEGRATION / "media_player.py",
    )
    module = importlib.util.module_from_spec(spec)
    with patch.dict(sys.modules, stubs):
        sys.modules[spec.name] = module
        spec.loader.exec_module(module)
    return module


player_module = _load_player_module()


class _Runtime:
    def telemetry(self, _tablet_id):
        return {"audio": {"activity": "idle", "output_enabled": True}}

    def live_part_offered(self, _tablet_id, _part):
        return True


class SpeakerTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.speaker = player_module.NjorunSpeaker(_Runtime(), "t1")
        self.speaker.async_write_ha_state = lambda: None

    def test_features_follow_source_capabilities(self):
        self.assertFalse(self.speaker.supported_features & _Feature.PAUSE)
        self.assertFalse(self.speaker.supported_features & _Feature.SEEK)

        self.speaker._media_url = "https://media.example/live"
        self.speaker._media_source_ready = True
        self.speaker._media_live = True
        self.assertTrue(self.speaker.supported_features & _Feature.PAUSE)
        self.assertFalse(self.speaker.supported_features & _Feature.SEEK)
        self.assertIsNone(self.speaker.media_duration)
        self.assertIsNone(self.speaker.media_position)

        self.speaker._media_live = False
        self.speaker._media_duration = 10
        self.speaker._media_seekable = True
        self.speaker._media_position = 3
        self.assertTrue(self.speaker.supported_features & _Feature.PAUSE)
        self.assertTrue(self.speaker.supported_features & _Feature.SEEK)
        self.assertEqual(self.speaker.media_duration, 10)
        self.assertEqual(self.speaker.media_position, 3)

        self.speaker._media_seekable = False
        self.assertFalse(self.speaker.supported_features & _Feature.PAUSE)
        self.assertFalse(self.speaker.supported_features & _Feature.SEEK)

    async def test_pause_resume_and_seek_restart_the_board_stream(self):
        self.speaker._media_url = "https://media.example/finite.wav"
        self.speaker._media_title = "Finite audio"
        self.speaker._media_duration = 12
        self.speaker._media_seekable = True
        self.speaker._media_source_ready = True
        self.speaker._media_position = 1
        self.speaker._media_sent_position = 3
        self.speaker._playback_started = asyncio.get_running_loop().time() - 2
        self.speaker._media_task = object()
        restarts = []

        async def cancel():
            self.speaker._media_task = None

        async def start(url, position):
            restarts.append((url, position))
            self.speaker._media_task = object()

        self.speaker._cancel_media_task = cancel
        self.speaker._start_media_stream = start

        await self.speaker.async_media_pause()
        self.assertEqual(self.speaker.state, _State.PAUSED)
        self.assertAlmostEqual(self.speaker.media_position, 3)

        await self.speaker.async_media_play()
        self.assertEqual(restarts, [("https://media.example/finite.wav", 3)])

        await self.speaker.async_media_seek(8.5)
        self.assertEqual(restarts[-1], ("https://media.example/finite.wav", 8.5))
        self.assertEqual(self.speaker.media_position, 8.5)

    async def test_live_source_rejects_seek(self):
        self.speaker._media_url = "https://media.example/live"
        self.speaker._media_source_ready = True
        self.speaker._media_live = True
        with self.assertRaises(_HomeAssistantError):
            await self.speaker.async_media_seek(10)

    async def test_live_pause_resumes_from_the_current_stream_without_seek(self):
        url = "https://media.example/live"
        self.speaker._media_url = url
        self.speaker._media_title = "Live radio"
        self.speaker._media_source_ready = True
        self.speaker._media_live = True
        self.speaker._media_task = object()
        restarts = []

        async def cancel():
            self.speaker._media_task = None

        async def start(source_url, position):
            restarts.append((source_url, position))
            self.speaker._media_task = object()

        self.speaker._cancel_media_task = cancel
        self.speaker._start_media_stream = start

        await self.speaker.async_media_pause()
        self.assertEqual(self.speaker.state, _State.PAUSED)
        await self.speaker.async_media_play()

        self.assertEqual(restarts, [(url, None)])
        self.assertTrue(self.speaker.supported_features & _Feature.PAUSE)
        self.assertFalse(self.speaker.supported_features & _Feature.SEEK)
