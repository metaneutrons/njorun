# D1001 setup persistence

The D1001 firmware keeps its setup across restarts, so a power cycle returns to
the dashboard without the commissioning screens.

## What is stored

Everything lives in the `njorun` namespace of the 64 KiB `nvs` partition
(`partitions.d1001.csv`, offset `0x9000`). It is **plaintext**.

| Key | Content |
| --- | --- |
| `wifi_ssid`, `wifi_pass` | The network that last connected successfully. Written only after a successful connect, so a wrong password is never saved. |
| `wifi_ip` | The fixed IPv4 setup of that network as JSON (`mode`, `address`, `prefix`, `gateway`, `dns`), written with it. Empty or absent means DHCP. A value that does not parse or validate is ignored with a warning, so a damaged setup cannot keep the tablet off the network (plan 006). |
| `eth_ip` | The fixed IPv4 setup of the wired interface as JSON, like `wifi_ip`. Empty or absent means DHCP. Used only by a build with the wired port (plan 006 slice 5). |
| `net_rev` | The newest network revision from Home Assistant that the tablet finished, applied or reverted, as a decimal number. A message with an older revision is refused (plan 006). |
| `net_pending` | The `network_result` that still has to reach Home Assistant, as JSON (`operation_id`, `revision`, `result` and `proof` or `reason`). It is written as `reverted` before new values are tried and replaced by the outcome, so a reset during a trial still ends with a report. Cleared once Home Assistant has it (plan 006). |
| `ha_url` | Home Assistant base URL used for sign-in. |
| `ha_client` | The OAuth `client_id` of that sign-in (`http://<tablet-ip>:<port>/client`). Home Assistant binds a refresh token to it, so it must be reused unchanged. |
| `ha_refresh` | The long-lived refresh token. Access tokens are never stored. |
| `lang` | `en` or `de`. |
| `tablet_id` | The tablet's management ID, `njorun-` followed by 32 random hex digits. Not a secret; Home Assistant uses it to recognize the tablet. |
| `tablet_key` | The tablet's static X25519 private key for the management link to the Njörun integration, as 64 hex digits. It never leaves the tablet. |
| `mgmt_binding`, `mgmt_ha_key` | The binding ID the Njörun integration issued when an administrator approved this tablet, and the integration's public key for that binding, which the tablet pins. Cleared when HA no longer knows the binding; the tablet then waits for approval again. |

| `settings` | The settings Home Assistant last sent and the tablet applied, as JSON with their revision (at most about 3 KB). Written before the tablet acknowledges them; if it cannot be written, the settings are not acknowledged. |
| `log_sink` | The remote logging sink Home Assistant last sent: empty for off, else a Loki URL. Kept so logging works from the first seconds after a restart, before Home Assistant answers. Never sent back to Home Assistant. |
| `orient`, `theme`, `daylight` | The orientation and theme in effect, and the sun state Home Assistant last reported. Once the tablet is paired, `lang`, `orient` and `theme` are rewritten from the applied settings, so they hold at boot before Home Assistant answers. |

Live state is never stored: a backlight command from Home Assistant (decision D6) lasts until
the next applied configuration or restart, after which the display shows the stored `brightness`.
Commands and telemetry are not kept and not repeated after a reconnect.

Applied settings: the tablet enacts language, theme, its curated light/dark colour scheme,
orientation (portrait, landscape and
both upside down), brightness, the interface size (`ui_scale`, 75 to 200 percent), the idle timeout with the screensaver (display off or
clock, dimmed to the idle brightness; the first touch only wakes the screen), the home
view (rooms, favorites, mixed), favorites, room and entity order, exclusions and the
details view. A change to rooms, order or exclusions makes the tablet reload from Home
Assistant once. The update settings (policy, time, channel) are stored and acknowledged;
the update mechanism that uses them belongs to M3. The stored settings drive all of this
at start, so the tablet looks and behaves as configured before Home Assistant answers.
Once the tablet is paired the panel no longer offers language, orientation, theme or
colour-scheme editing. Home Assistant exposes independent light/dark selects for
`njorun`, `graphite`, `warm`, `orange` and `porcelain`, plus increased contrast and reduced
motion. Panel-specific device/room names and room icons are persisted in the same
settings record. Legacy paired schemes migrate to both choices; the old high-contrast
scheme becomes Njörun with increased contrast. No HA entity is renamed.

