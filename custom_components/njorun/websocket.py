# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: Apache-2.0

"""Versioned authenticated Home Assistant WebSocket commands."""

from __future__ import annotations

import logging
from typing import Any

import probatio

from homeassistant.components import websocket_api
from homeassistant.core import HomeAssistant

from .const import (
    DOMAIN,
    PROTOCOL_VERSION,
    WS_ANNOUNCE,
    WS_CONFIGURE,
    WS_ENROLL,
    WS_INSTALL,
    WS_INSTALL_STATUS,
    WS_INTERCOM_START,
    WS_INTERCOM_STATUS,
    WS_INTERCOM_STOP,
    WS_LIST,
    WS_SESSION_FRAME,
    WS_SESSION_HANDSHAKE,
    WS_SESSION_START,
    WS_SESSION_SUBSCRIBE,
    WS_VIDEO_START,
    WS_VIDEO_STOP,
    WS_VIDEO_SUPPORT,
)
from .runtime import NjorunRuntime, RuntimeError


def async_register_commands(hass: HomeAssistant) -> None:
    """Register each integration-wide command once during component setup."""
    for handler in (
        websocket_list,
        websocket_configure,
        websocket_enroll,
        websocket_announce,
        websocket_session_start,
        websocket_session_handshake,
        websocket_session_subscribe,
        websocket_session_frame,
        websocket_install,
        websocket_install_status,
        websocket_intercom_start,
        websocket_intercom_stop,
        websocket_intercom_status,
        websocket_video_support,
        websocket_video_start,
        websocket_video_stop,
    ):
        websocket_api.async_register_command(hass, handler)


@websocket_api.websocket_command({probatio.Required("type"): WS_LIST})
@websocket_api.require_admin
def websocket_list(
    hass: HomeAssistant, connection: websocket_api.ActiveConnection, msg: dict[str, Any]
) -> None:
    """List profiles and logical tablets without trust or session data."""
    try:
        runtime = _runtime(hass)
    except RuntimeError as err:
        connection.send_error(msg["id"], websocket_api.ERR_HOME_ASSISTANT_ERROR, str(err))
        return
    connection.send_result(msg["id"], runtime.configuration.dump())


@websocket_api.websocket_command(
    {
        probatio.Required("type"): WS_CONFIGURE,
        probatio.Required("operation"): str,
        probatio.Required("expected_revision"): int,
        probatio.Optional("profile_id"): str,
        probatio.Optional("tablet_id"): str,
        probatio.Optional("name"): str,
        probatio.Optional("settings"): dict,
        probatio.Optional("patch"): dict,
        probatio.Optional("overrides"): dict,
        probatio.Optional("clear_overrides"): bool,
        probatio.Optional("url"): str,
    }
)
@websocket_api.require_admin
@websocket_api.async_response
async def websocket_configure(
    hass: HomeAssistant, connection: websocket_api.ActiveConnection, msg: dict[str, Any]
) -> None:
    """Apply an administrator-authorized configuration mutation."""
    try:
        runtime = _runtime(hass)
    except RuntimeError as err:
        connection.send_error(msg["id"], websocket_api.ERR_HOME_ASSISTANT_ERROR, str(err))
        return
    args = {key: value for key, value in msg.items() if key not in {"id", "type", "expected_revision"}}
    try:
        revision = await runtime.async_configure(
            args, expected_revision=msg["expected_revision"]
        )
    except (RuntimeError, ValueError) as err:
        connection.send_error(msg["id"], websocket_api.ERR_INVALID_FORMAT, str(err))
        return
    connection.send_result(msg["id"], {"revision": revision})


@websocket_api.websocket_command(
    {
        probatio.Required("type"): WS_ENROLL,
        probatio.Required("tablet_id"): str,
        probatio.Required("name"): str,
        probatio.Required("profile_id"): str,
        probatio.Required("tablet_public_key"): str,
        probatio.Required("capabilities"): dict,
        probatio.Required("expected_revision"): int,
    }
)
@websocket_api.require_admin
@websocket_api.async_response
async def websocket_enroll(
    hass: HomeAssistant, connection: websocket_api.ActiveConnection, msg: dict[str, Any]
) -> None:
    """Approve a pending binding; the tablet must still prove its private key."""
    try:
        result = await _runtime(hass).async_enroll(
            tablet_id=msg["tablet_id"],
            name=msg["name"],
            profile_id=msg["profile_id"],
            tablet_public_key=msg["tablet_public_key"],
            capabilities=msg["capabilities"],
            expected_revision=msg["expected_revision"],
        )
    except (RuntimeError, ValueError) as err:
        connection.send_error(msg["id"], websocket_api.ERR_INVALID_FORMAT, str(err))
        return
    connection.send_result(msg["id"], result)


