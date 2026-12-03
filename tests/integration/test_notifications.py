"""Notification command validation and Home Assistant action handling."""

from __future__ import annotations

import asyncio
import importlib.util
from pathlib import Path
import sys
import types
import unittest
from unittest.mock import patch

import test_live as base

ROOT = Path(__file__).resolve().parents[2]
INTEGRATION = ROOT / "custom_components" / "njorun"
live = base.live
model = base.model
RuntimeError = base.RuntimeError

NOTIFICATION_CAPABILITIES = {
    **base.LIVE_CAPABILITIES,
    "live": [*base.LIVE_CAPABILITIES["live"], "notifications"],
}
VALID_NOTIFICATION = {
    "id": "welcome.home:1-test",
    "title": "Grüße",
    "message": "Willkommen\nzu Hause",
    "severity": "info",
    "timeout_s": 60,
}


class _NotifyEntity:
    """Minimal base to import the platform without installing Home Assistant in unit tests."""


class _ServiceCall:
    pass


class _HomeAssistantError(Exception):
    pass


class _ServiceRegistry:
    def __init__(self):
        self.registered = set()

    def has_service(self, domain, service):
        return (domain, service) in self.registered


notify_component = types.ModuleType("homeassistant.components.notify")
notify_component.NotifyEntity = _NotifyEntity
notify_component.NotifyEntityFeature = types.SimpleNamespace(TITLE=1)
notify_component.DOMAIN = "notify"
components = types.ModuleType("homeassistant.components")
components.__path__ = []
core = types.ModuleType("homeassistant.core")
core.HomeAssistant = type("HomeAssistant", (), {})
core.ServiceCall = _ServiceCall
exceptions = types.ModuleType("homeassistant.exceptions")
exceptions.HomeAssistantError = _HomeAssistantError
helpers = types.ModuleType("homeassistant.helpers")
helpers.__path__ = []
entity_platform = types.ModuleType("homeassistant.helpers.entity_platform")
entity_platform.AddEntitiesCallback = object
ha_stubs = {
    **base.stub_modules,
    f"{base.PACKAGE_NAME}.runtime": base.runtime_module,
    "homeassistant.components": components,
    "homeassistant.components.notify": notify_component,
    "homeassistant.core": core,
    "homeassistant.exceptions": exceptions,
    "homeassistant.helpers": helpers,
    "homeassistant.helpers.entity_platform": entity_platform,
}

notify_spec = importlib.util.spec_from_file_location(
    f"{base.PACKAGE_NAME}.notify", INTEGRATION / "notify.py"
)
notify_platform = importlib.util.module_from_spec(notify_spec)
with patch.dict(sys.modules, ha_stubs):
    sys.modules[notify_spec.name] = notify_platform
    notify_spec.loader.exec_module(notify_platform)


class NotificationValidationTests(unittest.TestCase):
    def test_valid_notification_and_dismiss_values(self):
        self.assertTrue(live.valid_notification(VALID_NOTIFICATION))
        self.assertTrue(live.valid_dismiss_notification({"id": VALID_NOTIFICATION["id"]}))
        for severity in live.NOTIFICATION_SEVERITIES:
            item = {**VALID_NOTIFICATION, "severity": severity}
            if severity in {"error", "alarm"}:
                item["timeout_s"] = 0
            self.assertTrue(live.valid_notification(item), severity)

    def test_notification_rejects_wrong_shape_and_identifiers(self):
        for invalid in (
            None,
            [],
            {**VALID_NOTIFICATION, "unexpected": 1},
            {key: value for key, value in VALID_NOTIFICATION.items() if key != "message"},
        ):
            self.assertFalse(live.valid_notification(invalid), invalid)
        for notification_id in ("", "a" * 65, "has space", "slash/name", "ä-id", "tab\tid"):
            self.assertFalse(
                live.valid_notification({**VALID_NOTIFICATION, "id": notification_id}),
                notification_id,
            )
        for invalid in ({}, {"id": "valid", "extra": True}, {"id": "bad/id"}, None):
            self.assertFalse(live.valid_dismiss_notification(invalid), invalid)

    def test_notification_text_limits_and_control_characters(self):
        for title in ("", " \t ", "x" * 129, "line\nbreak", "bad\x7f", "bad\x85", "\ud800"):
            self.assertFalse(
                live.valid_notification({**VALID_NOTIFICATION, "title": title}), title
            )
        self.assertTrue(live.valid_notification({**VALID_NOTIFICATION, "title": "é" * 64}))
        self.assertFalse(live.valid_notification({**VALID_NOTIFICATION, "title": "é" * 65}))

        for message in ("", " \n ", "x" * 1025, "bad\rline", "bad\ttab", "bad\x01", "bad\x85", "\ud800"):
            self.assertFalse(
                live.valid_notification({**VALID_NOTIFICATION, "message": message}), message
            )
        self.assertTrue(live.valid_notification({**VALID_NOTIFICATION, "message": "é" * 512}))
        self.assertFalse(live.valid_notification({**VALID_NOTIFICATION, "message": "é" * 513}))
        self.assertTrue(live.valid_notification({**VALID_NOTIFICATION, "message": "first\nsecond"}))

    def test_severity_timeout_and_boolean_rules(self):
        for timeout_s in (True, False, -1, 86401, 1.0, "0"):
            self.assertFalse(
                live.valid_notification({**VALID_NOTIFICATION, "timeout_s": timeout_s}),
                timeout_s,
            )
        for timeout_s in (0, 86400):
            self.assertTrue(
                live.valid_notification({**VALID_NOTIFICATION, "timeout_s": timeout_s})
            )
        for severity in ("debug", "ALARM", None, 1, []):
            self.assertFalse(
                live.valid_notification({**VALID_NOTIFICATION, "severity": severity}),
                severity,
            )
        for severity in ("error", "alarm"):
            self.assertFalse(
                live.valid_notification({**VALID_NOTIFICATION, "severity": severity})
            )
            self.assertTrue(
                live.valid_notification(
                    {**VALID_NOTIFICATION, "severity": severity, "timeout_s": 0}
                )
            )

    def test_notification_part_is_known_to_capability_validation(self):
        self.assertIn("notifications", model.LIVE_PARTS)
        capabilities = {**base.LIVE_CAPABILITIES, "live": ["notifications"]}
        self.assertEqual(model.validate_capabilities(capabilities), capabilities)


