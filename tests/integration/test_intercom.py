"""Door intercom media framing and lifecycle tests without a Home Assistant install."""

from __future__ import annotations

import asyncio
import importlib.util
from pathlib import Path
import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
INTEGRATION = ROOT / "custom_components" / "njorun"
PACKAGE = "njorun_intercom_test"
package = types.ModuleType(PACKAGE)
package.__path__ = [str(INTEGRATION)]
sys.modules[PACKAGE] = package


def _load(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


audio_transport = _load(f"{PACKAGE}.audio_transport", INTEGRATION / "audio_transport.py")

camera_helper = types.ModuleType("homeassistant.components.camera.helper")
camera_helper.get_camera_from_entity_id = lambda _hass, _entity_id: None
camera_webrtc = types.ModuleType("homeassistant.components.camera.webrtc")
for name in ("WebRTCAnswer", "WebRTCCandidate", "WebRTCError"):
    setattr(camera_webrtc, name, type(name, (), {}))
exceptions = types.ModuleType("homeassistant.exceptions")
exceptions.HomeAssistantError = type("HomeAssistantError", (Exception,), {})
network = types.ModuleType("homeassistant.helpers.network")
network.get_url = lambda *_args, **_kwargs: "http://127.0.0.1:8123"
runtime_module = types.ModuleType(f"{PACKAGE}.runtime")
runtime_module.NjorunRuntime = object
runtime_module.RuntimeError = type("RuntimeError", (ValueError,), {})

with patch.dict(
    sys.modules,
    {
        "homeassistant": types.ModuleType("homeassistant"),
        "homeassistant.components": types.ModuleType("homeassistant.components"),
        "homeassistant.components.camera": types.ModuleType("homeassistant.components.camera"),
        "homeassistant.components.camera.helper": camera_helper,
        "homeassistant.components.camera.webrtc": camera_webrtc,
        "homeassistant.exceptions": exceptions,
        "homeassistant.helpers": types.ModuleType("homeassistant.helpers"),
        "homeassistant.helpers.network": network,
        f"{PACKAGE}.runtime": runtime_module,
    },
):
    intercom = _load(f"{PACKAGE}.intercom", INTEGRATION / "intercom.py")


class _PcmSession:
    def __init__(self, frames: list[bytes]):
        self.frames = frames

    async def audio_frames(self):
        for frame in self.frames:
            yield frame


class IntercomTests(unittest.IsolatedAsyncioTestCase):
    async def test_microphone_track_preserves_pcm_and_monotonic_time(self):
        track = intercom.TabletMicrophoneTrack(_PcmSession([b"\x01\x00" * 320] * 2))
        first = await track.recv()
        second = await track.recv()
        self.assertEqual(first.sample_rate, 16000)
        self.assertEqual(first.samples, 320)
        self.assertEqual(first.pts, 0)
        self.assertEqual(second.pts, 320)
        self.assertEqual(bytes(first.planes[0])[:640], b"\x01\x00" * 320)

    async def test_manager_requires_explicit_capable_camera(self):
        camera = types.SimpleNamespace(
            entity_id="camera.front_door",
            camera_capabilities=types.SimpleNamespace(two_way_audio=True),
        )
        runtime = self._runtime(camera_id="camera.front_door", duplex=True)
        manager = intercom.IntercomManager(runtime)
        with patch.object(intercom, "get_camera_from_entity_id", return_value=camera):
            self.assertIs(manager._resolve_camera("tablet"), camera)

        runtime = self._runtime(camera_id="", duplex=True)
        manager = intercom.IntercomManager(runtime)
        with self.assertRaisesRegex(Exception, "No door intercom camera"):
            manager._resolve_camera("tablet")

        runtime = self._runtime(camera_id="camera.front_door", duplex=False)
        manager = intercom.IntercomManager(runtime)
        with self.assertRaisesRegex(Exception, "duplex"):
            manager._resolve_camera("tablet")

        camera.camera_capabilities.two_way_audio = False
        runtime = self._runtime(camera_id="camera.front_door", duplex=True)
        manager = intercom.IntercomManager(runtime)
        with (
            patch.object(intercom, "get_camera_from_entity_id", return_value=camera),
            self.assertRaisesRegex(Exception, "Labs"),
        ):
            manager._resolve_camera("tablet")

    @staticmethod
    def _runtime(*, camera_id: str, duplex: bool):
        snapshot = types.SimpleNamespace(settings={"intercom_camera": camera_id})
        configuration = types.SimpleNamespace(
            tablets={"tablet": {"capabilities": {"audio": {"duplex": duplex}}}},
            snapshot=lambda _tablet_id: snapshot,
        )
        entry = types.SimpleNamespace(
            async_create_background_task=lambda _hass, coro, _name: asyncio.create_task(coro)
        )
        return types.SimpleNamespace(
            configuration=configuration,
            entry=entry,
            hass=object(),
        )


if __name__ == "__main__":
    unittest.main()