@websocket_api.websocket_command(
    {
        probatio.Required("type"): WS_ANNOUNCE,
        probatio.Required("protocol"): int,
        probatio.Required("tablet_id"): str,
        probatio.Required("name"): str,
        probatio.Required("tablet_public_key"): str,
        probatio.Required("capabilities"): dict,
    }
)
def websocket_announce(
    hass: HomeAssistant, connection: websocket_api.ActiveConnection, msg: dict[str, Any]
) -> None:
    """Let a signed-in tablet ask for pairing; an administrator approves it in the UI."""
    if type(msg["protocol"]) is not int or msg["protocol"] != PROTOCOL_VERSION:
        connection.send_error(msg["id"], websocket_api.ERR_INVALID_FORMAT, "Unsupported protocol")
        return
    try:
        result = _runtime(hass).async_announce(
            connection,
            tablet_id=msg["tablet_id"],
            name=msg["name"],
            tablet_public_key=msg["tablet_public_key"],
            capabilities=msg["capabilities"],
        )
    except RuntimeError as err:
        connection.send_error(msg["id"], websocket_api.ERR_INVALID_FORMAT, str(err))
        return
    connection.send_result(msg["id"], result)


@websocket_api.websocket_command(
    {
        probatio.Required("type"): WS_SESSION_START,
        probatio.Required("protocol"): int,
        probatio.Required("binding_id"): str,
    }
)
def websocket_session_start(
    hass: HomeAssistant, connection: websocket_api.ActiveConnection, msg: dict[str, Any]
) -> None:
    """Start an authenticated session; later commands also require Noise proof."""
    if type(msg["protocol"]) is not int or msg["protocol"] != PROTOCOL_VERSION:
        connection.send_error(msg["id"], websocket_api.ERR_INVALID_FORMAT, "Unsupported protocol")
        return
    try:
        result = _runtime(hass).async_start_session(connection, msg["binding_id"])
    except RuntimeError as err:
        connection.send_error(msg["id"], websocket_api.ERR_UNAUTHORIZED, str(err))
        return
    connection.send_result(msg["id"], result)


@websocket_api.websocket_command(
    {
        probatio.Required("type"): WS_SESSION_HANDSHAKE,
        probatio.Required("session_id"): str,
        probatio.Required("frame"): str,
    }
)
def websocket_session_handshake(
    hass: HomeAssistant, connection: websocket_api.ActiveConnection, msg: dict[str, Any]
) -> None:
    """Complete the responder flight only after the stored tablet pin matches."""
    try:
        frame = _runtime(hass).async_handshake(
            connection, msg["session_id"], msg["frame"]
        )
    except RuntimeError as err:
        connection.send_error(msg["id"], websocket_api.ERR_UNAUTHORIZED, str(err))
        return
    connection.send_result(msg["id"], {"frame": frame})


@websocket_api.websocket_command(
    {
        probatio.Required("type"): WS_SESSION_SUBSCRIBE,
        probatio.Required("session_id"): str,
        probatio.Required("frame"): str,
    }
)
@websocket_api.async_response
async def websocket_session_subscribe(
    hass: HomeAssistant, connection: websocket_api.ActiveConnection, msg: dict[str, Any]
) -> None:
    """Confirm the Noise peer, activate pending trust and start config events."""
    try:
        runtime = _runtime(hass)
        session = await runtime.async_confirm_and_subscribe(
            connection,
            msg["session_id"],
            msg["frame"],
            msg["id"],
        )
    except (RuntimeError, ValueError) as err:
        connection.send_error(msg["id"], websocket_api.ERR_UNAUTHORIZED, str(err))
        return
    # `live` lists the live parts of decision D6 that the tablet reported and HA implements.
    # `ota` is true when the tablet reported the install capability of decision D7, `network`
    # when it reported interfaces for the network messages of plan 006.
    connection.send_result(
        msg["id"],
        {
            "session_id": session.session_id,
            "live": list(session.offered),
            "ota": session.ota,
            "network": session.network,
            # This integration understands `rejected`, the answer to a configuration the tablet
            # did not apply (plan 006, O4).
            "refusals": True,
        },
    )
    try:
        await runtime.async_send_initial_configuration(session)
    except RuntimeError as err:
        # The request already succeeded and HA has installed the subscription.
        # Sending another response with the same id would violate WS semantics.
        _LOGGER.warning("Could not send initial Njörun configuration: %s", err)


