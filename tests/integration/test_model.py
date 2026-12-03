"""Configuration invariants independent of the Home Assistant installation."""
import json
import importlib.util
import re
from copy import deepcopy
from pathlib import Path
import sys
import unittest

SPEC = importlib.util.spec_from_file_location(
    "njorun_model", Path(__file__).resolve().parents[2] / "custom_components/njorun/model.py")
model = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = model
SPEC.loader.exec_module(model)
Configuration = model.Configuration
ConfigurationError = model.ConfigurationError

CAPABILITIES = {"orientations": ["portrait", "landscape"], "brightness": True}


class ProfileTests(unittest.TestCase):
    def setUp(self):
        self.config = Configuration()
        self.config.add_profile("shared", "Shared", {}, 0)
        self.config.add_profile("other", "Other", {"brightness": 40}, 1)
        for tablet_id, profile in (("one", "shared"), ("two", "shared"), ("three", "other")):
            self.config.add_tablet(tablet_id, tablet_id, profile, CAPABILITIES, self.config.revision)

    def test_shared_settings_validation_cases(self):
        fixture = Path(__file__).resolve().parents[2] / "protocol/fixtures/settings-cases.json"
        for case in json.loads(fixture.read_text()):
            with self.subTest(case=case["name"]):
                settings = dict(model.DEFAULTS, **case["patch"])
                if case["valid"]:
                    self.assertEqual(model.validate_settings(settings), settings)
                else:
                    with self.assertRaises(ConfigurationError):
                        model.validate_settings(settings)

    def test_defaults_match_shared_protocol_fixture(self):
        fixture = Path(__file__).resolve().parents[2] / "protocol/fixtures/default-settings.json"
        self.assertEqual(model.DEFAULTS, json.loads(fixture.read_text()))

    def test_profile_change_fans_out_without_claiming_applied_state(self):
        unchanged = self.config.snapshot("three")
        self.config.edit_profile("shared", {"brightness": 55}, self.config.revision)
        self.assertEqual(self.config.snapshot("one").settings["brightness"], 55)
        self.assertEqual(self.config.snapshot("two").settings["brightness"], 55)
        self.assertEqual(self.config.snapshot("three"), unchanged)
        self.assertNotIn("applied_revision", self.config.dump()["tablets"]["one"])

    def test_overrides_survive_profile_edit_and_clear_uses_latest(self):
        self.config.set_overrides("one", {"brightness": 25, "orientation": "landscape"}, self.config.revision)
        self.config.edit_profile("shared", {"brightness": 60, "theme": "dark"}, self.config.revision)
        first = self.config.snapshot("one")
        self.assertEqual(first.settings["brightness"], 25)
        self.assertEqual(first.settings["theme"], "dark")
        self.assertEqual(self.config.snapshot("two").settings["brightness"], 60)
        self.config.set_overrides("one", {}, self.config.revision)
        self.assertEqual(self.config.snapshot("one").settings["brightness"], 60)

    def test_reassignment_preserves_manual_update_override_and_preview_warns_on_clear(self):
        self.config.set_overrides("one", {"update_policy": "manual"}, self.config.revision)
        self.config.assign("one", "other", self.config.revision)
        self.assertEqual(self.config.snapshot("one").settings["update_policy"], "manual")
        before = self.config.dump()
        preview = self.config.preview_assignment("one", "shared", clear=True)
        self.assertTrue(preview["automatic_updates_enabled"])
        self.assertEqual(self.config.dump(), before)
        self.config.assign("one", "shared", self.config.revision, clear=True)
        self.assertEqual(self.config.snapshot("one").settings["update_policy"], "automatic")

    def test_assigned_profile_deletion_blocked_even_without_connections(self):
        before = self.config.dump()
        with self.assertRaisesRegex(ConfigurationError, "assigned"):
            self.config.delete_profile("shared", self.config.revision)
        self.assertEqual(self.config.dump(), before)
        self.config.assign("one", "other", self.config.revision)
        self.config.assign("two", "other", self.config.revision)
        self.config.delete_profile("shared", self.config.revision)
        self.assertNotIn("shared", self.config.profiles)

    def test_stale_revision_and_unsupported_profile_change_leave_every_tablet_untouched(self):
        self.config.add_tablet("portrait", "Portrait", "shared",
                               {"orientations": ["portrait"], "brightness": True}, self.config.revision)
        before = self.config.dump()
        with self.assertRaisesRegex(ConfigurationError, "changed"):
            self.config.edit_profile("shared", {"brightness": 42}, self.config.revision - 1)
        with self.assertRaisesRegex(ConfigurationError, "Orientation"):
            self.config.edit_profile("shared", {"orientation": "landscape"}, self.config.revision)
        self.assertEqual(self.config.dump(), before)

    def test_incompatible_reassignment_is_atomic(self):
        self.config.edit_profile("other", {"orientation": "landscape"}, self.config.revision)
        self.config.add_tablet("portrait", "Portrait", "shared",
                               {"orientations": ["portrait"], "brightness": False}, self.config.revision)
        before = self.config.dump()
        with self.assertRaises(ConfigurationError):
            self.config.assign("portrait", "other", self.config.revision)
        self.assertEqual(self.config.dump(), before)

    def test_roundtrip_preserves_profiles_assignments_overrides_and_revisions(self):
        self.config.set_overrides("two", {"theme": "dark", "update_policy": "manual"}, self.config.revision)
        state = self.config.dump()
        restored = Configuration.restore(state)
        self.assertEqual(restored.dump(), state)
        state["profiles"]["shared"]["settings"]["brightness"] = 1
        self.assertEqual(restored.snapshot("one").settings["brightness"], 80)

    def test_invalid_settings_are_rejected_atomically(self):
        invalid = [{"brightness": True}, {"brightness": 101}, {"idle_timeout": 0},
                   {"theme": "pink"}, {"unknown": 1}, {"update_time": "25:01"},
                   {"update_time": "02:60"}, {"favorites": ["light.a", "light.a"]},
                   {"entity_order": {"room": "not-a-list"}}, {"room_order": [""]}]
        before = self.config.dump()
        for patch in invalid:
            with self.subTest(patch=patch), self.assertRaises(ConfigurationError):
                self.config.edit_profile("shared", patch, self.config.revision)
            self.assertEqual(self.config.dump(), before)

    def test_visual_controls_and_custom_labels_are_validated(self):
        patch = {
            "light_color_scheme": "porcelain",
            "dark_color_scheme": "graphite",
            "increased_contrast": True,
            "reduced_motion": False,
            "entity_names": {"light.kitchen": "Island lights"},
            "room_names": {"kitchen": "Cooking"},
            "room_icons": {"kitchen": "kitchen"},
        }
        settings = dict(model.DEFAULTS, **patch)
        self.assertEqual(model.validate_settings(settings), settings)
        self.assertEqual(
            model.validate_settings(dict(model.DEFAULTS, color_scheme="porcelain"))["color_scheme"],
            "porcelain",
        )
        for invalid in (
            {"light_color_scheme": "high_contrast"},
            {"dark_color_scheme": "teal"},
            {"increased_contrast": 1},
            {"reduced_motion": "false"},
            {"entity_names": {"light.kitchen": "  "}},
            {"room_names": {"": "Kitchen"}},
            {"room_icons": {"kitchen": "lamp"}},
        ):
            with self.subTest(invalid=invalid), self.assertRaises(ConfigurationError):
                model.validate_settings(dict(model.DEFAULTS, **invalid))

    def test_audio_capabilities_are_explicit_and_bounded(self):
        audio = {
            "input_channels": 2,
            "output_channels": 1,
            "duplex": True,
            "sample_rates": [16000],
            "formats": ["pcm_s16le"],
            "signals": ["doorbell", "emergency"],
        }
        capabilities = dict(CAPABILITIES, live=["audio"], audio=audio)
        self.assertEqual(model.validate_capabilities(capabilities), capabilities)
        for invalid in (
            dict(audio, input_channels=5),
            dict(audio, output_channels=0, duplex=True),
            dict(audio, sample_rates=[16000, 16000]),
            dict(audio, sample_rates=[7999]),
            dict(audio, formats=["float32"]),
            dict(audio, signals=["fire"]),
            dict(audio, extra=True),
        ):
            with self.subTest(invalid=invalid), self.assertRaises(ConfigurationError):
                model.validate_capabilities(dict(CAPABILITIES, audio=invalid))

    def test_restore_migrates_legacy_palettes_and_preserves_partial_overrides(self):
        self.config.set_overrides("one", {"color_scheme": "high_contrast"}, self.config.revision)
        older = self.config.dump()
        for profile in older["profiles"].values():
            settings = profile["settings"]
            for field in (
                "light_color_scheme",
                "dark_color_scheme",
                "increased_contrast",
                "reduced_motion",
                "camera_motion_enabled",
                "camera_motion_sensitivity",
            "intercom_camera",
                "entity_names",
                "room_names",
                "room_icons",
            ):
                settings.pop(field)
        older["profiles"]["shared"]["settings"]["color_scheme"] = "warm"
        older["profiles"]["other"]["settings"]["color_scheme"] = "high_contrast"

        restored = Configuration.restore(older)
        self.assertEqual(restored.profiles["shared"]["settings"]["light_color_scheme"], "warm")
        self.assertEqual(restored.profiles["shared"]["settings"]["dark_color_scheme"], "warm")
        contrast = restored.profiles["other"]["settings"]
        self.assertEqual(contrast["color_scheme"], "njorun")
        self.assertEqual(contrast["light_color_scheme"], "njorun")
        self.assertEqual(contrast["dark_color_scheme"], "njorun")
        self.assertTrue(contrast["increased_contrast"])
        self.assertTrue(contrast["camera_motion_enabled"])
        self.assertEqual(contrast["camera_motion_sensitivity"], 80)
        self.assertEqual(contrast["intercom_camera"], "")
        legacy_override = restored.snapshot("one").settings
        self.assertEqual(legacy_override["light_color_scheme"], "njorun")
        self.assertEqual(legacy_override["dark_color_scheme"], "njorun")
        self.assertTrue(legacy_override["increased_contrast"])
        self.assertEqual(
            set(restored.tablets["one"]["overrides"]),
            {"color_scheme", "light_color_scheme", "dark_color_scheme", "increased_contrast"},
        )

        older["tablets"]["one"]["overrides"] = {"color_scheme": "graphite"}
        restored = Configuration.restore(older)
        snapshot = restored.snapshot("one").settings
        self.assertEqual(snapshot["light_color_scheme"], "graphite")
        self.assertEqual(snapshot["dark_color_scheme"], "graphite")
        self.assertFalse(snapshot["increased_contrast"])
        self.assertEqual(
            set(restored.tablets["one"]["overrides"]),
            {"color_scheme", "light_color_scheme", "dark_color_scheme"},
        )

    def test_restore_does_not_default_missing_preexisting_settings(self):
        older = self.config.dump()
        older["profiles"]["shared"]["settings"].pop("orientation")
        with self.assertRaises(ConfigurationError):
            Configuration.restore(older)

    def test_notification_audio_defaults_are_complete_and_profiles_accept_nested_patches(self):
        audio = self.config.snapshot("one").settings["notification_audio"]
        self.assertEqual(set(audio), set(model.NOTIFICATION_AUDIO_SEVERITIES))
        self.assertEqual(
            audio,
            {
                "info": {"mode": "mute", "sound": "chime", "volume": 50, "interval_s": 30},
                "success": {"mode": "mute", "sound": "success", "volume": 50, "interval_s": 30},
                "warning": {"mode": "mute", "sound": "warning", "volume": 50, "interval_s": 30},
                "error": {"mode": "mute", "sound": "error", "volume": 50, "interval_s": 30},
                "alarm": {"mode": "mute", "sound": "alarm", "volume": 50, "interval_s": 30},
            },
        )
        self.config.edit_profile(
            "shared",
            {"notification_audio": {"info": {"mode": "once", "volume": 72}}},
            self.config.revision,
        )
        self.assertEqual(self.config.snapshot("two").settings["notification_audio"]["info"]["mode"], "once")
        self.assertEqual(self.config.snapshot("two").settings["notification_audio"]["info"]["volume"], 72)
        self.assertEqual(self.config.snapshot("two").settings["notification_audio"]["info"]["sound"], "chime")

    def test_sparse_tablet_audio_override_preserves_profile_updates_and_other_fields(self):
        self.config.set_overrides(
            "one",
            {"notification_audio": {"info": {"mode": "once", "volume": 65}}},
            self.config.revision,
        )
        self.config.edit_profile(
            "shared",
            {"notification_audio": {
                "info": {"sound": "warning"},
                "alarm": {"mode": "interval_until_read", "interval_s": 12},
            }},
            self.config.revision,
        )
        audio = self.config.snapshot("one").settings["notification_audio"]
        self.assertEqual(audio["info"], {"mode": "once", "sound": "warning", "volume": 65, "interval_s": 30})
        self.assertEqual(audio["alarm"]["mode"], "interval_until_read")
        self.assertEqual(audio["success"]["sound"], "success")
        self.assertEqual(
            self.config.tablets["one"]["overrides"]["notification_audio"],
            {"info": {"mode": "once", "volume": 65}},
        )

    def test_older_profiles_and_applied_settings_migrate_audio_defaults(self):
        older = self.config.dump()
        for profile in older["profiles"].values():
            profile["settings"].pop("notification_audio")
        restored = Configuration.restore(older)
        self.assertEqual(
            restored.snapshot("one").settings["notification_audio"],
            model.DEFAULTS["notification_audio"],
        )
        migrated = model.migrate_settings(
            {key: deepcopy(value) for key, value in model.DEFAULTS.items() if key != "notification_audio"},
            complete=True,
        )
        self.assertEqual(migrated["notification_audio"], model.DEFAULTS["notification_audio"])

    def test_notification_audio_requires_exact_fields_and_strict_integer_bounds(self):
        valid = deepcopy(model.DEFAULTS["notification_audio"])
        model.validate_settings({**model.DEFAULTS, "notification_audio": valid})
        valid_custom = deepcopy(valid)
        valid_custom["info"]["sound"] = "custom:door_bell-1"
        model.validate_settings({**model.DEFAULTS, "notification_audio": valid_custom})
        valid["info"].update(volume=0, interval_s=86400)
        model.validate_settings({**model.DEFAULTS, "notification_audio": valid})
        invalid = (
            {**valid, "urgent": valid["alarm"]},
            {key: value for key, value in valid.items() if key != "alarm"},
            {**valid, "info": {**valid["info"], "extra": 1}},
            {**valid, "info": {key: value for key, value in valid["info"].items() if key != "sound"}},
            {**valid, "info": {**valid["info"], "mode": "repeat"}},
            {**valid, "info": {**valid["info"], "sound": "bell"}},
            {**valid, "info": {**valid["info"], "sound": "custom:bad id"}},
            {**valid, "info": {**valid["info"], "volume": True}},
            {**valid, "info": {**valid["info"], "volume": 101}},
            {**valid, "info": {**valid["info"], "interval_s": False}},
            {**valid, "info": {**valid["info"], "interval_s": 86401}},
        )
        for audio in invalid:
            with self.subTest(audio=audio), self.assertRaises(ConfigurationError):
                model.validate_settings({**model.DEFAULTS, "notification_audio": audio})

    def test_notification_audio_capability_is_optional_and_strictly_boolean(self):
        old = dict(CAPABILITIES)
        self.assertEqual(model.validate_capabilities(old), old)
        capable = {**old, "notification_audio": True}
        self.assertEqual(model.validate_capabilities(capable), capable)
        storage = {**old, "asset_storage": True}
        self.assertEqual(model.validate_capabilities(storage), storage)
        for invalid in (0, 1, "true", None):
            with self.subTest(value=invalid), self.assertRaises(ConfigurationError):
                model.validate_capabilities({**old, "notification_audio": invalid})
            with self.subTest(storage_value=invalid), self.assertRaises(ConfigurationError):
                model.validate_capabilities({**old, "asset_storage": invalid})

    def test_accessibility_migration_cases_match_the_shared_fixture(self):
        fixture = Path(__file__).resolve().parents[2] / "protocol/fixtures/settings-accessibility-cases.json"
        for case in json.loads(fixture.read_text()):
            with self.subTest(case=case["name"]):
                stored = dict(model.DEFAULTS)
                for field in case["remove"]:
                    stored.pop(field)
                stored.update(case["patch"])
                migrated = model.migrate_settings(stored, complete=True)
                if case["valid"]:
                    self.assertEqual(model.validate_settings(migrated), migrated)
                    self.assertEqual(migrated["light_color_scheme"], case["light"])
                    self.assertEqual(migrated["dark_color_scheme"], case["dark"])
                    self.assertEqual(migrated["increased_contrast"], case["contrast"])
                else:
                    with self.assertRaises(ConfigurationError):
                        model.validate_settings(migrated)

    def test_duplicate_identity_does_not_replace_assignment(self):
        before = self.config.dump()
        with self.assertRaises(ConfigurationError):
            self.config.add_tablet("one", "Replacement", "other", CAPABILITIES, self.config.revision)
        self.assertEqual(self.config.dump(), before)

    def test_removing_tablet_preserves_shared_profile_and_other_tablets(self):
        other = self.config.snapshot("two")
        self.config.remove_tablet("one", self.config.revision)
        self.assertEqual(self.config.snapshot("two"), other)
        self.assertIn("shared", self.config.profiles)

    def test_corrupt_backup_rejected(self):
        for mutation in (lambda data: data.update(version=99),
                         lambda data: data["tablets"]["one"].update(profile_id="missing"),
                         lambda data: data["tablets"]["one"].update(revision=999),
                         lambda data: data["profiles"]["shared"]["settings"].update(brightness=200)):
            data = self.config.dump()
            mutation(data)
            with self.assertRaises(ConfigurationError):
                Configuration.restore(data)


