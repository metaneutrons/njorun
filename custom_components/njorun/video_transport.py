# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Bounded, authenticated UDP datagrams for live JPEG preview."""

from __future__ import annotations

import asyncio
import struct
import time
from typing import Final

from cryptography.exceptions import InvalidTag
from cryptography.hazmat.primitives.ciphers.aead import ChaCha20Poly1305

MAGIC: Final = b"NJV1"
HELLO: Final = 1
JPEG_FRAGMENT: Final = 2
HEADER_BYTES: Final = 13
TAG_BYTES: Final = 16
CHUNK_BYTES: Final = 1_100
MAX_FRAME_CHUNKS: Final = 48
MAX_FRAME_BYTES: Final = CHUNK_BYTES * MAX_FRAME_CHUNKS
MAX_DATAGRAM_BYTES: Final = HEADER_BYTES + CHUNK_BYTES + TAG_BYTES
_HEADER = struct.Struct("!4sBIHH")


def _nonce(kind: int, counter: int, index: int) -> bytes:
    return (
        MAGIC
        + bytes((kind,))
        + counter.to_bytes(4, "big")
        + index.to_bytes(2, "big")
        + b"\0"
    )


def _encode_fragment(
    cipher: ChaCha20Poly1305, counter: int, index: int, count: int, chunk: bytes
) -> bytes:
    """Encrypt one structurally valid JPEG fragment."""
    if (
        not 0 <= counter <= 0xFFFFFFFF
        or not 1 <= count <= MAX_FRAME_CHUNKS
        or not 0 <= index < count
        or not 1 <= len(chunk) <= CHUNK_BYTES
        or (index + 1 < count and len(chunk) != CHUNK_BYTES)
    ):
        raise ValueError("Invalid JPEG fragment")
    header = _HEADER.pack(MAGIC, JPEG_FRAGMENT, counter, index, count)
    return header + cipher.encrypt(_nonce(JPEG_FRAGMENT, counter, index), chunk, header)


class VideoDatagramSession(asyncio.DatagramProtocol):
    """Ephemeral preview endpoint which locks to its first authenticated tablet."""

    def __init__(self, key: bytes) -> None:
        if len(key) != 32:
            raise ValueError("Video session keys are 32 bytes")
        self._cipher = ChaCha20Poly1305(bytes(key))
        self.transport: asyncio.DatagramTransport | None = None
        self.peer: tuple[str, int] | None = None
        self.connected = asyncio.Event()
        self.last_seen = 0.0
        self._rx_hello_counter: int | None = None
        self._tx_frame_counter = 0
        self._tx_exhausted = False
        self._send_lock = asyncio.Lock()
        self._closed = False

    def connection_made(self, transport: asyncio.BaseTransport) -> None:
        self.transport = transport  # type: ignore[assignment]

    def datagram_received(self, data: bytes, address: tuple[str, int]) -> None:
        if self._closed or (self.peer is not None and address != self.peer):
            return
        if len(data) != HEADER_BYTES + TAG_BYTES:
            return
        try:
            magic, kind, counter, index, count = _HEADER.unpack_from(data)
        except struct.error:
            return
        if magic != MAGIC or kind != HELLO or index != 0 or count != 0:
            return
        if self._rx_hello_counter is not None and counter <= self._rx_hello_counter:
            return
        header = data[:HEADER_BYTES]
        try:
            plaintext = self._cipher.decrypt(
                _nonce(HELLO, counter, 0), data[HEADER_BYTES:], header
            )
        except InvalidTag:
            return
        if plaintext:
            return

        self._rx_hello_counter = counter
        if self.peer is None:
            self.peer = address
        self.last_seen = time.monotonic()
        self.connected.set()

    def error_received(self, exc: Exception) -> None:
        self._finish()

    def connection_lost(self, exc: Exception | None) -> None:
        self._finish()

    async def send_jpeg(self, jpeg: bytes) -> bool:
        """Send one capped JPEG frame as authenticated, paced fragments."""
        if not jpeg or len(jpeg) > MAX_FRAME_BYTES:
            return False
        count = (len(jpeg) + CHUNK_BYTES - 1) // CHUNK_BYTES
        if count > MAX_FRAME_CHUNKS:
            return False

        async with self._send_lock:
            if (
                self._closed
                or self.transport is None
                or self.peer is None
                or not self.connected.is_set()
                or self._tx_exhausted
            ):
                return False

            counter = self._tx_frame_counter
            if counter == 0xFFFFFFFF:
                self._tx_exhausted = True
            else:
                self._tx_frame_counter = counter + 1

            for index in range(count):
                start = index * CHUNK_BYTES
                chunk = jpeg[start : start + CHUNK_BYTES]
                packet = _encode_fragment(self._cipher, counter, index, count, chunk)
                if self._closed or self.transport is None or self.peer is None:
                    return False
                try:
                    self.transport.sendto(packet, self.peer)
                except (OSError, RuntimeError):
                    return False
                # The ESP-IDF UDP socket mailbox is small (normally six packets).
                # Pace bursts so the tablet's HA loop can drain it.
                if (index + 1) % 3 == 0 and index + 1 < count:
                    await asyncio.sleep(0.010)
        return True

    def close(self) -> None:
        """Release the ephemeral UDP endpoint."""
        self._finish()
        if self.transport is not None:
            self.transport.close()

    def _finish(self) -> None:
        if self._closed:
            return
        self._closed = True
        self.connected.clear()


async def create_video_session(key: bytes) -> tuple[VideoDatagramSession, int]:
    """Bind one ephemeral IPv4 endpoint and return its actual local port."""
    loop = asyncio.get_running_loop()
    transport, protocol = await loop.create_datagram_endpoint(
        lambda: VideoDatagramSession(key),
        local_addr=("0.0.0.0", 0),
    )
    assert isinstance(protocol, VideoDatagramSession)
    socket = transport.get_extra_info("socket")
    if socket is None:
        protocol.close()
        raise RuntimeError("Could not inspect video UDP endpoint")
    return protocol, int(socket.getsockname()[1])