class NotificationRuntimeTests(unittest.IsolatedAsyncioTestCase):
    async def test_notify_command_uses_live_part_and_resolves_result(self):
        runtime = base._runtime(NOTIFICATION_CAPABILITIES)
        session, connection, noise = await base._establish(runtime)
        self.assertIn("notifications", session.offered)
        original_encrypt = noise.encrypt
        noise.plaintext = None

        def record_encrypt(plaintext):
            noise.plaintext = plaintext
            return original_encrypt(plaintext)

        noise.encrypt = record_encrypt
        send = asyncio.create_task(runtime.async_send_command("t1", "notify", VALID_NOTIFICATION))
        await asyncio.sleep(0)
        command = noise.sent[-1]
        self.assertEqual((command["name"], command["value"]), ("notify", VALID_NOTIFICATION))
        self.assertIn("Grüße".encode(), noise.plaintext)
        self.assertLessEqual(len(noise.plaintext), 4096)
        self.assertEqual(connection.events[-1][0], 5)
        await base._receive(
            runtime,
            session,
            connection,
            noise,
            {"type": "command_result", "command_id": command["command_id"], "ok": True, "reason": None},
        )
        await send

    async def test_dismiss_command_and_tablet_refusal_propagate(self):
        runtime = base._runtime(NOTIFICATION_CAPABILITIES)
        session, connection, noise = await base._establish(runtime)
        dismiss = asyncio.create_task(
            runtime.async_send_command("t1", "dismiss_notification", {"id": "alert-1"})
        )
        await asyncio.sleep(0)
        command = noise.sent[-1]
        self.assertEqual((command["name"], command["value"]), ("dismiss_notification", {"id": "alert-1"}))
        await base._receive(
            runtime,
            session,
            connection,
            noise,
            {
                "type": "command_result",
                "command_id": command["command_id"],
                "ok": False,
                "reason": "failed",
            },
        )
        with self.assertRaisesRegex(RuntimeError, "failed"):
            await dismiss

    async def test_unsupported_offline_and_oversize_commands_fail_without_queueing(self):
        unsupported = base._runtime(base.LIVE_CAPABILITIES)
        await base._establish(unsupported)
        with self.assertRaisesRegex(RuntimeError, "does not support"):
            await unsupported.async_send_command("t1", "notify", VALID_NOTIFICATION)
        self.assertEqual(unsupported.sessions[next(iter(unsupported.sessions))].pending_commands, {})

        offline = base._runtime(NOTIFICATION_CAPABILITIES)
        with self.assertRaisesRegex(RuntimeError, "not connected"):
            await offline.async_send_command("t1", "notify", VALID_NOTIFICATION)
        self.assertEqual(offline.sessions, {})

        runtime = base._runtime(NOTIFICATION_CAPABILITIES)
        session, _, noise = await base._establish(runtime)
        with patch.object(base.runtime_module, "MAX_PLAINTEXT_BYTES", 80):
            with self.assertRaisesRegex(RuntimeError, "transport size limit"):
                await runtime.async_send_command("t1", "notify", VALID_NOTIFICATION)
        self.assertEqual(noise.sent, [])
        self.assertEqual(session.pending_commands, {})


