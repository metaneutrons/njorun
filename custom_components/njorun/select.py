# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Native HA select entities for finite Njörun settings and the tablet's profile."""

from __future__ import annotations

from collections import Counter

from homeassistant.components.select import SelectEntity
from homeassistant.config_entries import ConfigEntry
from homeassistant.const import EntityCategory
from homeassistant.core import HomeAssistant
from homeassistant.helpers.entity_platform import AddEntitiesCallback

from .const import DOMAIN
from .entity import NjorunSettingEntity, NjorunTabletEntity
from .model import (
    CHOICES,
    NOTIFICATION_AUDIO_MODES,
    NOTIFICATION_AUDIO_SEVERITIES,
    NOTIFICATION_AUDIO_SOUNDS,
    valid_notification_sound,
)
from .runtime import NjorunRuntime

_SETTING_KEYS = (
    "orientation",
    "theme",
    "light_color_scheme",
    "dark_color_scheme",
    "language",
    "screensaver",
    "home_view",
    "details",
    "update_policy",
    "update_channel",
)


async def async_setup_entry(
    hass: HomeAssistant,
    entry: ConfigEntry,
    async_add_entities: AddEntitiesCallback,
) -> None:
    """Expose one native select for each finite preference on each tablet."""
    runtime: NjorunRuntime = hass.data[DOMAIN]["entries"][entry.entry_id]
    runtime.register_platform("select", async_add_entities)


def create_entities(runtime: NjorunRuntime, tablet_id: str) -> list[SelectEntity]:
    """Build stable select entities for a logical tablet."""
    capabilities = runtime.configuration.tablets[tablet_id]["capabilities"]
    entities: list[SelectEntity] = [
        NjorunSettingSelect(runtime, tablet_id, key)
        for key in _SETTING_KEYS
        if key in runtime.configuration.tablets[tablet_id]["overrides"]
        or key in runtime.configuration.snapshot(tablet_id).settings
    ]
    if capabilities.get("notification_audio") is True:
        entities.extend(
            NjorunNotificationAudioSelect(runtime, tablet_id, severity, field)
            for severity in NOTIFICATION_AUDIO_SEVERITIES
            for field in ("mode", "sound")
        )
    entities.append(NjorunProfileSelect(runtime, tablet_id))
    return entities


def profile_labels(runtime: NjorunRuntime) -> dict[str, str]:
    """Profile ID to the name shown in HA; a name used twice gets its ID appended."""
    names = {
        profile_id: record["name"]
        for profile_id, record in runtime.configuration.profiles.items()
    }
    counts = Counter(names.values())
    return {
        profile_id: name if counts[name] == 1 else f"{name} ({profile_id})"
        for profile_id, name in names.items()
    }


class NjorunSettingSelect(NjorunSettingEntity, SelectEntity):
    """A select whose state follows durable device-reported values only."""

    _attr_entity_category = EntityCategory.CONFIG

    def __init__(self, runtime: NjorunRuntime, tablet_id: str, key: str) -> None:
        self.runtime = runtime
        self.tablet_id = tablet_id
        self.key = key
        self._attr_unique_id = f"{tablet_id}_{key}"
        self._attr_translation_key = key

    @property
    def options(self) -> list[str]:
        choices = list(CHOICES[self.key])
        if self.key == "orientation":
            # Only the rotations this tablet reported as qualified.
            tablet = self.runtime.configuration.tablets.get(self.tablet_id, {})
            supported = tablet.get("capabilities", {}).get("orientations")
            if supported:
                choices = [choice for choice in choices if choice in supported]
        return choices

    @property
    def current_option(self) -> str | None:
        record = self.runtime.applied.get(self.tablet_id)
        if record is None:
            return None
        value = record["settings"].get(self.key)
        return value if isinstance(value, str) else None

    async def async_select_option(self, option: str) -> None:
        """Persist a desired override and dispatch it without optimistic state."""
        if option not in CHOICES[self.key]:
            raise ValueError("Unsupported Njörun select option")
        await self.runtime.async_set_setting(self.tablet_id, self.key, option)


