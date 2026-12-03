#!/usr/bin/env python3
"""Qualify sound upload/options/preview against disposable, pinned Home Assistant.

Uses only a new local Docker container and volume. Credentials remain in memory and all
owned resources are removed on exit. No physical panel or production HA is contacted.
"""
from __future__ import annotations

import asyncio
import importlib.util
import io
import json
from pathlib import Path
import secrets
import shutil
import tempfile
import time
import wave

import aiohttp

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("vertical_probe", ROOT / "experiments/vertical-slice/qualify.py")
vertical = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(vertical)
probe = vertical.probe


def check(condition, stage):
    if not condition:
        raise RuntimeError(stage)


async def exercise(base_url, token, entry_id):
    headers = {"Authorization": f"Bearer {token}"}
    async with aiohttp.ClientSession(headers=headers) as client:
        async def post(path, data):
            async with client.post(base_url + path, json=data) as response:
                check(response.status == 200, f"HTTP failure in {path.split('/')[-1]}")
                return await response.json()

        async def begin(step):
            flow = await post("/api/config/config_entries/options/flow", {"handler": entry_id})
            check(flow["type"] == "menu", "options menu")
            path = "/api/config/config_entries/options/flow/" + flow["flow_id"]
            flow = await post(path, {"next_step_id": "notification_sounds"})
            check(step in flow["menu_options"], "sound menu")
            return path, await post(path, {"next_step_id": step})

        output = io.BytesIO()
        with wave.open(output, "wb") as wav:
            wav.setnchannels(2)
            wav.setsampwidth(2)
            wav.setframerate(48000)
            wav.writeframes(b"\x01\x00\x02\x00" * 4800)
        form = aiohttp.FormData()
        form.add_field("file", output.getvalue(), filename="probe.wav", content_type="audio/wav")
        async with client.post(base_url + "/api/file_upload", data=form) as response:
            check(response.status == 200, "file upload")
            uploaded = await response.json()
        path, flow = await begin("upload_notification_sound")
        check(flow["type"] == "form", "upload form")
        flow = await post(path, {"file_id": uploaded["file_id"], "name": "Probe sound"})
        check(flow["type"] == "create_entry", "conversion and library save")

        path, flow = await begin("manage_notification_sound")
        options = next(item["selector"]["select"]["options"] for item in flow["data_schema"] if item["name"] == "sound_id")
        check(len(options) == 1, "library listing")
        identity = options[0]["value"]
        flow = await post(path, {"sound_id": identity})
        preview = flow["description_placeholders"]["preview_url"]
        # The signed URL must work without exposing a long-lived HA token to the audio player.
        async with aiohttp.ClientSession() as anonymous:
            async with anonymous.get(base_url + preview) as response:
                check(response.status == 200, "signed preview")
                content = await response.read()
            async with anonymous.get(base_url + preview.split("?")[0]) as response:
                check(response.status == 401, "unsigned preview authentication")
        with wave.open(io.BytesIO(content), "rb") as wav:
            check((wav.getnchannels(), wav.getframerate(), wav.getsampwidth(), wav.getnframes()) == (1, 16000, 2, 1600), "normalized preview PCM")
        await post(path, {"action": "rename"})
        flow = await post(path, {"name": "Renamed sound"})
        check(flow["type"] == "create_entry", "rename")
        path, flow = await begin("manage_notification_sound")
        flow = await post(path, {"sound_id": identity})
        check(flow["description_placeholders"]["sound_name"] == "Renamed sound", "renamed listing")
        await post(path, {"action": "delete"})
        flow = await post(path, {"confirm": True})
        check(flow["type"] == "create_entry", "delete")
        async with client.get(base_url + preview.split("?")[0]) as response:
            check(response.status == 404, "deleted preview unavailable")


def main():
    name = "njorun-audio-probe-" + secrets.token_hex(6)
    volume = name + "-config"
    directory = Path(tempfile.mkdtemp(prefix=name))
    try:
        config = directory / "configuration.yaml"
        config.write_text("default_config:\n")
        probe.docker("volume", "create", volume)
        probe.docker("create", "--name", name, "--restart=no", "--publish", "127.0.0.1::8123", "--volume", f"{volume}:/config", probe.IMAGE)
        probe.docker("cp", str(config), f"{name}:/config/configuration.yaml")
        probe.docker("cp", str(ROOT / "custom_components"), f"{name}:/config/")
        probe.docker("start", name)
        port = probe.docker("port", name, "8123/tcp").rsplit(":", 1)[1]
        base_url = f"http://127.0.0.1:{port}"
        probe.wait_for_home_assistant(base_url)
        tokens, _, _ = vertical.bootstrap(base_url)
        token = tokens["access_token"]
        status, flow = probe.post_json(base_url, "/api/config/config_entries/flow", {"handler": "njorun"}, token)
        check(status == 200 and flow.get("type") == "create_entry", "integration setup")
        for _ in range(60):
            status, entries = probe.http_request(base_url, "/api/config/config_entries/entry?domain=njorun", bearer=token)
            if status == 200 and entries and entries[0].get("state") == "loaded":
                break
            time.sleep(1)
        else:
            raise RuntimeError("integration did not load")
        asyncio.run(exercise(base_url, token, entries[0]["entry_id"]))
        print(json.dumps({"status": "passed", "checks": ["setup", "upload", "conversion", "signed preview", "authentication", "rename", "delete"]}))
    finally:
        # Remove only this probe's uniquely named resources, including on failure.
        try:
            probe.docker("rm", "-f", name)
        finally:
            probe.docker("volume", "rm", volume)
            shutil.rmtree(directory)


if __name__ == "__main__":
    main()