if __name__ == "__main__":
    unittest.main()


class OrientationChoiceTests(unittest.TestCase):
    def test_the_four_rotations_are_settings_and_capabilities_gate_them(self):
        for orientation in ("portrait", "landscape", "portrait_flipped", "landscape_flipped"):
            settings = dict(model.DEFAULTS, orientation=orientation)
            model.validate_settings(settings)
        four = {"orientations": list(model.CHOICES["orientation"]), "brightness": True}
        model.validate_capabilities(four)
        model.validate_effective(
            dict(model.DEFAULTS, orientation="landscape_flipped"), four
        )
        with self.assertRaises(model.ConfigurationError):
            model.validate_effective(
                dict(model.DEFAULTS, orientation="landscape_flipped"), CAPABILITIES
            )
        with self.assertRaises(model.ConfigurationError):
            model.validate_settings(dict(model.DEFAULTS, orientation="diagonal"))

class LogSinkTests(unittest.TestCase):
    def setUp(self):
        self.config = Configuration()
        self.config.add_profile("shared", "Shared", {}, 0)
        for tablet_id in ("one", "two"):
            self.config.add_tablet(tablet_id, tablet_id, "shared", CAPABILITIES, self.config.revision)

    def test_off_by_default_and_every_tablet_gets_the_same_sink(self):
        self.assertEqual(self.config.snapshot("one").log_sink, "")
        self.config.set_log_sink(" https://loki.example.org ", self.config.revision)
        for tablet_id in ("one", "two"):
            self.assertEqual(self.config.snapshot(tablet_id).log_sink, "https://loki.example.org")
            self.assertEqual(self.config.snapshot(tablet_id).revision, self.config.revision)

    def test_setting_the_same_sink_changes_nothing(self):
        revision = self.config.revision
        self.config.set_log_sink("", revision)
        self.assertEqual(self.config.revision, revision)

    def test_a_stale_revision_is_refused(self):
        with self.assertRaises(ConfigurationError):
            self.config.set_log_sink("http://192.168.2.5:3100", self.config.revision - 1)

    def test_only_urls_the_tablet_accepts_are_valid(self):
        for good in ("", "  ", "http://192.168.2.5:3100", "https://logs.example/loki/api/v1/push",
                     "https://[::1]:3100"):
            with self.subTest(good=good):
                self.assertEqual(model.validate_log_sink(good), good.strip())
        for bad in ("off", "ftp://host", "host:3100", "http://", "http://user:pw@host",
                    "http://host/?q=1", "http://host/#x", "http://ho st", "http://h\u00f6st",
                    "https://" + "a" * 250, 5, None):
            with self.subTest(bad=bad), self.assertRaises(ConfigurationError):
                model.validate_log_sink(bad)

    def test_the_sink_is_stored_and_older_state_without_it_still_loads(self):
        self.config.set_log_sink("https://loki.example.org", self.config.revision)
        restored = Configuration.restore(self.config.dump())
        self.assertEqual(restored.log_sink, "https://loki.example.org")
        older = self.config.dump()
        del older["log_sink"]
        self.assertEqual(Configuration.restore(older).log_sink, "")
        older["log_sink"] = "http://user:pw@host"
        with self.assertRaises(ConfigurationError):
            Configuration.restore(older)

    def test_state_stored_before_visual_settings_existed_loads_current_defaults(self):
        older = self.config.dump()
        for profile in older["profiles"].values():
            del profile["settings"]["ui_scale"]
            del profile["settings"]["color_scheme"]
            for field in (
                "light_color_scheme",
                "dark_color_scheme",
                "increased_contrast",
                "reduced_motion",
                "entity_names",
                "room_names",
                "room_icons",
            ):
                profile["settings"].pop(field)
        restored = Configuration.restore(older)
        self.assertEqual(restored.snapshot("one").settings["ui_scale"], 100)
        self.assertEqual(restored.snapshot("one").settings["color_scheme"], "njorun")
        self.assertEqual(restored.snapshot("one").settings["light_color_scheme"], "njorun")
        self.assertEqual(restored.snapshot("one").settings["dark_color_scheme"], "njorun")
        # A value that is stored stays.
        older["profiles"]["shared"]["settings"]["ui_scale"] = 150
        older["profiles"]["shared"]["settings"]["color_scheme"] = "warm"
        self.assertEqual(Configuration.restore(older).snapshot("one").settings["ui_scale"], 150)
        self.assertEqual(
            Configuration.restore(older).snapshot("one").settings["color_scheme"], "warm"
        )
        older["profiles"]["shared"]["settings"]["ui_scale"] = 74
        with self.assertRaises(ConfigurationError):
            Configuration.restore(older)


