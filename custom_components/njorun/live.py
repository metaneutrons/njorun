# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Live commands and telemetry of the management session (decision D6).

Pure checks without Home Assistant imports. See docs/protocols/002-ha-management.md.
"""

from __future__ import annotations

import re
import unicodedata
from typing import Any

COMMAND_TTL = 10
RESULT_TIMEOUT = 15
MAX_PENDING_COMMANDS = 4
MAX_TELEMETRY_BYTES = 512
MAX_FIRMWARE_VERSION_CHARS = 32
MAX_NOTIFICATION_ID_CHARS = 64
MAX_NOTIFICATION_TITLE_BYTES = 128
MAX_NOTIFICATION_MESSAGE_BYTES = 1024
MAX_NOTIFICATION_TIMEOUT_S = 86400
NOTIFICATION_SEVERITIES = ("info", "success", "warning", "error", "alarm")
COMMAND_REASONS = ("expired", "duplicate", "unsupported", "invalid", "failed")
RESET_REASONS = (
    "power_on",
    "software",
    "panic",
    "watchdog",
    "brownout",
    "deep_sleep",
    "external",
    "unknown",
)
_U32 = 4294967295
_NOTIFICATION_ID = re.compile(
    rf"[A-Za-z0-9_.:-]{{1,{MAX_NOTIFICATION_ID_CHARS}}}\Z", re.ASCII
)


def _is_int(value: Any) -> bool:
    return type(value) is int


def valid_backlight(value: Any, *, partial: bool = False) -> bool:
    """`{on, brightness}` with brightness 0 to 100; a command may omit the brightness."""
    if not isinstance(value, dict) or "on" not in value or type(value["on"]) is not bool:
        return False
    expected = {"on", "brightness"}
    if set(value) - expected or (not partial and set(value) != expected):
        return False
    if "brightness" in value:
        return _is_int(value["brightness"]) and 0 <= value["brightness"] <= 100
    return True


def valid_notification(value: Any) -> bool:
    """Validate the exact notification command value before it is encrypted."""
    if not isinstance(value, dict) or set(value) != {
        "id", "title", "message", "severity", "timeout_s"
    }:
        return False

    notification_id = value["id"]
    if not isinstance(notification_id, str) or _NOTIFICATION_ID.fullmatch(notification_id) is None:
        return False

    title = value["title"]
    if not isinstance(title, str) or not title.strip():
        return False
    try:
        title_size = len(title.encode("utf-8"))
    except UnicodeEncodeError:
        return False
    if title_size > MAX_NOTIFICATION_TITLE_BYTES or any(
        unicodedata.category(char) == "Cc" for char in title
    ):
        return False

    message = value["message"]
    if not isinstance(message, str) or not message.strip():
        return False
    try:
        message_size = len(message.encode("utf-8"))
    except UnicodeEncodeError:
        return False
    if message_size > MAX_NOTIFICATION_MESSAGE_BYTES or any(
        unicodedata.category(char) == "Cc" and char != "\n" for char in message
    ):
        return False

    severity = value["severity"]
    timeout_s = value["timeout_s"]
    if (
        not isinstance(severity, str)
        or severity not in NOTIFICATION_SEVERITIES
        or type(timeout_s) is not int
    ):
        return False
    if not 0 <= timeout_s <= MAX_NOTIFICATION_TIMEOUT_S:
        return False
    if severity in ("error", "alarm") and timeout_s != 0:
        return False
    return True


def valid_dismiss_notification(value: Any) -> bool:
    """Validate the exact value for dismissing one keyed notification."""
    return (
        isinstance(value, dict)
        and set(value) == {"id"}
        and isinstance(value["id"], str)
        and _NOTIFICATION_ID.fullmatch(value["id"]) is not None
    )


def valid_audio_telemetry(value: Any) -> bool:
    """Authoritative codec state reported only by audio-capable firmware."""
    if not isinstance(value, dict) or set(value) != {
        "input_enabled",
        "output_enabled",
        "output_muted",
        "output_volume",
        "input_gain_db",
        "activity",
    }:
        return False
    if any(
        type(value[key]) is not bool
        for key in ("input_enabled", "output_enabled", "output_muted")
    ):
        return False
    return (
        _is_int(value["output_volume"])
        and 0 <= value["output_volume"] <= 100
        and _is_int(value["input_gain_db"])
        and 0 <= value["input_gain_db"] <= 37
        and value["activity"] in {
            "idle",
            "media",
            "assist",
            "doorbell",
            "intercom",
            "emergency",
        }
    )


def valid_audio_command(value: Any) -> bool:
    """Strict control shape; URLs and raw samples never use management commands."""
    if not isinstance(value, dict) or not isinstance(value.get("operation"), str):
        return False
    operation = value["operation"]
    fields = {
        "set_output": ("enabled",),
        "set_volume": ("percent",),
        "set_muted": ("muted",),
        "set_input": ("enabled",),
        "set_input_gain": ("gain_db",),
        "doorbell": ("volume",),
        "emergency_start": ("volume",),
        "stop": (),
        "emergency_stop": (),
        "stream_start": ("host", "port", "key", "mode"),
        "stream_stop": (),
    }
    if operation not in fields or set(value) != {"operation", *fields[operation]}:
        return False
    if operation in {"set_output", "set_muted", "set_input"}:
        return type(value[fields[operation][0]]) is bool
    if operation == "set_volume":
        return _is_int(value["percent"]) and 0 <= value["percent"] <= 100
    if operation == "set_input_gain":
        return _is_int(value["gain_db"]) and 0 <= value["gain_db"] <= 37
    if operation in {"doorbell", "emergency_start"}:
        return _is_int(value["volume"]) and 1 <= value["volume"] <= 100
    if operation == "stream_start":
        host = value["host"]
        key = value["key"]
        return (
            isinstance(host, str)
            and 0 < len(host) <= 253
            and all(character.isascii() and (character.isalnum() or character in ".-:[]") for character in host)
            and _is_int(value["port"])
            and 1 <= value["port"] <= 65535
            and isinstance(key, str)
            and len(key) == 64
            and all(character in "0123456789abcdefABCDEF" for character in key)
            and value["mode"] in {"media", "announcement", "assist", "intercom"}
        )
    return True


def valid_video_command(value: Any) -> bool:
    """Only request-bound, ephemeral preview endpoints may reach the tablet."""
    if not isinstance(value, dict) or set(value) != {"request_id", "host", "port", "key"}:
        return False
    host, key = value["host"], value["key"]
    return (
        _is_int(value["request_id"]) and 1 <= value["request_id"] <= _U32
        and _is_int(value["port"]) and 1 <= value["port"] <= 65535
        and isinstance(host, str) and 0 < len(host) <= 253
        and all(c.isascii() and (c.isalnum() or c in ".-:[]") for c in host)
        and isinstance(key, str) and len(key) == 64
        and all(c in "0123456789abcdefABCDEF" for c in key)
    )


def parse_command_result(payload: Any) -> tuple[str, str | None] | None:
    """Return (command_id, reason) for a valid result, reason None for success."""
    if not isinstance(payload, dict) or set(payload) != {"type", "command_id", "ok", "reason"}:
        return None
    command_id, ok, reason = payload["command_id"], payload["ok"], payload["reason"]
    if payload["type"] != "command_result" or not isinstance(command_id, str):
        return None
    if not 0 < len(command_id.encode()) <= 128 or any(c < " " or c == "\x7f" for c in command_id):
        return None
    if ok is True and reason is None:
        return command_id, None
    if ok is False and reason in COMMAND_REASONS:
        return command_id, reason
    return None


def parse_telemetry(payload: Any) -> dict[str, Any] | None:
    """Return the telemetry fields of a valid message, else None."""
    expected = {
        "type",
        "firmware_version",
        "uptime_s",
        "rssi_dbm",
        "free_heap",
        "reset_reason",
        "backlight",
    }
    if not isinstance(payload, dict) or payload.get("type") != "telemetry":
        return None
    if set(payload) not in (expected, expected | {"audio"}):
        return None
    version = payload["firmware_version"]
    if (
        not isinstance(version, str)
        or not 0 < len(version) <= MAX_FIRMWARE_VERSION_CHARS
        or any(c < " " or c == "\x7f" for c in version)
    ):
        return None
    for key in ("uptime_s", "free_heap"):
        if not _is_int(payload[key]) or not 0 <= payload[key] <= _U32:
            return None
    rssi = payload["rssi_dbm"]
    if rssi is not None and not (_is_int(rssi) and -127 <= rssi <= 0):
        return None
    if (
        payload["reset_reason"] not in RESET_REASONS
        or not valid_backlight(payload["backlight"])
        or ("audio" in payload and not valid_audio_telemetry(payload["audio"]))
    ):
        return None
    result = {key: payload[key] for key in set(payload) - {"type"}}
    result["backlight"] = dict(payload["backlight"])
    if "audio" in result:
        result["audio"] = dict(result["audio"])
    return result
