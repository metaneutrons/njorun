"""Sound library, conversion, validation, and tablet asset transfer tests."""

from __future__ import annotations

import array
import asyncio
import hashlib
import importlib.util
import json
import math
import shutil
import subprocess
import tempfile
import unittest
import wave
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
SOUNDS_PATH = ROOT / "custom_components" / "njorun" / "sounds.py"
SPEC = importlib.util.spec_from_file_location("njorun_sounds_under_test", SOUNDS_PATH)
sounds = importlib.util.module_from_spec(SPEC)
assert SPEC is not None and SPEC.loader is not None
SPEC.loader.exec_module(sounds)

FFMPEG = shutil.which("ffmpeg")


class SoundCommandValidationTests(unittest.TestCase):
    def test_sound_status_and_exact_command_shapes(self):
        self.assertTrue(sounds.valid_sound_command("sound_status", {}))
        for value in (None, [], {"id": "x"}, {"unexpected": False}):
            self.assertFalse(sounds.valid_sound_command("sound_status", value))

        self.assertTrue(sounds.valid_sound_command("sound_commit", {"id": "door-bell_1"}))
        self.assertTrue(sounds.valid_sound_command("sound_delete", {"id": "door-bell_1"}))
        self.assertFalse(sounds.valid_sound_command("sound_commit", {"id": "bell", "extra": 1}))
        self.assertFalse(sounds.valid_sound_command("sound_delete", {"id": "../bell"}))

    def test_begin_enforces_id_size_evenness_digest_and_integer_boolean_rules(self):
        digest = "a" * 64
        good = {"id": "bell_1", "bytes": 2, "sha256": digest}
        self.assertTrue(sounds.valid_sound_command("sound_begin", good))
        self.assertTrue(
            sounds.valid_sound_command(
                "sound_begin", {**good, "id": "a" * 48, "bytes": sounds.MAX_SOUND_BYTES}
            )
        )
        for value in (
            {**good, "id": ""},
            {**good, "id": "x" * 49},
            {**good, "id": "has/slash"},
            {**good, "bytes": True},
            {**good, "bytes": False},
            {**good, "bytes": 1},
            {**good, "bytes": 3},
            {**good, "bytes": sounds.MAX_SOUND_BYTES + 2},
            {**good, "bytes": 2.0},
            {**good, "sha256": "A" * 64},
            {**good, "sha256": "a" * 63},
            {**good, "extra": None},
            {key: value for key, value in good.items() if key != "sha256"},
        ):
            with self.subTest(value=value):
                self.assertFalse(sounds.valid_sound_command("sound_begin", value))

    def test_chunks_require_bounded_even_base64_and_integer_offsets(self):
        good = {"id": "bell", "offset": 0, "data": "AQACAA=="}
        self.assertTrue(sounds.valid_sound_command("sound_chunk", good))
        self.assertTrue(
            sounds.valid_sound_command(
                "sound_chunk",
                {
                    "id": "bell",
                    "offset": 0,
                    "data": sounds.base64.b64encode(b"\x00\x00" * 1024).decode("ascii"),
                },
            )
        )
        for value in (
            {**good, "offset": True},
            {**good, "offset": -2},
            {**good, "offset": 1},
            {**good, "offset": 2.0},
            {**good, "data": "AQ=="},  # One decoded byte is not an aligned PCM sample.
            {**good, "data": "AQACAA==\n"},
            {**good, "data": "not-base64"},
            {**good, "data": ""},
            {**good, "extra": "field"},
        ):
            with self.subTest(value=value):
                self.assertFalse(sounds.valid_sound_command("sound_chunk", value))

        oversized = {
            "id": "bell",
            "offset": 0,
            "data": sounds.base64.b64encode(b"\x00" * 2049).decode("ascii"),
        }
        self.assertFalse(sounds.valid_sound_command("sound_chunk", oversized))


class SoundLibraryTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.library = sounds.SoundLibrary(self.root)

    def tearDown(self):
        self.temporary.cleanup()

    def test_add_read_hash_dedup_rename_and_delete_persist(self):
        pcm = b"\x01\x00\xfe\x7f" * 800
        first = self.library.add("Doorbell", pcm)
        identity = hashlib.sha256(pcm).hexdigest()[:32]
        self.assertEqual(first["id"], identity)
        self.assertEqual(first["sha256"], hashlib.sha256(pcm).hexdigest())
        self.assertEqual(self.library.read(identity), pcm)

        duplicate = self.library.add("Front door", pcm)
        self.assertEqual(duplicate["id"], identity)
        self.assertEqual(len(list(self.root.glob("*.pcm"))), 1)
        self.assertEqual(self.library.assets[identity]["name"], "Front door")

        self.library.rename(identity, "Entrance")
        restored = sounds.SoundLibrary(self.root)
        restored.load()
        self.assertEqual(restored.assets[identity]["name"], "Entrance")
        self.assertEqual(restored.read(identity), pcm)

        restored.remove(identity)
        after_delete = sounds.SoundLibrary(self.root)
        after_delete.load()
        self.assertEqual(after_delete.assets, {})
        self.assertEqual(after_delete.deleted, {identity})
        self.assertFalse((self.root / f"{identity}.pcm").exists())

    def test_library_updates_are_copy_on_write_for_existing_readers(self):
        first = self.library.add("Original", b"\x01\x00")
        old_assets = self.library.assets
        old_asset = old_assets[first["id"]]

        self.library.rename(first["id"], "Renamed")

        self.assertIsNot(self.library.assets, old_assets)
        self.assertEqual(old_assets[first["id"]]["name"], "Original")
        self.assertEqual(old_asset["name"], "Original")
        self.library.remove(first["id"])
        self.assertIn(first["id"], old_assets)

    def test_deleted_history_stays_bounded_after_many_successful_deletions(self):
        identities = []
        for index in range(257):
            pcm = index.to_bytes(2, "little")
            asset = self.library.add(f"Tone {index}", pcm)
            identities.append(asset["id"])
            self.library.remove(asset["id"])

        self.assertEqual(self.library.assets, {})
        self.assertEqual(len(self.library.deleted), 256)
        self.assertNotIn(identities[-1], self.library.assets)
        self.assertTrue((self.root / "catalog.json").is_file())

    def test_read_rejects_missing_and_digest_corrupted_blobs(self):
        pcm = b"\x00\x00\x01\x00"
        asset = self.library.add("Short tone", pcm)
        path = self.root / f"{asset['id']}.pcm"
        path.write_bytes(b"\x00\x00\x02\x00")
        with self.assertRaisesRegex(sounds.SoundError, "checksum"):
            self.library.read(asset["id"])
        path.unlink()
        with self.assertRaisesRegex(sounds.SoundError, "missing or damaged"):
            self.library.read(asset["id"])

    def test_invalid_metadata_is_rejected_without_accepting_partial_catalog(self):
        valid_asset = {
            "id": "a" * 32,
            "name": "Tone",
            "bytes": 2,
            "sha256": "b" * 64,
        }
        invalid_catalogs = (
            {"version": 2, "assets": [], "deleted": []},
            {"version": 1, "assets": [], "deleted": [], "unexpected": True},
            {"version": 1, "assets": "not a list", "deleted": []},
            {"version": 1, "assets": [valid_asset, valid_asset], "deleted": []},
            {"version": 1, "assets": [{**valid_asset, "bytes": True}], "deleted": []},
            {"version": 1, "assets": [{**valid_asset, "name": "bad\nname"}], "deleted": []},
            {"version": 1, "assets": [valid_asset], "deleted": ["../outside"]},
        )
        for catalog in invalid_catalogs:
            with self.subTest(catalog=catalog):
                (self.root / "catalog.json").write_text(json.dumps(catalog), encoding="utf-8")
                fresh = sounds.SoundLibrary(self.root)
                with self.assertRaises(sounds.SoundError):
                    fresh.load()
                self.assertEqual(fresh.assets, {})

        (self.root / "catalog.json").write_text("not json", encoding="utf-8")
        with self.assertRaisesRegex(sounds.SoundError, "Invalid stored"):
            sounds.SoundLibrary(self.root).load()

    def test_add_rejects_invalid_pcm_and_name(self):
        for pcm in (b"", b"\x00", b"\x00\x00" * (sounds.MAX_SOUND_BYTES // 2 + 1)):
            with self.subTest(size=len(pcm)):
                with self.assertRaises(sounds.SoundError):
                    self.library.add("Tone", pcm)
        for name in ("", "  ", "bad\nname", "x" * 81):
            with self.subTest(name=name):
                with self.assertRaises(sounds.SoundError):
                    self.library.add(name, b"\x00\x00")


class AudioConversionTests(unittest.TestCase):
    def test_rejects_text_oversize_upload_and_ffmpeg_timeout(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "not-audio.txt"
            path.write_text("this is not an audio stream", encoding="utf-8")
            with self.assertRaises(sounds.SoundError):
                sounds.convert_audio(path, FFMPEG or "ffmpeg")

            path.write_bytes(b"x")
            with path.open("r+b") as output:
                output.truncate(sounds.MAX_UPLOAD_BYTES + 1)
            with self.assertRaisesRegex(sounds.SoundError, "10 MiB"):
                sounds.convert_audio(path, FFMPEG or "ffmpeg")

            path.write_bytes(b"small upload")
            with patch.object(sounds.subprocess, "run", side_effect=subprocess.TimeoutExpired("ffmpeg", 30)):
                with self.assertRaisesRegex(sounds.SoundError, "timed out"):
                    sounds.convert_audio(path, "ffmpeg")

    @unittest.skipUnless(FFMPEG, "local ffmpeg is needed for real codec conversion")
    def test_ffmpeg_converts_wav_mp3_flac_ogg_and_aac_to_mono_16khz_s16(self):
        with tempfile.TemporaryDirectory() as directory:
            directory_path = Path(directory)
            source = directory_path / "source.wav"
            encoder_output = subprocess.run(
                [FFMPEG, "-hide_banner", "-encoders"],
                check=True,
                capture_output=True,
                text=True,
                timeout=30,
            ).stdout
            vorbis_encoder = "libvorbis" if "libvorbis" in encoder_output else "vorbis"
            sample_rate = 44_100
            frames = 4_410  # 0.1 seconds at 44.1 kHz.
            samples = array.array("h")
            for index in range(frames):
                value = int(12_000 * math.sin(2 * math.pi * 440 * index / sample_rate))
                samples.extend((value, value // 2))
            with wave.open(str(source), "wb") as output:
                output.setnchannels(2)
                output.setsampwidth(2)
                output.setframerate(sample_rate)
                output.writeframes(samples.tobytes())

            inputs = {
                "wav": (".wav", []),
                "mp3": (".mp3", ["-c:a", "libmp3lame", "-b:a", "128k"]),
                "flac": (".flac", ["-c:a", "flac"]),
                "ogg": (".ogg", ["-strict", "-2", "-c:a", vorbis_encoder, "-q:a", "4"]),
                "aac": (".aac", ["-c:a", "aac", "-b:a", "128k", "-f", "adts"]),
            }
            for codec, (suffix, options) in inputs.items():
                with self.subTest(codec=codec):
                    converted_input = directory_path / f"source{suffix}"
                    if codec == "wav":
                        converted_input = source
                    else:
                        subprocess.run(
                            [FFMPEG, "-nostdin", "-hide_banner", "-loglevel", "error", "-y",
                             "-i", str(source), *options, str(converted_input)],
                            check=True,
                            capture_output=True,
                            timeout=30,
                        )

                    pcm = sounds.convert_audio(converted_input, FFMPEG)
                    self.assertGreater(len(pcm), 0)
                    self.assertEqual(len(pcm) % 2, 0)
                    self.assertLessEqual(len(pcm), 9600, "decoded duration stays below 0.3 seconds")
                    if codec == "wav":
                        self.assertEqual(len(pcm), 3_200)

                    normalized = directory_path / f"normalized-{codec}.wav"
                    subprocess.run(
                        [FFMPEG, "-nostdin", "-hide_banner", "-loglevel", "error", "-y",
                         "-f", "s16le", "-ar", "16000", "-ac", "1", "-i", "pipe:0",
                         "-c:a", "pcm_s16le", str(normalized)],
                        input=pcm,
                        check=True,
                        capture_output=True,
                        timeout=30,
                    )
                    with wave.open(str(normalized), "rb") as output:
                        self.assertEqual(output.getnchannels(), 1)
                        self.assertEqual(output.getsampwidth(), 2)
                        self.assertEqual(output.getframerate(), 16_000)

    @unittest.skipUnless(FFMPEG, "local ffmpeg is needed for duration-limit conversion")
    def test_rejects_audio_longer_than_thirty_seconds(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "long.wav"
            sample_rate = 48_000
            frame_count = sample_rate * 31
            with wave.open(str(path), "wb") as output:
                output.setnchannels(1)
                output.setsampwidth(2)
                output.setframerate(sample_rate)
                output.writeframes(b"\x00\x00" * frame_count)
            with self.assertRaisesRegex(sounds.SoundError, "30 seconds"):
                sounds.convert_audio(path, FFMPEG)


class FakeConfig:
    def __init__(self, root: Path):
        self.root = root

    def path(self, *parts: str) -> str:
        return str(self.root.joinpath(*parts))


class FakeHass:
    def __init__(self, root: Path):
        self.config = FakeConfig(root)

    async def async_add_executor_job(self, function, *args):
        return function(*args)


class FakeConfiguration:
    def __init__(self):
        self.profiles = {"default": {"settings": {}}}
        self.tablets = {
            "tablet-1": {
                "capabilities": {"asset_storage": True},
                "overrides": {},
            }
        }
        self.settings: dict[str, dict] = {}

    def snapshot(self, tablet_id: str):
        return SimpleNamespace(settings=self.settings.get(tablet_id, {}))


class FakeRuntime:
    def __init__(self, root: Path, status: dict | None = None):
        self.hass = FakeHass(root)
        self.entry = SimpleNamespace(entry_id="entry-1")
        self._lock = asyncio.Lock()
        self.configuration = FakeConfiguration()
        self.status = status or {"sounds": [], "upload_free_bytes": 1_000_000}
        self.applied: dict[str, dict] = {}
        self.pending_operations = {}
        self.reclaimed_bytes: dict[str, int] = {}
        self.sent: list[tuple[str, str, dict]] = []
        self.status_queries = 0
        self.writes: list[str] = []

    async def async_send_command(self, tablet_id: str, name: str, value: dict):
        self.sent.append((tablet_id, name, value.copy()))
        if name == "sound_delete":
            identity = value["id"]
            self.status["sounds"] = [
                present for present in self.status["sounds"] if present != identity
            ]
            self.status["upload_free_bytes"] += self.reclaimed_bytes.get(identity, 0)

    def asset_status(self, tablet_id: str):
        self.status_queries += 1
        return self.status.copy()

    def is_available(self, tablet_id: str) -> bool:
        return True

    def async_write_tablet_state(self, tablet_id: str) -> None:
        self.writes.append(tablet_id)


class SoundsManagerTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.runtime = FakeRuntime(Path(self.temporary.name))
        self.manager = sounds.SoundsManager(self.runtime)

    def tearDown(self):
        self.temporary.cleanup()

    async def test_status_precedes_upload_and_commit_is_the_last_transfer_command(self):
        pcm = b"\x01\x00" * 2048
        asset = self.manager.library.add("Doorbell", pcm)
        profiles = {"info": {"sound": f"custom:{asset['id']}"}}

        await self.manager.ensure_for_tablet("tablet-1", profiles)

        names = [name for _, name, _ in self.runtime.sent]
        self.assertEqual(names[0], "sound_status")
        self.assertEqual(names[1], "sound_begin")
        self.assertEqual(names[-1], "sound_commit")
        self.assertEqual(names.count("sound_chunk"), 2)
        chunks = [value for _, name, value in self.runtime.sent if name == "sound_chunk"]
        self.assertEqual([chunk["offset"] for chunk in chunks], [0, 2048])
        self.assertEqual(self.runtime.sent[-1][2], {"id": asset["id"]})

    async def test_insufficient_free_space_sends_status_but_no_upload_chunks(self):
        pcm = b"\x00\x00" * 10
        asset = self.manager.library.add("Tiny", pcm)
        self.runtime.status["upload_free_bytes"] = len(pcm) - 1

        with self.assertRaisesRegex(sounds.SoundError, "Not enough asset storage"):
            await self.manager.ensure_for_tablet(
                "tablet-1", {"info": {"sound": f"custom:{asset['id']}"}}
            )

        self.assertEqual([name for _, name, _ in self.runtime.sent], ["sound_status"])

    async def test_deleted_tombstones_are_sent_before_needed_uploads(self):
        identity = "a" * 32
        self.manager.library.deleted.add(identity)
        unknown = "b" * 32
        self.runtime.status["sounds"] = [identity, unknown]

        await self.manager.ensure_for_tablet("tablet-1", {})

        self.assertEqual(
            [name for _, name, _ in self.runtime.sent],
            ["sound_status", "sound_delete", "sound_delete"],
        )
        self.assertEqual(
            {value["id"] for _, name, value in self.runtime.sent if name == "sound_delete"},
            {identity, unknown},
        )

    async def test_new_profile_keeps_currently_applied_sound_until_sync(self):
        applied = self.manager.library.add("Applied", b"\x01\x00" * 10)
        selected = self.manager.library.add("Selected", b"\x02\x00" * 10)
        stale = "c" * 32
        self.runtime.applied["tablet-1"] = {
            "settings": {
                "notification_audio": {"info": {"sound": f"custom:{applied['id']}"}}
            }
        }
        self.runtime.status["sounds"] = [applied["id"], stale]

        await self.manager.ensure_for_tablet(
            "tablet-1", {"info": {"sound": f"custom:{selected['id']}"}}
        )

        deletes = [value["id"] for _, name, value in self.runtime.sent if name == "sound_delete"]
        self.assertEqual(deletes, [stale])
        self.assertNotIn(applied["id"], deletes)
        self.assertIn(
            ("tablet-1", "sound_begin", {
                "id": selected["id"],
                "bytes": selected["bytes"],
                "sha256": selected["sha256"],
            }),
            self.runtime.sent,
        )
        self.assertIn(applied["id"], self.runtime.status["sounds"])

    async def test_cleanup_preserves_in_flight_config_and_delete_waits_for_ack(self):
        asset = self.manager.library.add("In flight", b"\x05\x00" * 10)
        settings = {"notification_audio": {"info": {"sound": f"custom:{asset['id']}"}}}
        self.runtime.pending_operations["op"] = SimpleNamespace(tablet_id="tablet-1", expires_at=float("inf"), settings=settings)
        self.runtime.status["sounds"] = [asset["id"]]
        await self.manager.ensure_for_tablet("tablet-1", {})
        self.assertIn(asset["id"], self.runtime.status["sounds"])
        with self.assertRaises(sounds.SoundError):
            await self.manager.delete(asset["id"])
        self.runtime.pending_operations.clear()
        self.runtime.applied["tablet-1"] = {"settings": settings}
        with self.assertRaises(sounds.SoundError):
            await self.manager.delete(asset["id"])

    async def test_applied_cleanup_keeps_sound_from_newer_desired_configuration(self):
        applied = self.manager.library.add("Applied", b"\x05\x00" * 10)
        desired = self.manager.library.add("Pending desired", b"\x06\x00" * 10)
        applied_audio = {"info": {"sound": f"custom:{applied['id']}"}}
        self.runtime.applied["tablet-1"] = {"settings": {"notification_audio": applied_audio}}
        self.runtime.configuration.settings["tablet-1"] = {
            "notification_audio": {"warning": {"sound": f"custom:{desired['id']}"}}
        }
        self.runtime.status["sounds"] = [applied["id"], desired["id"]]

        # Model delayed post-ACK cleanup for the old applied settings while a newer desired
        # configuration has already staged its sound on the tablet.
        await self.manager.ensure_for_tablet("tablet-1", applied_audio)

        deleted = [value["id"] for _, name, value in self.runtime.sent if name == "sound_delete"]
        self.assertEqual(deleted, [])
        self.assertEqual(set(self.runtime.status["sounds"]), {applied["id"], desired["id"]})

    async def test_pruning_old_cached_sound_reclaims_space_before_upload(self):
        pcm = b"\x03\x00" * 20
        asset = self.manager.library.add("Needed", pcm)
        stale = "d" * 32
        self.runtime.status["sounds"] = [stale]
        self.runtime.status["upload_free_bytes"] = len(pcm) - 1
        self.runtime.reclaimed_bytes[stale] = len(pcm)

        await self.manager.ensure_for_tablet(
            "tablet-1", {"warning": {"sound": f"custom:{asset['id']}"}}
        )

        names = [name for _, name, _ in self.runtime.sent]
        self.assertEqual(names[0:2], ["sound_status", "sound_delete"])
        self.assertEqual(names[2], "sound_begin")
        self.assertEqual(names[-1], "sound_commit")
        self.assertNotIn(stale, self.runtime.status["sounds"])
        self.assertEqual(self.runtime.status_queries, 2)

    async def test_missing_custom_sound_is_rejected_before_querying_tablet(self):
        with self.assertRaisesRegex(sounds.SoundError, "missing or being deleted"):
            await self.manager.ensure_for_tablet(
                "tablet-1", {"info": {"sound": "custom:missing"}}
            )
        self.assertEqual(self.runtime.sent, [])

    async def test_delete_is_blocked_while_profile_or_tablet_uses_sound(self):
        asset = self.manager.library.add("Doorbell", b"\x00\x00" * 20)
        self.runtime.configuration.profiles["default"]["settings"] = {
            "notification_audio": {"info": {"sound": f"custom:{asset['id']}"}}
        }

        with self.assertRaisesRegex(sounds.SoundError, "used by a profile or tablet"):
            await self.manager.delete(asset["id"])

        self.assertEqual(self.manager.library.read(asset["id"]), b"\x00\x00" * 20)
        self.assertEqual(self.runtime.sent, [])


if __name__ == "__main__":
    unittest.main()
