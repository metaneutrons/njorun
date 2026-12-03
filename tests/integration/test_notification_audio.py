"""Notification audio profiles, runtime mutations and device-reported state."""

from __future__ import annotations

import asyncio
from copy import deepcopy
import importlib
import sys
import types
import unittest
from dataclasses import dataclass
from unittest.mock import MagicMock, patch

import test_live as base


AUDIO_CAPABILITIES = {
    "orientations": ["portrait"],
    "brightness": True,
    "notification_audio": True,
}


def _platform_modules():
    """Load native entity modules with small HA entity stubs."""
    ha = types.ModuleType("homeassistant")
    ha.__path__ = []
    config_entries = types.ModuleType("homeassistant.config_entries")
    config_entries.ConfigEntry = type("ConfigEntry", (), {})
    core = types.ModuleType("homeassistant.core")
    core.HomeAssistant = type("HomeAssistant", (), {})
    exceptions = types.ModuleType("homeassistant.exceptions")
    exceptions.HomeAssistantError = type("HomeAssistantError", (Exception,), {})
    helpers = types.ModuleType("homeassistant.helpers")
    helpers.__path__ = []
    storage = types.ModuleType("homeassistant.helpers.storage")
    storage.Store = base.runtime_module.Store
    components = types.ModuleType("homeassistant.components")
    components.__path__ = []
    select = types.ModuleType("homeassistant.components.select")
    select.SelectEntity = type("SelectEntity", (), {})
    number = types.ModuleType("homeassistant.components.number")
    number.NumberEntity = type("NumberEntity", (), {})
    sensor = types.ModuleType("homeassistant.components.sensor")
    sensor.SensorEntity = type("SensorEntity", (), {})

    @dataclass(frozen=True, kw_only=True)
    class SensorEntityDescription:
        key: str
        translation_key: str | None = None
        device_class: object | None = None
        native_unit_of_measurement: object | None = None
        suggested_unit_of_measurement: object | None = None
        state_class: object | None = None
        entity_category: object | None = None
        options: list[str] | None = None

    sensor.SensorEntityDescription = SensorEntityDescription
    sensor.SensorDeviceClass = types.SimpleNamespace(
        DATA_SIZE="data_size",
        DURATION="duration",
        SIGNAL_STRENGTH="signal_strength",
        ENUM="enum",
    )
    sensor.SensorStateClass = types.SimpleNamespace(MEASUREMENT="measurement")
    const = types.ModuleType("homeassistant.const")
    const.EntityCategory = types.SimpleNamespace(CONFIG="config", DIAGNOSTIC="diagnostic")
    const.SIGNAL_STRENGTH_DECIBELS_MILLIWATT = "dBm"
    const.UnitOfInformation = types.SimpleNamespace(BYTES="B", KILOBYTES="kB")
    const.UnitOfTime = types.SimpleNamespace(SECONDS="s")
    platform = types.ModuleType("homeassistant.helpers.entity_platform")
    platform.AddEntitiesCallback = object
    helpers.entity_platform = platform
    helpers.storage = storage
    modules = {
        "homeassistant": ha,
        "homeassistant.config_entries": config_entries,
        "homeassistant.core": core,
        "homeassistant.exceptions": exceptions,
        "homeassistant.helpers": helpers,
        "homeassistant.helpers.storage": storage,
        "homeassistant.components": components,
        "homeassistant.components.select": select,
        "homeassistant.components.number": number,
        "homeassistant.components.sensor": sensor,
        "homeassistant.const": const,
        "homeassistant.helpers.entity_platform": platform,
    }
    with patch.dict(sys.modules, modules):
        select_module = importlib.import_module(f"{base.PACKAGE_NAME}.select")
        number_module = importlib.import_module(f"{base.PACKAGE_NAME}.number")
        sensor_module = importlib.import_module(f"{base.PACKAGE_NAME}.sensor")
    return select_module, number_module, sensor_module


