# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Supplemental local emergency signal exposed through Home Assistant's siren domain."""

from __future__ import annotations

from typing import Any

from homeassistant.components.siren import (
    ATTR_TONE,
    ATTR_VOLUME_LEVEL,
    SirenEntity,
    SirenEntityFeature,
)
from homeassistant.config_entries import ConfigEntry
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers.entity_platform import AddEntitiesCallback

from .const import DOMAIN
from .entity import NjorunTabletEntity
from .runtime import NjorunRuntime, RuntimeError


async def async_setup_entry(
    hass: HomeAssistant,
    entry: ConfigEntry,
    async_add_entities: AddEntitiesCallback,
) -> None:
    """Expose the emergency signal on capable tablets."""
    runtime: NjorunRuntime = hass.data[DOMAIN]["entries"][entry.entry_id]
    runtime.register_platform("siren", async_add_entities)


def create_entities(runtime: NjorunRuntime, tablet_id: str) -> list[SirenEntity]:
    """Create a siren only when the firmware advertises its local emergency signal."""
    audio = runtime.configuration.tablets[tablet_id]["capabilities"].get("audio", {})
    return [NjorunEmergencySiren(runtime, tablet_id)] if "emergency" in audio.get("signals", ()) else []


class NjorunEmergencySiren(NjorunTabletEntity, SirenEntity):
    """Looping supplemental alarm that stops only after an explicit turn-off."""

    _attr_translation_key = "emergency"
    _attr_supported_features = (
        SirenEntityFeature.TURN_ON
        | SirenEntityFeature.TURN_OFF
        | SirenEntityFeature.TONES
        | SirenEntityFeature.VOLUME_SET
    )
    _attr_available_tones = {"fire": "Fire alarm"}

    def __init__(self, runtime: NjorunRuntime, tablet_id: str) -> None:
        self.runtime = runtime
        self.tablet_id = tablet_id
        self._attr_unique_id = f"{tablet_id}_emergency_siren"

    def supported_by(self, capabilities: dict[str, Any]) -> bool:
        return "emergency" in capabilities.get("audio", {}).get("signals", ())

    def _audio(self) -> dict[str, Any] | None:
        telemetry = self.runtime.telemetry(self.tablet_id)
        return telemetry.get("audio") if telemetry else None

    @property
    def available(self) -> bool:
        return self.runtime.live_part_offered(self.tablet_id, "audio") and self._audio() is not None

    @property
    def is_on(self) -> bool | None:
        audio = self._audio()
        return None if audio is None else audio["activity"] == "emergency"

    async def async_turn_on(self, **kwargs: Any) -> None:
        tone = kwargs.get(ATTR_TONE, "fire")
        if tone != "fire":
            raise HomeAssistantError("Only the fire alarm signal is available")
        volume = kwargs.get(ATTR_VOLUME_LEVEL, 1.0)
        if not isinstance(volume, (int, float)) or not 0 < volume <= 1:
            raise HomeAssistantError("Alarm volume must be greater than 0 and at most 1")
        await self._send({"operation": "emergency_start", "volume": round(volume * 100)})

    async def async_turn_off(self, **kwargs: Any) -> None:
        await self._send({"operation": "emergency_stop"})

    async def _send(self, value: dict[str, Any]) -> None:
        try:
            await self.runtime.async_send_command(self.tablet_id, "audio", value)
        except RuntimeError as err:
            raise HomeAssistantError(str(err)) from err
