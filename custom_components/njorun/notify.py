# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Notification actions for tablets that negotiate the live notifications part."""

from __future__ import annotations

import uuid
from typing import Any

from homeassistant.components.notify import NotifyEntity, NotifyEntityFeature
from homeassistant.config_entries import ConfigEntry
from homeassistant.core import HomeAssistant, ServiceCall
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers.entity_platform import AddEntitiesCallback

from .const import DOMAIN
from .entity import NjorunTabletEntity
from .live import NOTIFICATION_SEVERITIES
from .runtime import NjorunRuntime, RuntimeError

NOTIFY_ACTION = "notify"
DISMISS_ACTION = "dismiss_notification"
STANDARD_NOTIFY_TIMEOUT_S = 60


async def async_setup_entry(
    hass: HomeAssistant,
    entry: ConfigEntry,
    async_add_entities: AddEntitiesCallback,
) -> None:
    """Expose a notify entity when a tablet reports notification support."""
    runtime: NjorunRuntime = hass.data[DOMAIN]["entries"][entry.entry_id]
    runtime.register_platform("notify", async_add_entities)


def create_entities(runtime: NjorunRuntime, tablet_id: str) -> list[NotifyEntity]:
    """Build the notify entity for a tablet that reports notification support."""
    live = runtime.configuration.tablets[tablet_id]["capabilities"].get("live", ())
    return [NjorunNotificationEntity(runtime, tablet_id)] if "notifications" in live else []


async def async_register_actions(hass: HomeAssistant) -> None:
    """Register entity-targeted automation actions once for the HA process."""
    import probatio
    from homeassistant.components.notify import DOMAIN as NOTIFY_DOMAIN
    from homeassistant.helpers.service import async_register_platform_entity_service

    if not hass.services.has_service(DOMAIN, NOTIFY_ACTION):
        async_register_platform_entity_service(
            hass,
            DOMAIN,
            NOTIFY_ACTION,
            entity_domain=NOTIFY_DOMAIN,
            schema={
                probatio.Required("id"): str,
                probatio.Required("title"): str,
                probatio.Required("message"): str,
                probatio.Required("severity"): str,
                probatio.Required("timeout_s"): int,
            },
            func=_async_notify_action,
        )
    if not hass.services.has_service(DOMAIN, DISMISS_ACTION):
        async_register_platform_entity_service(
            hass,
            DOMAIN,
            DISMISS_ACTION,
            entity_domain=NOTIFY_DOMAIN,
            schema={probatio.Required("id"): str},
            func=_async_dismiss_action,
        )


async def _async_notify_action(entity: Any, call: ServiceCall) -> None:
    """Send the custom notification action to its targeted Njörun entity."""
    if not isinstance(entity, NjorunNotificationEntity):
        raise HomeAssistantError("The target is not a Njörun notification entity")
    await entity.async_notify(
        notification_id=call.data["id"],
        title=call.data["title"],
        message=call.data["message"],
        severity=call.data["severity"],
        timeout_s=call.data["timeout_s"],
    )


async def _async_dismiss_action(entity: Any, call: ServiceCall) -> None:
    """Dismiss one keyed notification on its targeted Njörun entity."""
    if not isinstance(entity, NjorunNotificationEntity):
        raise HomeAssistantError("The target is not a Njörun notification entity")
    await entity.async_dismiss_notification(call.data["id"])


class NjorunNotificationEntity(NjorunTabletEntity, NotifyEntity):
    """A tablet notify target; offline commands fail immediately and are never queued."""

    _attr_translation_key = "notifications"
    _attr_supported_features = NotifyEntityFeature.TITLE

    def __init__(self, runtime: NjorunRuntime, tablet_id: str) -> None:
        self.runtime = runtime
        self.tablet_id = tablet_id
        self._attr_unique_id = f"{tablet_id}_notifications"

    def supported_by(self, capabilities: dict[str, Any]) -> bool:
        return "notifications" in capabilities.get("live", ())

    @property
    def available(self) -> bool:
        # Keep the target actionable while offline so the command reports the connection error
        # through the action result instead of silently dropping it as an unavailable entity.
        return self.tablet_id in self.runtime.configuration.tablets

    async def async_send_message(self, message: str, title: str | None = None) -> None:
        """Support the standard notify.send_message action with a short info notification."""
        await self.async_notify(
            notification_id=uuid.uuid4().hex,
            title=title if title is not None else "Njörun",
            message=message,
            severity="info",
            timeout_s=STANDARD_NOTIFY_TIMEOUT_S,
        )

    async def async_notify(
        self,
        *,
        notification_id: str,
        title: str,
        message: str,
        severity: str,
        timeout_s: int,
    ) -> None:
        """Send one notification and await the tablet's command result."""
        value = {
            "id": notification_id,
            "title": title,
            "message": message,
            "severity": severity,
            "timeout_s": timeout_s,
        }
        if severity not in NOTIFICATION_SEVERITIES:
            raise HomeAssistantError("Unsupported notification severity")
        try:
            await self.runtime.async_send_command(self.tablet_id, NOTIFY_ACTION, value)
        except RuntimeError as err:
            raise HomeAssistantError(str(err)) from err

    async def async_dismiss_notification(self, notification_id: str) -> None:
        """Dismiss the notification identified by its stable key on the tablet."""
        try:
            await self.runtime.async_send_command(
                self.tablet_id,
                DISMISS_ACTION,
                {"id": notification_id},
            )
        except RuntimeError as err:
            raise HomeAssistantError(str(err)) from err