class ClientIdTests(unittest.TestCase):
    def test_the_client_id_of_a_grant_is_the_one_the_firmware_accepts(self):
        # The firmware refuses a saved setup whose client id it does not know, which sends a
        # paired tablet back into the setup at its next start.
        root = Path(__file__).resolve().parents[2]
        shared = json.loads((root / "protocol/fixtures/client-ids.json").read_text())["granted"]
        source = (root / "custom_components/njorun/runtime.py").read_text()
        match = re.search(r'^GRANT_CLIENT_ID = "([^"]+)"$', source, re.MULTILINE)
        self.assertIsNotNone(match)
        self.assertEqual(match.group(1), shared)


class OptionsMenuTests(unittest.TestCase):
    def test_sound_library_can_be_managed_before_pairing_a_tablet(self):
        self.assertIn("notification_sounds", model.options_menu(profiles=1, sounds_available=True))

    def test_one_profile_offers_editing_creating_and_logging(self):
        self.assertEqual(
            model.options_menu(profiles=1),
            [
                "edit_profile",
                "add_profile",
                "edit_entity_names",
                "edit_room_display",
                "remote_logging",
            ],
        )

    def test_deleting_needs_a_profile_to_keep(self):
        entries = model.options_menu(profiles=2)
        self.assertEqual(
            entries,
            [
                "edit_profile",
                "add_profile",
                "edit_entity_names",
                "edit_room_display",
                "delete_profile",
                "remote_logging",
            ],
        )

    def test_network_entries_need_a_tablet_with_network_interfaces(self):
        self.assertNotIn("network_tablet", model.options_menu(profiles=1))
        entries = model.options_menu(profiles=1, network_tablets=1)
        self.assertEqual(
            entries,
            [
                "edit_profile",
                "add_profile",
                "edit_entity_names",
                "edit_room_display",
                "network_profile",
                "network_tablet",
                "remote_logging",
            ],
        )

    def test_tablet_tasks_are_not_in_the_options(self):
        entries = model.options_menu(profiles=3)
        for gone in ("approve_tablet", "set_overrides", "clear_overrides", "assign", "remove_tablet"):
            self.assertNotIn(gone, entries)
