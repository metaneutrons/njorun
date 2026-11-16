# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Diagnostic sensors fed by a tablet's live telemetry (decision D6)."""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass
from typing import Any

from homeassistant.components.sensor import (
    SensorDeviceClass,
    SensorEntity,
    SensorEntityDescription,
    SensorStateClass,
)
from homeassistant.config_entries import ConfigEntry
from homeassistant.const import (
    SIGNAL_STRENGTH_DECIBELS_MILLIWATT,
    EntityCategory,
    UnitOfInformation,
    UnitOfTime,
)
from homeassistant.core import HomeAssistant
from homeassistant.helpers.entity_platform import AddEntitiesCallback

from .const import DOMAIN
from .entity import NjorunTabletEntity
from .live import RESET_REASONS
from .network import describe_network
from .runtime import NjorunRuntime


@dataclass(frozen=True, kw_only=True)
class NjorunSensorDescription(SensorEntityDescription):
    """A sensor that reads one telemetry field."""

    field: str
    convert: Callable[[Any], Any] = lambda value: value


SENSORS = (
    NjorunSensorDescription(
        key="firmware_version",
        field="firmware_version",
        translation_key="firmware_version",
        entity_category=EntityCategory.DIAGNOSTIC,
    ),
    NjorunSensorDescription(
        key="uptime",
        field="uptime_s",
        translation_key="uptime",
        device_class=SensorDeviceClass.DURATION,
        native_unit_of_measurement=UnitOfTime.SECONDS,
        entity_category=EntityCategory.DIAGNOSTIC,
    ),
    NjorunSensorDescription(
        key="wifi_signal",
        field="rssi_dbm",
        translation_key="wifi_signal",
        device_class=SensorDeviceClass.SIGNAL_STRENGTH,
        native_unit_of_measurement=SIGNAL_STRENGTH_DECIBELS_MILLIWATT,
        state_class=SensorStateClass.MEASUREMENT,
        entity_category=EntityCategory.DIAGNOSTIC,
    ),
    NjorunSensorDescription(
        key="free_heap",
        field="free_heap",
        translation_key="free_heap",
        device_class=SensorDeviceClass.DATA_SIZE,
        native_unit_of_measurement=UnitOfInformation.BYTES,
        suggested_unit_of_measurement=UnitOfInformation.KILOBYTES,
        state_class=SensorStateClass.MEASUREMENT,
        entity_category=EntityCategory.DIAGNOSTIC,
    ),
    NjorunSensorDescription(
        key="reset_reason",
        field="reset_reason",
        translation_key="reset_reason",
        device_class=SensorDeviceClass.ENUM,
        options=list(RESET_REASONS),
        entity_category=EntityCategory.DIAGNOSTIC,
    ),
)


async def async_setup_entry(
    hass: HomeAssistant,
    entry: ConfigEntry,
    async_add_entities: AddEntitiesCallback,
) -> None:
    """Expose the diagnostic sensors on tablets that report telemetry."""
    runtime: NjorunRuntime = hass.data[DOMAIN]["entries"][entry.entry_id]
    runtime.register_platform("sensor", async_add_entities)


def create_entities(runtime: NjorunRuntime, tablet_id: str) -> list[SensorEntity]:
    """Build the telemetry sensors for a tablet that reports the live part."""
    capabilities = runtime.configuration.tablets[tablet_id]["capabilities"]
    entities: list[SensorEntity] = []
    if "telemetry" in capabilities.get("live", ()):
        entities.extend(
            NjorunTelemetrySensor(runtime, tablet_id, description) for description in SENSORS
        )
    if "network" in capabilities:
        entities.append(NjorunNetworkSensor(runtime, tablet_id))
    if capabilities.get("asset_storage") is True:
        entities.extend(
            NjorunAssetStorageSensor(runtime, tablet_id, key)
            for key in ("asset_free_bytes", "asset_used_bytes", "audio_free_seconds")
        )
    return entities


class NjorunTelemetrySensor(NjorunTabletEntity, SensorEntity):
    """One telemetry field; unavailable while no live session reports it."""

    entity_description: NjorunSensorDescription

    def __init__(
        self, runtime: NjorunRuntime, tablet_id: str, description: NjorunSensorDescription
    ) -> None:
        self.runtime = runtime
        self.tablet_id = tablet_id
        self.entity_description = description
        self._attr_unique_id = f"{tablet_id}_{description.key}"

    def supported_by(self, capabilities: dict[str, Any]) -> bool:
        return "telemetry" in capabilities.get("live", ())

    @property
    def available(self) -> bool:
        return self.runtime.telemetry(self.tablet_id) is not None

    @property
    def native_value(self) -> Any:
        telemetry = self.runtime.telemetry(self.tablet_id)
        if telemetry is None:
            return None
        return self.entity_description.convert(telemetry[self.entity_description.field])


NETWORK_STATES = ["not_set", "waiting", "pending", "applied", "reverted"]


class NjorunNetworkSensor(NjorunTabletEntity, SensorEntity):
    """Where the network settings HA sent stand (plan 006): applied, or reverted with a reason.

    The attributes hold no secret. A reverted result also opens a repair issue.
    """

    _attr_translation_key = "network_settings"
    _attr_device_class = SensorDeviceClass.ENUM
    _attr_options = NETWORK_STATES
    _attr_entity_category = EntityCategory.DIAGNOSTIC

    def __init__(self, runtime: NjorunRuntime, tablet_id: str) -> None:
        self.runtime = runtime
        self.tablet_id = tablet_id
        self._attr_unique_id = f"{tablet_id}_network_settings"

    def supported_by(self, capabilities: dict[str, Any]) -> bool:
        return "network" in capabilities

    @property
    def native_value(self) -> str:
        return describe_network(self.runtime.network_status(self.tablet_id))[0]

    @property
    def extra_state_attributes(self) -> dict[str, Any]:
        return describe_network(self.runtime.network_status(self.tablet_id))[1]


class NjorunAssetStorageSensor(NjorunTabletEntity, SensorEntity):
    """Storage capacity and remaining sound time from the current authenticated session."""

    _FIELDS = {
        "asset_free_bytes": ("free_bytes", False),
        "asset_used_bytes": ("used_bytes", False),
        "audio_free_seconds": ("upload_free_bytes", True),
    }

    def __init__(self, runtime: NjorunRuntime, tablet_id: str, key: str) -> None:
        self.runtime = runtime
        self.tablet_id = tablet_id
        self._key = key
        self._field, self._audio_seconds = self._FIELDS[key]
        self._attr_unique_id = f"{tablet_id}_{key}"
        self._attr_translation_key = key
        self._attr_entity_category = EntityCategory.DIAGNOSTIC
        self._attr_state_class = SensorStateClass.MEASUREMENT
        if self._audio_seconds:
            self._attr_device_class = SensorDeviceClass.DURATION
            self._attr_native_unit_of_measurement = UnitOfTime.SECONDS
        else:
            self._attr_device_class = SensorDeviceClass.DATA_SIZE
            self._attr_native_unit_of_measurement = UnitOfInformation.BYTES

    def supported_by(self, capabilities: dict[str, Any]) -> bool:
        return capabilities.get("asset_storage") is True

    @property
    def available(self) -> bool:
        return self.runtime.asset_status(self.tablet_id) is not None

    @property
    def native_value(self) -> int | None:
        status = self.runtime.asset_status(self.tablet_id)
        if status is None:
            return None
        value = status[self._field]
        if self._audio_seconds:
            return value // status["pcm_bytes_per_second"]
        return value
