# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Native HA switches for boolean Njörun settings."""

from __future__ import annotations

from typing import Any

from homeassistant.components.switch import SwitchEntity
from homeassistant.config_entries import ConfigEntry
from homeassistant.const import EntityCategory
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers.entity_platform import AddEntitiesCallback

from .const import DOMAIN
from .entity import NjorunSettingEntity, NjorunTabletEntity
from .runtime import NjorunRuntime, RuntimeError

_SETTING_KEYS = ("increased_contrast", "reduced_motion", "camera_motion_enabled")


def _supported(key: str, capabilities: dict[str, Any]) -> bool:
    return key != "camera_motion_enabled" or capabilities.get("camera_motion") is True


async def async_setup_entry(
    hass: HomeAssistant,
    entry: ConfigEntry,
    async_add_entities: AddEntitiesCallback,
) -> None:
    """Expose a native switch for each boolean preference on every tablet."""
    runtime: NjorunRuntime = hass.data[DOMAIN]["entries"][entry.entry_id]
    runtime.register_platform("switch", async_add_entities)


def create_entities(runtime: NjorunRuntime, tablet_id: str) -> list[SwitchEntity]:
    """Build stable switch entities for the tablet's boolean settings."""
    capabilities = runtime.configuration.tablets[tablet_id]["capabilities"]
    entities: list[SwitchEntity] = [
        NjorunSettingSwitch(runtime, tablet_id, key)
        for key in _SETTING_KEYS
        if _supported(key, capabilities)
    ]
    if capabilities.get("audio", {}).get("input_channels", 0) > 0:
        entities.append(NjorunMicrophoneSwitch(runtime, tablet_id))
    return entities


class NjorunSettingSwitch(NjorunSettingEntity, SwitchEntity):
    """A switch whose state follows the tablet's last acknowledged setting."""

    _attr_entity_category = EntityCategory.CONFIG

    def __init__(self, runtime: NjorunRuntime, tablet_id: str, key: str) -> None:
        self.runtime = runtime
        self.tablet_id = tablet_id
        self.key = key
        self._attr_unique_id = f"{tablet_id}_{key}"
        self._attr_translation_key = key

    def supported_by(self, capabilities: dict[str, Any]) -> bool:
        return _supported(self.key, capabilities)

    @property
    def is_on(self) -> bool | None:
        record = self.runtime.applied.get(self.tablet_id)
        if record is None:
            return None
        value = record["settings"].get(self.key)
        return value if type(value) is bool else None

    async def async_turn_on(self, **kwargs: object) -> None:
        """Persist the desired value; wait for the tablet ACK before publishing it."""
        await self.runtime.async_set_setting(self.tablet_id, self.key, True)

    async def async_turn_off(self, **kwargs: object) -> None:
        """Persist the desired value; wait for the tablet ACK before publishing it."""
        await self.runtime.async_set_setting(self.tablet_id, self.key, False)


class NjorunMicrophoneSwitch(NjorunTabletEntity, SwitchEntity):
    """Explicit microphone privacy control backed by codec state."""

    _attr_entity_category = EntityCategory.CONFIG
    _attr_translation_key = "microphone"

    def __init__(self, runtime: NjorunRuntime, tablet_id: str) -> None:
        self.runtime = runtime
        self.tablet_id = tablet_id
        self._attr_unique_id = f"{tablet_id}_microphone"

    def supported_by(self, capabilities: dict[str, Any]) -> bool:
        return capabilities.get("audio", {}).get("input_channels", 0) > 0

    def _audio(self) -> dict[str, Any] | None:
        telemetry = self.runtime.telemetry(self.tablet_id)
        return telemetry.get("audio") if telemetry else None

    @property
    def available(self) -> bool:
        return self.runtime.live_part_offered(self.tablet_id, "audio") and self._audio() is not None

    @property
    def is_on(self) -> bool | None:
        audio = self._audio()
        return None if audio is None else audio["input_enabled"]

    async def async_turn_on(self, **kwargs: object) -> None:
        await self._send(True)

    async def async_turn_off(self, **kwargs: object) -> None:
        await self._send(False)

    async def _send(self, enabled: bool) -> None:
        try:
            await self.runtime.async_send_command(
                self.tablet_id,
                "audio",
                {"operation": "set_input", "enabled": enabled},
            )
        except RuntimeError as err:
            raise HomeAssistantError(str(err)) from err