class NjorunProfileSelect(NjorunTabletEntity, SelectEntity):
    """The profile a tablet follows; choosing another keeps the tablet's own settings."""

    _attr_entity_category = EntityCategory.CONFIG
    _attr_translation_key = "profile"

    def __init__(self, runtime: NjorunRuntime, tablet_id: str) -> None:
        self.runtime = runtime
        self.tablet_id = tablet_id
        self._attr_unique_id = f"{tablet_id}_profile"

    @property
    def options(self) -> list[str]:
        return list(profile_labels(self.runtime).values())

    @property
    def current_option(self) -> str | None:
        tablet = self.runtime.configuration.tablets.get(self.tablet_id)
        if tablet is None:
            return None
        return profile_labels(self.runtime).get(tablet["profile_id"])

    @property
    def available(self) -> bool:
        # An assignment is configuration kept in Home Assistant, not device state.
        return self.tablet_id in self.runtime.configuration.tablets

    async def async_select_option(self, option: str) -> None:
        for profile_id, label in profile_labels(self.runtime).items():
            if label == option:
                await self.runtime.async_set_profile(self.tablet_id, profile_id)
                return
        raise ValueError("Unknown Njörun profile")


class NjorunNotificationAudioSelect(NjorunSettingEntity, SelectEntity):
    """A per-severity audio preference whose state follows the last device ACK."""

    _attr_entity_category = EntityCategory.CONFIG

    def __init__(
        self, runtime: NjorunRuntime, tablet_id: str, severity: str, field: str
    ) -> None:
        self.runtime = runtime
        self.tablet_id = tablet_id
        self.severity = severity
        self.key = "notification_audio"
        self.field = field
        self._attr_unique_id = f"{tablet_id}_notification_audio_{severity}_{field}"
        self._attr_translation_key = f"notification_audio_{severity}_{field}"

    @property
    def options(self) -> list[str]:
        if self.field == "mode":
            return list(NOTIFICATION_AUDIO_MODES)
        custom = _notification_sound_options(self.runtime)
        return [*NOTIFICATION_AUDIO_SOUNDS, *custom]

    @property
    def current_option(self) -> str | None:
        record = self.runtime.applied.get(self.tablet_id)
        if record is None:
            return None
        value = (
            record["settings"]
            .get("notification_audio", {})
            .get(self.severity, {})
            .get(self.field)
        )
        if not isinstance(value, str):
            return None
        if value in NOTIFICATION_AUDIO_SOUNDS:
            return value
        return next(
            (
                label
                for label, sound_id in _notification_sound_options(self.runtime).items()
                if sound_id == value
            ),
            value,
        )

    @property
    def extra_state_attributes(self) -> dict[str, str]:
        tablet = self.runtime.configuration.tablets.get(self.tablet_id)
        if tablet is None:
            return {}
        audio = tablet["overrides"].get("notification_audio", {})
        severity_override = audio.get(self.severity, {}) if isinstance(audio, dict) else {}
        return {
            "source": "tablet" if self.field in severity_override else "profile"
        }

    def supported_by(self, capabilities: dict[str, object]) -> bool:
        return capabilities.get("notification_audio") is True

    async def async_select_option(self, option: str) -> None:
        if option not in self.options:
            raise ValueError("Unsupported Njörun notification audio option")
        value = option
        if self.field == "sound":
            value = _notification_sound_options(self.runtime).get(option, option)
            if not valid_notification_sound(value):
                raise ValueError("Unsupported Njörun notification sound")
        await self.runtime.async_set_notification_audio_field(
            self.tablet_id, self.severity, self.field, value
        )


def _notification_sound_options(runtime: NjorunRuntime) -> dict[str, str]:
    """Display custom sounds by label while retaining the protocol ID as stored state."""
    library = getattr(runtime, "sound_library", None)
    if library is None:
        return {}
    labels = library.labels()
    options: dict[str, str] = {}
    for sound_id in library.options():
        if not isinstance(sound_id, str) or sound_id in NOTIFICATION_AUDIO_SOUNDS:
            continue
        raw_id = sound_id.removeprefix("custom:")
        stored_id = f"custom:{raw_id}"
        label = labels.get(raw_id, labels.get(sound_id, raw_id))
        duplicate = sum(value == label for value in labels.values()) > 1
        display = f"{label} · {raw_id[:8]}" if duplicate or label in NOTIFICATION_AUDIO_SOUNDS else label
        if display in options:
            display = f"{label} · {raw_id}"
        options[display] = stored_id
    return options