class NotificationEntityActionTests(unittest.IsolatedAsyncioTestCase):
    async def test_notify_entity_capability_and_standard_notify_defaults(self):
        runtime = base._runtime(NOTIFICATION_CAPABILITIES)
        entities = notify_platform.create_entities(runtime, "t1")
        self.assertEqual(len(entities), 1)
        entity = entities[0]
        self.assertTrue(entity.supported_by(NOTIFICATION_CAPABILITIES))
        self.assertTrue(entity.available)
        self.assertEqual(
            notify_platform.create_entities(base._runtime(base.LIVE_CAPABILITIES), "t1"), []
        )

        session, connection, noise = await base._establish(runtime)
        send = asyncio.create_task(entity.async_send_message("A standard message"))
        await asyncio.sleep(0)
        command = noise.sent[-1]
        notification = command["value"]
        self.assertEqual(command["name"], "notify")
        self.assertRegex(notification["id"], r"^[A-Fa-f0-9]{32}$")
        self.assertEqual(notification["title"], "Njörun")
        self.assertEqual(notification["severity"], "info")
        self.assertEqual(notification["timeout_s"], 60)
        await base._receive(
            runtime,
            session,
            connection,
            noise,
            {"type": "command_result", "command_id": command["command_id"], "ok": True, "reason": None},
        )
        await send

    async def test_capability_removal_removes_the_notify_entity(self):
        runtime = base._runtime(NOTIFICATION_CAPABILITIES)
        entity = notify_platform.NjorunNotificationEntity(runtime, "t1")
        entity.entity_id = "notify.kitchen_notifications"
        runtime.entities["t1"] = {entity}
        runtime.configuration.tablets["t1"]["capabilities"] = base.LIVE_CAPABILITIES

        removed = []
        registry = types.SimpleNamespace(
            async_get=lambda _entity_id: object(),
            async_remove=removed.append,
        )
        entity_registry = types.ModuleType("homeassistant.helpers.entity_registry")
        entity_registry.async_get = lambda _hass: registry
        with patch.dict(
            sys.modules,
            {**ha_stubs, "homeassistant.helpers.entity_registry": entity_registry},
        ):
            runtime._remove_unsupported_entities("t1")

        self.assertEqual(removed, ["notify.kitchen_notifications"])

    async def test_registered_entity_actions_call_notify_and_dismiss_handlers(self):
        registrations = []
        service_module = types.ModuleType("homeassistant.helpers.service")

        def register(hass, service_domain, service_name, **kwargs):
            registrations.append((service_domain, service_name, kwargs))
            hass.services.registered.add((service_domain, service_name))

        service_module.async_register_platform_entity_service = register
        probatio_module = types.ModuleType("probatio")
        probatio_module.Required = lambda key: key
        hass = types.SimpleNamespace(services=_ServiceRegistry())
        stubs = {
            **ha_stubs,
            "homeassistant.helpers.service": service_module,
            "probatio": probatio_module,
        }
        with patch.dict(sys.modules, stubs):
            await notify_platform.async_register_actions(hass)
            await notify_platform.async_register_actions(hass)
        self.assertEqual(len(registrations), 2)
        by_name = {name: args for _, name, args in registrations}
        self.assertEqual(set(by_name), {"notify", "dismiss_notification"})
        for args in by_name.values():
            self.assertEqual(args["entity_domain"], "notify")
        self.assertEqual(
            set(by_name["notify"]["schema"]),
            {"id", "title", "message", "severity", "timeout_s"},
        )

        runtime = base._runtime(NOTIFICATION_CAPABILITIES)
        session, connection, noise = await base._establish(runtime)
        entity = notify_platform.NjorunNotificationEntity(runtime, "t1")
        notify_call = types.SimpleNamespace(data=VALID_NOTIFICATION)
        send = asyncio.create_task(by_name["notify"]["func"](entity, notify_call))
        await asyncio.sleep(0)
        command = noise.sent[-1]
        self.assertEqual(command["value"], VALID_NOTIFICATION)
        await base._receive(
            runtime,
            session,
            connection,
            noise,
            {"type": "command_result", "command_id": command["command_id"], "ok": True, "reason": None},
        )
        await send

        dismiss_call = types.SimpleNamespace(data={"id": VALID_NOTIFICATION["id"]})
        dismiss = asyncio.create_task(
            by_name["dismiss_notification"]["func"](entity, dismiss_call)
        )
        await asyncio.sleep(0)
        command = noise.sent[-1]
        self.assertEqual((command["name"], command["value"]), ("dismiss_notification", dismiss_call.data))
        await base._receive(
            runtime,
            session,
            connection,
            noise,
            {"type": "command_result", "command_id": command["command_id"], "ok": True, "reason": None},
        )
        await dismiss

    async def test_offline_entity_action_raises_instead_of_succeeding_silently(self):
        runtime = base._runtime(NOTIFICATION_CAPABILITIES)
        entity = notify_platform.NjorunNotificationEntity(runtime, "t1")
        self.assertTrue(entity.available)
        with self.assertRaisesRegex(_HomeAssistantError, "not connected"):
            await entity.async_notify(
                notification_id=VALID_NOTIFICATION["id"],
                title=VALID_NOTIFICATION["title"],
                message=VALID_NOTIFICATION["message"],
                severity=VALID_NOTIFICATION["severity"],
                timeout_s=VALID_NOTIFICATION["timeout_s"],
            )
        self.assertEqual(runtime.sessions, {})
