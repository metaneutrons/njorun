# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Native HA number entities for bounded Njörun settings."""

from __future__ import annotations

import math

from typing import Any

from homeassistant.components.number import NumberEntity
from homeassistant.config_entries import ConfigEntry
from homeassistant.const import EntityCategory
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers.entity_platform import AddEntitiesCallback

from .const import DOMAIN
from .entity import NjorunSettingEntity, NjorunTabletEntity
from .model import RANGES
from .runtime import NjorunRuntime, RuntimeError

_SETTING_KEYS = (
    "brightness",
    "idle_brightness",
    "idle_timeout",
    "ui_scale",
    "camera_motion_sensitivity",
)
_UNITS = {"ui_scale": "%", "camera_motion_sensitivity": "%"}


def _supported(key: str, capabilities: dict[str, Any]) -> bool:
    if key in {"brightness", "idle_brightness"}:
        return capabilities["brightness"]
    if key == "camera_motion_sensitivity":
        return capabilities.get("camera_motion") is True
    return True


async def async_setup_entry(
    hass: HomeAssistant,
    entry: ConfigEntry,
    async_add_entities: AddEntitiesCallback,
) -> None:
    """Expose native bounded number entities on capable tablets."""
    runtime: NjorunRuntime = hass.data[DOMAIN]["entries"][entry.entry_id]
    runtime.register_platform("number", async_add_entities)


def create_entities(runtime: NjorunRuntime, tablet_id: str) -> list[NumberEntity]:
    """Build stable number entities, omitting brightness controls if unsupported."""
    capabilities = runtime.configuration.tablets[tablet_id]["capabilities"]
    entities: list[NumberEntity] = [
        NjorunSettingNumber(runtime, tablet_id, key)
        for key in _SETTING_KEYS
        if _supported(key, capabilities)
    ]
    if capabilities.get("audio", {}).get("input_channels", 0) > 0:
        entities.append(NjorunMicrophoneGainNumber(runtime, tablet_id))
    return entities


class NjorunSettingNumber(NjorunSettingEntity, NumberEntity):
    """A number entity whose state is the last persisted device ACK."""

    _attr_entity_category = EntityCategory.CONFIG

    def __init__(self, runtime: NjorunRuntime, tablet_id: str, key: str) -> None:
        self.runtime = runtime
        self.tablet_id = tablet_id
        self.key = key
        self._attr_unique_id = f"{tablet_id}_{key}"
        self._attr_translation_key = key
        low, high = RANGES[key]
        self._attr_native_min_value = low
        self._attr_native_max_value = high
        self._attr_native_step = 1
        self._attr_native_unit_of_measurement = _UNITS.get(key)

    def supported_by(self, capabilities: dict[str, Any]) -> bool:
        return _supported(self.key, capabilities)

    @property
    def native_value(self) -> float | None:
        record = self.runtime.applied.get(self.tablet_id)
        if record is None:
            return None
        value = record["settings"].get(self.key)
        return float(value) if type(value) is int else None

    async def async_set_native_value(self, value: float) -> None:
        """Persist a desired integer override; wait for the device ACK to publish."""
        if not isinstance(value, (int, float)) or not math.isfinite(value):
            raise ValueError("Invalid Njörun number")
        integer = int(value)
        if integer != value:
            raise ValueError("Njörun setting requires an integer")
        await self.runtime.async_set_setting(self.tablet_id, self.key, integer)


class NjorunMicrophoneGainNumber(NjorunTabletEntity, NumberEntity):
    """Live analog gain of the D1001 microphone codec."""

    _attr_entity_category = EntityCategory.CONFIG
    _attr_translation_key = "microphone_gain"
    _attr_native_min_value = 0
    _attr_native_max_value = 37
    _attr_native_step = 1
    _attr_native_unit_of_measurement = "dB"

    def __init__(self, runtime: NjorunRuntime, tablet_id: str) -> None:
        self.runtime = runtime
        self.tablet_id = tablet_id
        self._attr_unique_id = f"{tablet_id}_microphone_gain"

    def supported_by(self, capabilities: dict[str, Any]) -> bool:
        return capabilities.get("audio", {}).get("input_channels", 0) > 0

    def _audio(self) -> dict[str, Any] | None:
        telemetry = self.runtime.telemetry(self.tablet_id)
        return telemetry.get("audio") if telemetry else None

    @property
    def available(self) -> bool:
        return self.runtime.live_part_offered(self.tablet_id, "audio") and self._audio() is not None

    @property
    def native_value(self) -> float | None:
        audio = self._audio()
        return None if audio is None else float(audio["input_gain_db"])

    async def async_set_native_value(self, value: float) -> None:
        if not isinstance(value, (int, float)) or not math.isfinite(value) or int(value) != value:
            raise HomeAssistantError("Microphone gain must be an integer")
        gain = int(value)
        if not 0 <= gain <= 37:
            raise HomeAssistantError("Microphone gain must be between 0 and 37 dB")
        try:
            await self.runtime.async_send_command(
                self.tablet_id,
                "audio",
                {"operation": "set_input_gain", "gain_db": gain},
            )
        except RuntimeError as err:
            raise HomeAssistantError(str(err)) from err
