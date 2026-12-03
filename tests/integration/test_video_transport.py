"""Authenticated bounded video datagram protocol."""

from __future__ import annotations

import importlib.util
from pathlib import Path
import struct
import sys
import unittest

from cryptography.hazmat.primitives.ciphers.aead import ChaCha20Poly1305

SPEC = importlib.util.spec_from_file_location(
    "njorun_video_transport",
    Path(__file__).resolve().parents[2] / "custom_components/njorun/video_transport.py",
)
video = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = video
SPEC.loader.exec_module(video)

HELLO_FIXTURE = bytes.fromhex("4e4a5631010102030400000000438f63608fec3a72bc0c513ec2744c37")
PYTHON_FRAGMENT_FIXTURE = bytes.fromhex(
    "4e4a563102000000040000000111b6853615d7b24f70d413b9c96fa5d8c9918281"
)


def hello(key: bytes, counter: int) -> bytes:
    header = struct.pack("!4sBIHH", video.MAGIC, video.HELLO, counter, 0, 0)
    return header + ChaCha20Poly1305(key).encrypt(
        b"NJV1" + bytes((video.HELLO,)) + counter.to_bytes(4, "big") + b"\0\0\0",
        b"",
        header,
    )


class FakeTransport:
    def __init__(self):
        self.sent = []
        self.closed = False

    def sendto(self, data, address):
        self.sent.append((data, address))

    def close(self):
        self.closed = True


class PacketTests(unittest.TestCase):
    def test_python_fragment_matches_rust_receiver_fixture(self):
        packet = video._encode_fragment(
            ChaCha20Poly1305(b"\x42" * 32), 4, 0, 1, b"\xff\xd8\xff\xd9"
        )
        self.assertEqual(packet, PYTHON_FRAGMENT_FIXTURE)
        self.assertLessEqual(len(packet), video.MAX_DATAGRAM_BYTES)

    def test_fragment_framing_rejects_invalid_shape(self):
        key = b"k" * 32
        with self.assertRaises(ValueError):
            video._encode_fragment(ChaCha20Poly1305(key), 1, 0, 2, b"short")
        with self.assertRaises(ValueError):
            video._encode_fragment(ChaCha20Poly1305(key), 1, 0, 49, b"x")
        with self.assertRaises(ValueError):
            video._encode_fragment(ChaCha20Poly1305(key), 1, 1, 1, b"x")


class ProtocolTests(unittest.IsolatedAsyncioTestCase):
    async def test_only_new_authenticated_hello_from_first_peer_updates_heartbeat(self):
        key = b"\x5a" * 32
        protocol = video.VideoDatagramSession(key)
        first = ("192.0.2.2", 1234)
        other = ("192.0.2.3", 1234)

        protocol.datagram_received(HELLO_FIXTURE, first)
        self.assertEqual(protocol.peer, first)
        self.assertTrue(protocol.connected.is_set())
        self.assertGreater(protocol.last_seen, 0)

        protocol.last_seen = 1.0
        protocol.datagram_received(HELLO_FIXTURE, first)
        self.assertEqual(protocol.last_seen, 1.0)

        tampered = bytearray(hello(key, 0x01020305))
        tampered[-1] ^= 1
        protocol.datagram_received(bytes(tampered), first)
        self.assertEqual(protocol.last_seen, 1.0)

        protocol.datagram_received(hello(key, 0x01020306), other)
        self.assertEqual(protocol.peer, first)
        self.assertEqual(protocol.last_seen, 1.0)

        protocol.datagram_received(hello(key, 0x01020305), first)
        self.assertGreater(protocol.last_seen, 1.0)

    async def test_send_jpeg_splits_encrypts_and_caps_frames(self):
        key = b"s" * 32
        protocol = video.VideoDatagramSession(key)
        transport = FakeTransport()
        protocol.connection_made(transport)
        protocol.peer = ("192.0.2.2", 1234)
        protocol.connected.set()

        jpeg = bytes(index % 251 for index in range(video.CHUNK_BYTES + 1))
        self.assertTrue(await protocol.send_jpeg(jpeg))
        self.assertEqual(len(transport.sent), 2)
        self.assertEqual([len(packet) for packet, _ in transport.sent], [1129, 30])

        decoded = bytearray()
        for index, (packet, address) in enumerate(transport.sent):
            self.assertEqual(address, protocol.peer)
            header = packet[: video.HEADER_BYTES]
            magic, kind, counter, packet_index, count = struct.unpack("!4sBIHH", header)
            self.assertEqual(
                (magic, kind, counter, packet_index, count),
                (b"NJV1", video.JPEG_FRAGMENT, 0, index, 2),
            )
            nonce = video._nonce(kind, counter, packet_index)
            decoded.extend(ChaCha20Poly1305(key).decrypt(nonce, packet[video.HEADER_BYTES :], header))
        self.assertEqual(decoded, jpeg)

        self.assertFalse(await protocol.send_jpeg(b""))
        self.assertFalse(await protocol.send_jpeg(b"x" * (video.MAX_FRAME_BYTES + 1)))
        protocol.close()
        self.assertTrue(transport.closed)
