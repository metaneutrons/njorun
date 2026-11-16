"""Authenticated bounded audio datagram protocol."""

from __future__ import annotations

import importlib.util
from pathlib import Path
import sys
import unittest

SPEC = importlib.util.spec_from_file_location(
    "njorun_audio_transport",
    Path(__file__).resolve().parents[2] / "custom_components/njorun/audio_transport.py",
)
audio = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = audio
SPEC.loader.exec_module(audio)


class PacketTests(unittest.TestCase):
    def test_round_trip_replay_direction_and_tampering(self):
        key = bytes(range(32))
        packet = audio.encode_packet(audio.UPLINK_PCM, 7, b"\x01\x02", key)
        self.assertEqual(audio.decode_packet(audio.UPLINK_PCM, packet, key, None), (7, b"\x01\x02"))
        self.assertIsNone(audio.decode_packet(audio.UPLINK_PCM, packet, key, 7))
        self.assertIsNone(audio.decode_packet(audio.DOWNLINK_PCM, packet, key, None))
        changed = bytearray(packet)
        changed[12] ^= 1
        self.assertIsNone(audio.decode_packet(audio.UPLINK_PCM, bytes(changed), key, None))

    def test_bounds_and_control_packets(self):
        key = b"k" * 32
        self.assertIsNone(audio.encode_packet(audio.UPLINK_PCM, 1, b"x" * 1281, key))
        self.assertIsNone(audio.encode_packet(audio.HELLO, 1, b"x", key))
        self.assertIsNotNone(audio.encode_packet(audio.END, 2, b"", key))


class ProtocolTests(unittest.IsolatedAsyncioTestCase):
    async def test_queue_is_bounded_and_end_terminates_stream(self):
        key = b"s" * 32
        protocol = audio.AudioDatagramSession(key)
        address = ("192.0.2.2", 1234)
        for sequence in range(60):
            packet = audio.encode_packet(audio.UPLINK_PCM, sequence, b"\x00\x00", key)
            protocol.datagram_received(packet, address)
        self.assertEqual(protocol.frames.qsize(), audio.MAX_QUEUED_FRAMES)
        protocol.datagram_received(audio.encode_packet(audio.END, 60, b"", key), address)
        frames = [frame async for frame in protocol.audio_frames()]
        self.assertEqual(len(frames), audio.MAX_QUEUED_FRAMES - 1)