The interface size is one factor for the whole dashboard. The panel keeps its pixels; the
logical screen is the panel divided by the factor, so everything is drawn larger or smaller and
the layout follows the room that is left: fewer tile columns (a tile is at least 300 logical
pixels wide, at most three columns), more pages. Touches are divided by the factor. The setup
screens always use 100 percent. A record stored before the setting existed has 100 percent, in
Home Assistant and on the tablet. A tablet with older firmware refuses a configuration that
carries `ui_scale` (the settings are strict), so update the firmware together with the
integration.

### Tablet identity

The firmware creates `tablet_id` and `tablet_key` on the first start, from the
ESP32-P4 hardware random number generator. ESP-IDF keeps the SAR ADC entropy
source enabled after startup on this chip, so the bytes are true random
numbers. The pair is written, read back and compared before it is used; if
storage cannot be read or written, the tablet runs without an identity rather
than with one that would change on the next start. A damaged or half-written
pair is replaced by a new identity, which has to be paired with Home Assistant
again. Updates keep the identity.

The module is `experiments/p4-build/src/store.rs`, backed by
`njorun_d1001_store_*` in the D1001 component.

## Boot behavior

1. If both Wi-Fi and Home Assistant credentials are saved, the tablet shows
   "Connecting to Wi-Fi", joins the saved network, exchanges the refresh token
   for a fresh access token at `/auth/token`, loads the areas over the
   WebSocket and opens the dashboard.
2. Otherwise, or on failure, it falls back to setup:

| Failure | Result | Saved data |
| --- | --- | --- |
| Saved Wi-Fi unreachable | Wi-Fi list with an explanation | kept |
| Home Assistant unreachable or HTTP 5xx | Home Assistant discovery with an explanation | kept |
| Home Assistant answers 400, 401 or 403 (token revoked or client unknown) | Home Assistant discovery with an explanation | Home Assistant session erased |

A successful new sign-in overwrites the saved session.

## Resetting

Tap the Home Assistant icon in the dashboard header, then **Reset setup** and
confirm with a second tap. This erases the whole namespace, including the
tablet identity, and restarts the device. The tablet then starts with a new
identity and has to be paired with Home Assistant again. Erasing the flash with `espflash erase-flash` does the same.

## Security limits

Anyone with physical access to the board can read the Wi-Fi password and the
Home Assistant refresh token from flash. The refresh token grants the access of
the user who signed in. Revoke it in Home Assistant (profile, security,
refresh tokens) if a device is lost or sold. The same applies to
`tablet_key`: whoever reads it can act as this tablet towards the Njörun
integration, so remove the tablet in the integration as well.

This firmware does **not** enable secure boot or flash encryption, and it does
not depend on either. Application-level encryption was deliberately left out:
without a key that sits in protected hardware, a key stored in the same flash
would only obscure the data.

### Irreversible steps (not taken)

These burn one-time-programmable eFuses on the ESP32-P4. They cannot be undone
and can make the board unrecoverable if done wrongly:

- **Secure boot v2:** burns the signing-key digest. Only images signed with
  that key will ever boot, and a lost key means no more firmware updates.
- **Flash encryption (release mode):** burns the encryption key and disables
  plain UART/USB flashing for good. The development mode still allows a limited
  number of re-flashes.
- **NVS encryption with the HMAC scheme:** burns an HMAC key into an eFuse
  block; the key purpose cannot be changed afterwards.
- **Disabling USB download mode or JTAG:** burns eFuse bits that remove those
  recovery paths.

Reversible alternatives within this design: erasing the `nvs` partition,
revoking the refresh token in Home Assistant, and re-running setup.