@websocket_api.websocket_command(
    {
        probatio.Required("type"): WS_SESSION_FRAME,
        probatio.Required("session_id"): str,
        probatio.Required("frame"): str,
    }
)
@websocket_api.async_response
async def websocket_session_frame(
    hass: HomeAssistant, connection: websocket_api.ActiveConnection, msg: dict[str, Any]
) -> None:
    """Consume one encrypted applied-state acknowledgement."""
    try:
        await _runtime(hass).async_receive_ack(
            connection, msg["session_id"], msg["frame"]
        )
    except (RuntimeError, ValueError) as err:
        connection.send_error(msg["id"], websocket_api.ERR_INVALID_FORMAT, str(err))
        return
    connection.send_result(msg["id"], {"accepted": True})


@websocket_api.websocket_command(
    {
        probatio.Required("type"): WS_INSTALL,
        probatio.Required("tablet_id"): str,
        probatio.Required("version"): str,
        probatio.Required("channel"): str,
        probatio.Required("size"): int,
        probatio.Required("sha256"): str,
        probatio.Required("url"): str,
        probatio.Required("token"): str,
        probatio.Optional("downgrade"): bool,
    }
)
@websocket_api.require_admin
@websocket_api.async_response
async def websocket_install(
    hass: HomeAssistant, connection: websocket_api.ActiveConnection, msg: dict[str, Any]
) -> None:
    """Send one install (decision D7) and wait for the tablet's answer.

    Low-level and administrator-only: the caller supplies the download URL and token. The update
    entity (item 6) uses the runtime directly.
    """
    try:
        install_id = await _runtime(hass).async_send_install(
            msg["tablet_id"],
            **{key: msg[key] for key in ("version", "channel", "size", "sha256", "url", "token")},
            downgrade=msg.get("downgrade", False),
        )
    except (RuntimeError, ValueError) as err:
        connection.send_error(msg["id"], websocket_api.ERR_INVALID_FORMAT, str(err))
        return
    connection.send_result(msg["id"], {"install_id": install_id})


@websocket_api.websocket_command(
    {probatio.Required("type"): WS_INSTALL_STATUS, probatio.Required("tablet_id"): str}
)
@websocket_api.require_admin
def websocket_install_status(
    hass: HomeAssistant, connection: websocket_api.ActiveConnection, msg: dict[str, Any]
) -> None:
    """The latest install of a tablet (decision D7), without its token or URL."""
    try:
        status = _runtime(hass).install_status(msg["tablet_id"])
    except RuntimeError as err:
        connection.send_error(msg["id"], websocket_api.ERR_HOME_ASSISTANT_ERROR, str(err))
        return
    connection.send_result(msg["id"], {"install": status})


@websocket_api.websocket_command(
    {
        probatio.Required("type"): WS_INTERCOM_START,
        probatio.Required("tablet_id"): str,
    }
)
@websocket_api.async_response
async def websocket_intercom_start(
    hass: HomeAssistant, connection: websocket_api.ActiveConnection, msg: dict[str, Any]
) -> None:
    """Start the explicitly configured camera talkback for this tablet."""
    try:
        runtime = _runtime(hass)
        _require_tablet_access(runtime, connection, msg["tablet_id"])
        if runtime.intercom is None:
            raise RuntimeError("Door intercom is unavailable")
        result = runtime.intercom.request_start(msg["tablet_id"])
    except (RuntimeError, ValueError) as err:
        connection.send_error(msg["id"], websocket_api.ERR_UNAUTHORIZED, str(err))
        return
    except Exception as err:
        connection.send_error(
            msg["id"], websocket_api.ERR_HOME_ASSISTANT_ERROR, str(err)
        )
        return
    connection.send_result(msg["id"], result)


@websocket_api.websocket_command(
    {
        probatio.Required("type"): WS_INTERCOM_STOP,
        probatio.Required("tablet_id"): str,
    }
)
@websocket_api.async_response
async def websocket_intercom_stop(
    hass: HomeAssistant, connection: websocket_api.ActiveConnection, msg: dict[str, Any]
) -> None:
    """Stop this tablet's talkback session without affecting another tablet."""
    try:
        runtime = _runtime(hass)
        _require_tablet_access(runtime, connection, msg["tablet_id"])
        if runtime.intercom is not None:
            result = runtime.intercom.request_stop(msg["tablet_id"])
        else:
            result = {"state": "idle", "camera_entity_id": "", "error": ""}
    except (RuntimeError, ValueError) as err:
        connection.send_error(msg["id"], websocket_api.ERR_UNAUTHORIZED, str(err))
        return
    connection.send_result(msg["id"], result)


