# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Bounded authenticated PCM datagrams for D1001 Assist and intercom sessions."""

from __future__ import annotations

import asyncio
from collections.abc import AsyncIterator
import hashlib
import hmac
import struct
from typing import Final

MAGIC: Final = b"NJA1"
UPLINK_PCM: Final = 1
DOWNLINK_PCM: Final = 2
HELLO: Final = 3
END: Final = 4
HEADER_BYTES: Final = 12
TAG_BYTES: Final = 16
MAX_PAYLOAD_BYTES: Final = 1280
MAX_QUEUED_FRAMES: Final = 50
_HEADER = struct.Struct("!4sBBIH")


def encode_packet(kind: int, sequence: int, payload: bytes, key: bytes) -> bytes | None:
    """Encode one authenticated packet, refusing unbounded or malformed input."""
    if (
        kind not in {UPLINK_PCM, DOWNLINK_PCM, HELLO, END}
        or not 0 <= sequence <= 0xFFFFFFFF
        or len(key) != 32
        or len(payload) > MAX_PAYLOAD_BYTES
        or (kind in {HELLO, END} and payload)
    ):
        return None
    authenticated = _HEADER.pack(MAGIC, kind, 0, sequence, len(payload)) + payload
    return authenticated + hmac.digest(key, authenticated, hashlib.sha256)[:TAG_BYTES]


def decode_packet(
    expected_kind: int,
    packet: bytes,
    key: bytes,
    previous_sequence: int | None,
) -> tuple[int, bytes] | None:
    """Verify framing, HMAC and strictly increasing sequence number."""
    if len(packet) < HEADER_BYTES + TAG_BYTES or len(key) != 32:
        return None
    magic, kind, reserved, sequence, length = _HEADER.unpack_from(packet)
    if (
        magic != MAGIC
        or kind != expected_kind
        or reserved != 0
        or length > MAX_PAYLOAD_BYTES
        or len(packet) != HEADER_BYTES + length + TAG_BYTES
        or (previous_sequence is not None and sequence <= previous_sequence)
    ):
        return None
    authenticated = packet[:-TAG_BYTES]
    expected = hmac.digest(key, authenticated, hashlib.sha256)[:TAG_BYTES]
    if not hmac.compare_digest(packet[-TAG_BYTES:], expected):
        return None
    return sequence, authenticated[HEADER_BYTES:]


class AudioDatagramSession(asyncio.DatagramProtocol):
    """One ephemeral session; only its first authenticated peer is accepted."""

    def __init__(self, key: bytes) -> None:
        if len(key) != 32:
            raise ValueError("Audio session keys are 32 bytes")
        self.key = key
        self.transport: asyncio.DatagramTransport | None = None
        self.peer: tuple[str, int] | None = None
        self.frames: asyncio.Queue[bytes | None] = asyncio.Queue(MAX_QUEUED_FRAMES)
        self.rx_sequence: int | None = None
        self.tx_sequence = 0
        self.ended = False
        self.connected = asyncio.Event()

    def connection_made(self, transport: asyncio.BaseTransport) -> None:
        self.transport = transport  # type: ignore[assignment]

    def datagram_received(self, data: bytes, address: tuple[str, int]) -> None:
        if self.ended or (self.peer is not None and address != self.peer):
            return
        for kind in (HELLO, UPLINK_PCM, END):
            decoded = decode_packet(kind, data, self.key, self.rx_sequence)
            if decoded is None:
                continue
            sequence, payload = decoded
            self.rx_sequence = sequence
            self.peer = address
            self.connected.set()
            if kind == UPLINK_PCM:
                if not payload or len(payload) % 2:
                    return
                if self.frames.full():
                    self.frames.get_nowait()
                self.frames.put_nowait(payload)
            elif kind == END:
                self._finish()
            return

    def error_received(self, exc: Exception) -> None:
        self._finish()

    def connection_lost(self, exc: Exception | None) -> None:
        self._finish()

    async def audio_frames(self) -> AsyncIterator[bytes]:
        """Yield bounded microphone frames until the device ends the session."""
        while True:
            frame = await self.frames.get()
            if frame is None:
                return
            yield frame

    def clear_frames(self) -> None:
        """Discard stale pre-roll before a new pipeline starts."""
        while not self.frames.empty():
            self.frames.get_nowait()

    def send_pcm(self, payload: bytes) -> bool:
        """Send one mono PCM frame after an authenticated peer has appeared."""
        if self.ended or self.transport is None or self.peer is None:
            return False
        packet = encode_packet(DOWNLINK_PCM, self.tx_sequence, payload, self.key)
        if packet is None:
            return False
        self.transport.sendto(packet, self.peer)
        self.tx_sequence = (self.tx_sequence + 1) & 0xFFFFFFFF
        return True

    def close(self) -> None:
        """Tell the device to stop and release the UDP endpoint."""
        if self.transport is not None and self.peer is not None and not self.ended:
            packet = encode_packet(END, self.tx_sequence, b"", self.key)
            if packet is not None:
                self.transport.sendto(packet, self.peer)
        self._finish()
        if self.transport is not None:
            self.transport.close()

    def _finish(self) -> None:
        if self.ended:
            return
        self.ended = True
        if self.frames.full():
            self.frames.get_nowait()
        self.frames.put_nowait(None)


async def create_audio_session(key: bytes) -> tuple[AudioDatagramSession, int]:
    """Bind one ephemeral IPv4 endpoint and return its actual local port."""
    loop = asyncio.get_running_loop()
    transport, protocol = await loop.create_datagram_endpoint(
        lambda: AudioDatagramSession(key),
        local_addr=("0.0.0.0", 0),
    )
    assert isinstance(protocol, AudioDatagramSession)
    socket = transport.get_extra_info("socket")
    if socket is None:
        transport.close()
        raise RuntimeError("Could not inspect audio UDP endpoint")
    return protocol, int(socket.getsockname()[1])