class NotificationAudioRuntimeTests(unittest.IsolatedAsyncioTestCase):
    async def test_asset_status_is_validated_and_session_scoped(self):
        capabilities = {
            **AUDIO_CAPABILITIES,
            "asset_storage": True,
            "live": ["sounds"],
        }
        runtime = base._runtime(capabilities)
        session, connection, noise = await base._establish(runtime)
        status = {
            "type": "asset_status",
            "format_version": 1,
            "total_bytes": 4 * 1024 * 1024,
            "used_bytes": 128_000,
            "free_bytes": 4 * 1024 * 1024 - 128_000,
            "upload_free_bytes": 4 * 1024 * 1024 - 128_000 - 65_536,
            "max_sound_bytes": 960_000,
            "pcm_bytes_per_second": 32_000,
            "sounds": ["abc_123"],
        }
        await base._receive(runtime, session, connection, noise, status)
        self.assertEqual(runtime.asset_status("t1"), status)
        runtime._close_session(session.session_id)
        self.assertIsNone(runtime.asset_status("t1"))

    async def test_asset_status_rejects_inexact_fields_and_inconsistent_counts(self):
        capabilities = {
            **AUDIO_CAPABILITIES,
            "asset_storage": True,
            "live": ["sounds"],
        }
        status = {
            "type": "asset_status",
            "format_version": 1,
            "total_bytes": 100_000,
            "used_bytes": 10_000,
            "free_bytes": 90_000,
            "upload_free_bytes": 24_464,
            "max_sound_bytes": 960_000,
            "pcm_bytes_per_second": 32_000,
            "sounds": [],
        }
        for update in (
            {"extra": True},
            {"used_bytes": True},
            {"free_bytes": 89_999},
            {"sounds": ["bad/id"]},
            {"total_bytes": 4 * 1024 * 1024 + 1, "free_bytes": 4 * 1024 * 1024 + 1 - 10_000},
        ):
            runtime = base._runtime(capabilities)
            session, connection, noise = await base._establish(runtime)
            with self.assertRaises(base.RuntimeError):
                await base._receive(runtime, session, connection, noise, {**status, **update})
            self.assertEqual(session.phase, "closed")

    async def test_storage_sensors_are_capability_gated_and_session_fresh(self):
        _select_module, _number_module, sensor_module = _platform_modules()
        capabilities = {
            "orientations": ["portrait"],
            "brightness": True,
            "asset_storage": True,
            "live": ["sounds"],
        }
        runtime = base._runtime(capabilities)
        sensors = sensor_module.create_entities(runtime, "t1")
        asset_sensors = {
            sensor._key: sensor
            for sensor in sensors
            if sensor.__class__.__name__ == "NjorunAssetStorageSensor"
        }
        self.assertEqual(set(asset_sensors), {
            "asset_free_bytes", "asset_used_bytes", "audio_free_seconds"
        })
        self.assertTrue(all(not sensor.available for sensor in asset_sensors.values()))

        session, connection, noise = await base._establish(runtime)
        await base._receive(
            runtime,
            session,
            connection,
            noise,
            {
                "type": "asset_status",
                "format_version": 1,
                "total_bytes": 200_000,
                "used_bytes": 100_000,
                "free_bytes": 100_000,
                "upload_free_bytes": 64_000,
                "max_sound_bytes": 960_000,
                "pcm_bytes_per_second": 32_000,
                "sounds": [],
            },
        )
        self.assertEqual(asset_sensors["asset_free_bytes"].native_value, 100_000)
        self.assertEqual(asset_sensors["asset_used_bytes"].native_value, 100_000)
        self.assertEqual(asset_sensors["audio_free_seconds"].native_value, 2)

        runtime._close_session(session.session_id)
        self.assertFalse(asset_sensors["audio_free_seconds"].available)
        unsupported = base._runtime(
            {"orientations": ["portrait"], "brightness": True}
        )
        self.assertFalse(
            any(
                entity.__class__.__name__ == "NjorunAssetStorageSensor"
                for entity in sensor_module.create_entities(unsupported, "t1")
            )
        )

    async def test_sound_commands_use_the_offered_part_and_reject_invalid_payloads(self):
        runtime = base._runtime(
            {"orientations": ["portrait"], "brightness": True, "live": ["sounds"]}
        )
        session, connection, noise = await base._establish(runtime)
        with self.assertRaisesRegex(base.RuntimeError, "Invalid command value"):
            await runtime.async_send_command("t1", "sound_status", {"unexpected": 1})
        send = asyncio.create_task(runtime.async_send_command("t1", "sound_status", {}))
        await asyncio.sleep(0)
        command = noise.sent[-1]
        self.assertEqual(command["name"], "sound_status")
        await base._receive(
            runtime,
            session,
            connection,
            noise,
            {
                "type": "command_result",
                "command_id": command["command_id"],
                "ok": True,
                "reason": None,
            },
        )
        await send
        session.offered = ()
        with self.assertRaisesRegex(base.RuntimeError, "does not support"):
            await runtime.async_send_command("t1", "sound_status", {})

    async def test_custom_audio_uses_builtin_sound_without_asset_storage(self):
        settings = deepcopy(base.model.DEFAULTS)
        settings["notification_audio"]["warning"]["sound"] = "custom:bell-1"
        capabilities = {**AUDIO_CAPABILITIES, "asset_storage": False}
        wire = base.runtime_module._transport_settings(settings, capabilities)
        expected = base.runtime_module._expected_ack_settings(settings, capabilities)
        self.assertEqual(wire["notification_audio"]["warning"]["sound"], "warning")
        self.assertEqual(expected["notification_audio"], wire["notification_audio"])

    async def test_asset_sync_runs_outside_lock_and_after_applied_ack(self):
        runtime = base._runtime(
            {**AUDIO_CAPABILITIES, "asset_storage": True, "live": ["sounds"]}
        )

        class Library:
            def __init__(self):
                self.calls = []

            def validate_profiles(self, _profiles):
                pass

            async def ensure_for_tablet(self, tablet_id, profiles):
                self.calls.append((tablet_id, deepcopy(profiles), runtime._lock.locked()))

        library = runtime.sound_library = Library()
        runtime.hass.async_create_task = asyncio.create_task
        session, connection, noise = await base._establish(runtime)
        await runtime.async_send_initial_configuration(session)
        self.assertEqual(library.calls[0][0], "t1")
        self.assertFalse(library.calls[0][2])
        wire = noise.sent[-1]
        await base._receive(
            runtime,
            session,
            connection,
            noise,
            {
                "type": "applied",
                "operation_id": wire["operation_id"],
                "revision": wire["revision"],
                "settings": wire["settings"],
            },
        )
        await asyncio.sleep(0)
        self.assertEqual(len(library.calls), 2)
        self.assertFalse(library.calls[1][2])

    async def test_unload_cancels_pending_asset_cleanup(self):
        runtime = base._runtime({**AUDIO_CAPABILITIES, "asset_storage": True, "live": ["sounds"]})
        entered, cancelled = asyncio.Event(), asyncio.Event()
        class Library:
            async def ensure_for_tablet(self, _tablet, _profiles):
                entered.set()
                try:
                    await asyncio.Event().wait()
                finally:
                    cancelled.set()
        runtime.sound_library = Library()
        runtime.hass.async_create_task = asyncio.create_task
        await base._establish(runtime)
        runtime._schedule_applied_asset_sync("t1", base.model.DEFAULTS)
        await asyncio.wait_for(entered.wait(), 1)
        await runtime.async_unload()
        self.assertTrue(cancelled.is_set())
        self.assertFalse(runtime._asset_tasks)

    async def test_sound_select_uses_names_and_disambiguates_collisions(self):
        select_module, _, _ = _platform_modules()
        runtime = base._runtime(AUDIO_CAPABILITIES)
        labels = {"custom:one": "Doorbell", "custom:two": "Warning", "custom:three": "Warning"}
        runtime.sound_library = types.SimpleNamespace(options=lambda: list(labels), labels=lambda: labels)
        options = select_module._notification_sound_options(runtime)
        self.assertEqual(options["Doorbell"], "custom:one")
        self.assertEqual(len(options), 3)
        labels["custom:one"] = "Kitchen bell"
        self.assertEqual(select_module._notification_sound_options(runtime)["Kitchen bell"], "custom:one")

    async def test_configuration_superseded_during_asset_transfer_is_not_sent(self):
        runtime = base._runtime({**AUDIO_CAPABILITIES, "asset_storage": True, "live": ["sounds"]})
        class Library:
            async def ensure_for_tablet(self, _tablet, _profiles):
                runtime.configuration.edit_profile("home", {"brightness": 42}, runtime.configuration.revision)
        runtime.sound_library = Library()
        session, _connection, noise = await base._establish(runtime)
        await runtime._send_configuration(session)
        self.assertFalse(any(message.get("type") == "configuration" for message in noise.sent))
        self.assertEqual(runtime.pending_operations, {})

    async def test_session_replaced_during_asset_transfer_cannot_send_configuration(self):
        runtime = base._runtime({**AUDIO_CAPABILITIES, "asset_storage": True, "live": ["sounds"]})
        class Library:
            async def ensure_for_tablet(self, _tablet, _profiles):
                runtime._close_session(session.session_id)
        runtime.sound_library = Library()
        session, _connection, noise = await base._establish(runtime)
        with self.assertRaisesRegex(base.RuntimeError, "session changed"):
            await runtime._send_configuration(session)
        self.assertFalse(any(message.get("type") == "configuration" for message in noise.sent))

    async def test_nested_updates_are_serialized_and_preserve_profile_values(self):
        runtime = base._runtime(AUDIO_CAPABILITIES)
        original_revision = runtime.configuration.revision

        await asyncio.gather(
            runtime.async_set_notification_audio_field("t1", "info", "volume", 73),
            runtime.async_set_notification_audio_field("t1", "alarm", "interval_s", 9),
        )

        audio = runtime.configuration.snapshot("t1").settings["notification_audio"]
        self.assertEqual(audio["info"]["volume"], 73)
        self.assertEqual(audio["alarm"]["interval_s"], 9)
        self.assertEqual(audio["info"]["mode"], "mute")
        self.assertEqual(audio["success"]["sound"], "success")
        self.assertEqual(runtime.configuration.revision, original_revision + 2)
        self.assertEqual(
            runtime.configuration.tablets["t1"]["overrides"]["notification_audio"],
            {"info": {"volume": 73}, "alarm": {"interval_s": 9}},
        )
        self.assertEqual(runtime.applied, {})

    async def test_audio_override_requires_reported_audio_capability(self):
        runtime = base._runtime({"orientations": ["portrait"], "brightness": True})
        with self.assertRaisesRegex(base.RuntimeError, "does not support notification audio"):
            await runtime.async_set_notification_audio_field("t1", "info", "mode", "once")

    async def test_wire_omits_audio_for_older_firmware_and_ack_normalizes_defaults(self):
        runtime = base._runtime({"orientations": ["portrait"], "brightness": True})
        runtime.configuration.edit_profile(
            "home",
            {"notification_audio": {"info": {"mode": "once", "volume": 88}}},
            runtime.configuration.revision,
        )
        session, connection, noise = await base._establish(runtime)
        await runtime.async_send_initial_configuration(session)
        wire = noise.sent[-1]
        self.assertEqual(wire["type"], "configuration")
        self.assertNotIn("notification_audio", wire["settings"])
        operation_id = wire["operation_id"]
        self.assertEqual(runtime.pending_operations[operation_id].settings["notification_audio"]["info"]["volume"], 88)

        await base._receive(
            runtime,
            session,
            connection,
            noise,
            {
                "type": "applied",
                "operation_id": operation_id,
                "revision": wire["revision"],
                "settings": wire["settings"],
            },
        )

        self.assertEqual(
            runtime.applied["t1"]["settings"]["notification_audio"],
            base.model.DEFAULTS["notification_audio"],
        )

    async def test_audio_capable_ack_publishes_values_and_entities_are_not_optimistic(self):
        select_module, number_module, _sensor_module = _platform_modules()
        runtime = base._runtime(AUDIO_CAPABILITIES)
        runtime.configuration.edit_profile(
            "home",
            {"notification_audio": {"info": {"mode": "once", "volume": 66}}},
            runtime.configuration.revision,
        )
        selects = select_module.create_entities(runtime, "t1")
        numbers = number_module.create_entities(runtime, "t1")
        mode = next(entity for entity in selects if entity._attr_unique_id.endswith("info_mode"))
        volume = next(entity for entity in numbers if entity._attr_unique_id.endswith("info_volume"))
        self.assertEqual(sum(entity.__class__.__name__ == "NjorunNotificationAudioSelect" for entity in selects), 10)
        self.assertEqual(sum(entity.__class__.__name__ == "NjorunNotificationAudioNumber" for entity in numbers), 10)
        self.assertIsNone(mode.current_option)
        self.assertIsNone(volume.native_value)

        session, connection, noise = await base._establish(runtime)
        await runtime.async_send_initial_configuration(session)
        wire = noise.sent[-1]
        self.assertEqual(wire["settings"]["notification_audio"]["info"]["mode"], "once")
        operation_id = wire["operation_id"]
        await base._receive(
            runtime,
            session,
            connection,
            noise,
            {
                "type": "applied",
                "operation_id": operation_id,
                "revision": wire["revision"],
                "settings": wire["settings"],
            },
        )
        self.assertEqual(mode.current_option, "once")
        self.assertEqual(volume.native_value, 66.0)

        await mode.async_select_option("mute")
        await volume.async_set_native_value(70)
        self.assertEqual(mode.current_option, "once")
        self.assertEqual(volume.native_value, 66.0)
        self.assertEqual(mode.extra_state_attributes["source"], "tablet")
        desired = runtime.configuration.snapshot("t1").settings["notification_audio"]
        self.assertEqual(desired["info"]["mode"], "mute")
        self.assertEqual(desired["info"]["volume"], 70)

    async def test_audio_entities_are_gated_and_removed_when_capability_disappears(self):
        select_module, number_module, _sensor_module = _platform_modules()
        runtime = base._runtime({"orientations": ["portrait"], "brightness": True})
        self.assertFalse(
            any(
                entity.__class__.__name__.startswith("NjorunNotificationAudio")
                for entity in select_module.create_entities(runtime, "t1")
                + number_module.create_entities(runtime, "t1")
            )
        )

        capable = base._runtime(AUDIO_CAPABILITIES)
        entity = next(
            item
            for item in select_module.create_entities(capable, "t1")
            if item._attr_unique_id.endswith("info_mode")
        )
        entity.entity_id = "select.kitchen_notification_audio_info_mode"
        self.assertTrue(entity.supported_by(AUDIO_CAPABILITIES))
        without_audio = {key: value for key, value in AUDIO_CAPABILITIES.items() if key != "notification_audio"}
        self.assertFalse(entity.supported_by(without_audio))
        capable.configuration.tablets["t1"]["capabilities"] = without_audio
        capable.entities = {"t1": {entity}}
        registry = MagicMock()
        registry.async_get.return_value = object()
        entity_registry = types.ModuleType("homeassistant.helpers.entity_registry")
        entity_registry.async_get = lambda _hass: registry
        helpers = types.ModuleType("homeassistant.helpers")
        helpers.__path__ = []
        helpers.entity_registry = entity_registry
        capable.hass = types.SimpleNamespace()
        with patch.dict(
            sys.modules,
            {
                "homeassistant.helpers": helpers,
                "homeassistant.helpers.entity_registry": entity_registry,
            },
        ):
            capable._remove_unsupported_entities("t1")
        registry.async_remove.assert_called_once_with(entity.entity_id)


if __name__ == "__main__":
    unittest.main()
