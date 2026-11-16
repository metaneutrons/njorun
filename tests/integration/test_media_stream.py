# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Finite and live source handling for the bounded media decoder."""

from __future__ import annotations

import asyncio
import importlib.util
from pathlib import Path
import struct
import sys
import tempfile
import unittest
import wave

SPEC = importlib.util.spec_from_file_location(
    "njorun_media_stream",
    Path(__file__).resolve().parents[2] / "custom_components/njorun/media_stream.py",
)
media_stream = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = media_stream
SPEC.loader.exec_module(media_stream)


class DecoderTests(unittest.IsolatedAsyncioTestCase):
    async def test_finite_wav_reports_duration_and_seeks_to_requested_position(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "spoken.wav"
            with wave.open(str(path), "wb") as source:
                source.setnchannels(1)
                source.setsampwidth(2)
                source.setframerate(16000)
                samples = [
                    1000 + 500 * min(index // 1600, 30)
                    for index in range(32000)
                ]
                source.writeframes(struct.pack(f"<{len(samples)}h", *samples))

            decoder = media_stream.PcmMediaDecoder(str(path), start_seconds=1.25)
            decoder.start()
            try:
                info = await decoder.wait_until_ready()
                self.assertAlmostEqual(info.duration, 2.0)
                self.assertTrue(info.seekable)
                first_frame = await anext(decoder.frames())
                self.assertEqual(struct.unpack_from("<h", first_frame)[0], 7000)
            finally:
                await decoder.stop()
            self.assertFalse(decoder._thread.is_alive())

    async def test_live_hls_does_not_claim_duration_or_seek(self):
        class FakeFormat:
            name = "hls"

        class FakeAudio:
            duration = None
            time_base = None
            start_time = 0

        class FakeContainer:
            duration = None
            format = FakeFormat()

            def seek(self, *args, **kwargs):
                raise AssertionError("a live source must not be probed for seek")

        class FakeAv:
            time_base = 1_000_000

        info = media_stream._inspect_media(FakeContainer(), FakeAudio(), FakeAv())
        self.assertIsNone(info.duration)
        self.assertFalse(info.seekable)
        self.assertTrue(info.live)

    async def test_hls_playlist_window_is_not_reported_as_track_duration(self):
        class FakeFormat:
            name = "hls"

        class FakeAudio:
            duration = 30
            time_base = 1
            start_time = 0

        class FakeContainer:
            duration = 30_000_000
            format = FakeFormat()

            def seek(self, *args, **kwargs):
                raise AssertionError("HLS seeking is intentionally not advertised")

        class FakeAv:
            time_base = 1_000_000

        info = media_stream._inspect_media(FakeContainer(), FakeAudio(), FakeAv())
        self.assertIsNone(info.duration)
        self.assertFalse(info.seekable)
        self.assertFalse(info.live)

    async def test_decoder_stop_unblocks_a_full_bounded_queue(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "long.wav"
            with wave.open(str(path), "wb") as source:
                source.setnchannels(1)
                source.setsampwidth(2)
                source.setframerate(16000)
                source.writeframes(b"\x01\x00" * (16000 * 10))

            decoder = media_stream.PcmMediaDecoder(str(path))
            decoder.start()
            await decoder.wait_until_ready()
            await asyncio.wait_for(decoder.stop(), timeout=2)
            self.assertEqual(decoder._queue.maxsize, 20)
            self.assertFalse(decoder._thread.is_alive())