@websocket_api.websocket_command(
    {
        probatio.Required("type"): WS_INTERCOM_STATUS,
        probatio.Required("tablet_id"): str,
    }
)
def websocket_intercom_status(
    hass: HomeAssistant, connection: websocket_api.ActiveConnection, msg: dict[str, Any]
) -> None:
    """Return bounded call state; media and signaling remain private."""
    try:
        runtime = _runtime(hass)
        _require_tablet_access(runtime, connection, msg["tablet_id"])
        result = (
            runtime.intercom.status(msg["tablet_id"])
            if runtime.intercom is not None
            else {"state": "idle", "camera_entity_id": "", "error": ""}
        )
    except (RuntimeError, ValueError) as err:
        connection.send_error(msg["id"], websocket_api.ERR_UNAUTHORIZED, str(err))
        return
    connection.send_result(msg["id"], result)


@websocket_api.websocket_command({probatio.Required("type"): WS_VIDEO_SUPPORT})
def websocket_video_support(
    hass: HomeAssistant, connection: websocket_api.ActiveConnection, msg: dict[str, Any]
) -> None:
    """Let new firmware negotiate video without advertising it to older integrations."""
    try:
        supported = _runtime(hass).video is not None
    except RuntimeError:
        supported = False
    connection.send_result(msg["id"], {"supported": supported})


@websocket_api.websocket_command(
    {
        probatio.Required("type"): WS_VIDEO_START,
        probatio.Required("tablet_id"): str,
        probatio.Required("request_id"): int,
        probatio.Required("camera"): str,
        probatio.Required("talkback"): bool,
    }
)
def websocket_video_start(
    hass: HomeAssistant, connection: websocket_api.ActiveConnection, msg: dict[str, Any]
) -> None:
    """Authorize one camera and queue the encrypted preview without blocking the socket."""
    from homeassistant.auth.permissions.const import POLICY_READ  # noqa: PLC0415
    from homeassistant.components.camera.helper import get_camera_from_entity_id  # noqa: PLC0415

    try:
        runtime = _runtime(hass)
        tablet, entity_id = msg["tablet_id"], msg["camera"]
        _require_tablet_access(runtime, connection, tablet)
        if not entity_id.startswith("camera.") or not connection.user.permissions.check_entity(
            entity_id, POLICY_READ
        ):
            raise RuntimeError("Camera access denied")
        request_id = msg["request_id"]
        if type(request_id) is not int or not 1 <= request_id <= 0xFFFFFFFF:
            raise RuntimeError("Invalid preview request")
        if msg["talkback"] and runtime.configuration.snapshot(tablet).settings[
            "intercom_camera"
        ] != entity_id:
            raise RuntimeError("This is not the tablet's intercom camera")
        camera = get_camera_from_entity_id(hass, entity_id)
        if runtime.video is None:
            raise RuntimeError("Camera video is unavailable")
        runtime.video.start(tablet, request_id, camera, msg["talkback"])
    except Exception:
        # Provider exceptions may include the camera's access credentials.
        connection.send_error(
            msg["id"], websocket_api.ERR_HOME_ASSISTANT_ERROR, "Could not start camera preview"
        )
        return
    connection.send_result(msg["id"], {"accepted": True})


@websocket_api.websocket_command(
    {
        probatio.Required("type"): WS_VIDEO_STOP,
        probatio.Required("tablet_id"): str,
        probatio.Required("request_id"): int,
    }
)
def websocket_video_stop(
    hass: HomeAssistant, connection: websocket_api.ActiveConnection, msg: dict[str, Any]
) -> None:
    """Release this tablet's exact preview; a stale stop cannot close a newer view."""
    try:
        runtime = _runtime(hass)
        _require_tablet_access(runtime, connection, msg["tablet_id"])
        if runtime.video is not None:
            runtime.video.stop(msg["tablet_id"], msg["request_id"])
    except RuntimeError:
        connection.send_error(msg["id"], websocket_api.ERR_UNAUTHORIZED, "Tablet access denied")
        return
    connection.send_result(msg["id"], {})


def _require_tablet_access(
    runtime: NjorunRuntime,
    connection: websocket_api.ActiveConnection,
    tablet_id: str,
) -> None:
    """Allow the tablet's own HA user and administrators, never another normal user."""
    user = getattr(connection, "user", None)
    if user is None:
        raise RuntimeError("Authenticated Home Assistant session required")
    if getattr(user, "is_admin", False):
        return
    allowed = any(
        binding.get("tablet_id") == tablet_id
        and binding.get("user_id") == getattr(user, "id", None)
        and binding.get("status") == "active"
        for binding in runtime.bindings.values()
    )
    if not allowed:
        raise RuntimeError("This Home Assistant user does not own the tablet")


def _runtime(hass: HomeAssistant) -> NjorunRuntime:
    """Resolve the single loaded Njörun entry without exposing its stored trust."""
    entries = hass.data.get(DOMAIN, {}).get("entries", {})
    if len(entries) != 1:
        raise RuntimeError("Njörun is not configured")
    return next(iter(entries.values()))
_LOGGER = logging.getLogger(__name__)
