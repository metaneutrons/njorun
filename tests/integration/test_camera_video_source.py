"""Exercise the real PyAV JPEG conversion of received camera frames."""

from __future__ import annotations

import asyncio
from io import BytesIO
import socket
import sys
from types import SimpleNamespace
from unittest.mock import patch

import av
from aiortc import RTCConfiguration, RTCPeerConnection, RTCSessionDescription, VideoStreamTrack

from test_intercom import (
    INTEGRATION,
    PACKAGE,
    _load,
    camera_webrtc,
    exceptions,
    network,
    runtime_module,
)
from test_video_transport import hello

with patch.dict(
    sys.modules,
    {
        "homeassistant.components.camera.webrtc": camera_webrtc,
        "homeassistant.exceptions": exceptions,
        "homeassistant.helpers.network": network,
        f"{PACKAGE}.runtime": runtime_module,
    },
):
    source = _load(f"{PACKAGE}.camera_video_source", INTEGRATION / "camera_video_source.py")
    manager_module = _load(f"{PACKAGE}.camera_video", INTEGRATION / "camera_video.py")


class Track(VideoStreamTrack):
    def __init__(self):
        super().__init__()
        self.tone = 30

    async def recv(self):
        pts, time_base = await self.next_timestamp()
        frame = av.VideoFrame(1280, 720, "yuv420p")
        frame.pts, frame.time_base = pts, time_base
        for index, plane in enumerate(frame.planes):
            plane.update(bytes((self.tone if index == 0 else 128,)) * plane.buffer_size)
        self.tone = (self.tone + 5) % 200
        return frame


def test_live_track_produces_distinct_bounded_baseline_jpegs():
    asyncio.run(_assert_live_track())


async def _assert_live_track():
    frames: asyncio.Queue[bytes] = asyncio.Queue()
    task = asyncio.create_task(source.publish_video_track(Track(), frames.put_nowait))
    try:
        async with asyncio.timeout(5):
            first, second = await frames.get(), await frames.get()
    finally:
        task.cancel()
        await asyncio.gather(task, return_exceptions=True)
    assert first != second
    for jpeg in (first, second):
        assert jpeg[:2] == b"\xff\xd8"
        assert 0 < len(jpeg) <= 52_800
        with av.open(BytesIO(jpeg), format="mjpeg") as container:
            frame = next(container.decode(video=0))
            assert (frame.width, frame.height) == (640, 360)


def test_webrtc_only_source_negotiates_video_and_releases_camera():
    asyncio.run(_assert_webrtc_source())


async def _assert_webrtc_source():
    peer = RTCPeerConnection(RTCConfiguration(iceServers=[]))

    class Camera:
        closed = None

        async def stream_source(self):
            return None

        def async_get_webrtc_client_configuration(self):
            return SimpleNamespace(configuration=SimpleNamespace(ice_servers=[]))

        async def async_handle_async_webrtc_offer(self, sdp, session_id, send_message):
            self.opened = session_id
            await peer.setRemoteDescription(RTCSessionDescription(sdp=sdp, type="offer"))
            peer.addTrack(Track())
            await peer.setLocalDescription(await peer.createAnswer())
            answer = camera_webrtc.WebRTCAnswer()
            answer.answer = peer.localDescription.sdp
            send_message(answer)

        def close_webrtc_session(self, session_id):
            self.closed = session_id

    camera = Camera()
    frames: asyncio.Queue[bytes] = asyncio.Queue()
    task = asyncio.create_task(source.run_camera_source(None, camera, frames.put_nowait))
    try:
        async with asyncio.timeout(8):
            jpeg = await frames.get()
        assert jpeg.startswith(b"\xff\xd8")
    finally:
        task.cancel()
        await asyncio.gather(task, return_exceptions=True)
        await peer.close()
    assert camera.closed == camera.opened


def test_camera_manager_only_sends_after_a_tablet_authenticates_and_closes_its_request():
    asyncio.run(_assert_camera_manager())


async def _assert_camera_manager():
    loop = asyncio.get_running_loop()
    jpeg = source._JpegEncoder().encode(await Track().recv())
    assert jpeg is not None
    registered = asyncio.Event()
    stopped = asyncio.Event()
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as client:
        client.bind(("127.0.0.1", 0))
        client.setblocking(False)

        async def send_command(tablet, part, value):
            assert (tablet, part, value["request_id"]) == ("test", "video", 42)
            client.connect((value["host"], value["port"]))
            await loop.sock_sendall(client, hello(bytes.fromhex(value["key"]), 1))
            registered.set()

        async def produce(_hass, _camera, publish):
            try:
                publish(jpeg)
                await asyncio.Future()
            finally:
                stopped.set()

        runtime = SimpleNamespace(
            hass=object(),
            entry=SimpleNamespace(
                async_create_background_task=lambda _hass, coro, name:
                asyncio.create_task(coro, name=name)
            ),
            live_part_offered=lambda tablet, part: (tablet, part) == ("test", "video"),
            async_send_command=send_command,
        )
        manager = manager_module.CameraVideoManager(runtime)
        with patch.object(manager_module, "run_camera_source", new=produce):
            manager.start("test", 42, SimpleNamespace(entity_id="camera.test"), False)
            try:
                async with asyncio.timeout(5):
                    await registered.wait()
                    first = await loop.sock_recv(client, 2_048)
                assert first[:5] == b"NJV1\x02"
                manager.stop("test", 41)
                assert not manager.previews["test"].task.cancelled()
                manager.stop("test", 42)
                async with asyncio.timeout(5):
                    await stopped.wait()
            finally:
                await manager.close()
    assert not manager.previews
