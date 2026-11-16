use std::{
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::{Receiver, Sender, TryRecvError, channel},
    },
    time::Duration,
};

use esp_idf_sys as _;
use njorun_app_core::display::{DisplayController, DisplayState, TouchDisposition};
use njorun_app_core::orientation::Orientation;
use njorun_app_core::presentation;
use njorun_app_core::problems::{ConnectionProblem, SetupProblem};
use njorun_app_core::settings::Settings;
use njorun_app_core::{AppCore, ConnectionStatus, EntityDomain, EntityTile, RoomId};
use slint::platform::software_renderer::{
    LineBufferProvider, MinimalSoftwareWindow, RenderingRotation, RepaintBufferType, Rgb565Pixel,
};
use slint::platform::{Platform, PlatformError, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, Image, LogicalPosition, PhysicalSize, Rgb8Pixel, SharedPixelBuffer};

mod audio;
mod audio_transport;
mod commissioning;
mod dashboard;
mod ha;
mod logging;
mod management;
mod network_apply;
#[path = "../../../crates/simulator/src/notification_view.rs"]
mod notification_view;
mod notifications;
mod ota;
mod pairing;
mod sound_store;
mod store;
mod uplink;
mod usb_setup;
mod video;
mod video_transport;

#[allow(unsafe_code)]
mod generated {
    slint::include_modules!();
}

use generated::{CommissioningWindow, MainWindow};

struct D1001Platform {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for D1001Platform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }

    fn duration_since_start(&self) -> Duration {
        // ESP-IDF exposes a monotonic microsecond clock from early startup.
        // Slint requires this on embedded/no-std backends for timers and
        // animations; the default implementation deliberately panics.
        #[allow(unsafe_code)]
        let microseconds = unsafe { esp_idf_sys::esp_timer_get_time() };
        Duration::from_micros(u64::try_from(microseconds).unwrap_or_default())
    }
}

struct D1001Ui {
    screen: Screen,
    window: Rc<MinimalSoftwareWindow>,
    framebuffer: &'static mut [Rgb565Pixel],
    line_buffer: Vec<Rgb565Pixel>,
    pointer_pressed: bool,
    pointer_position: LogicalPosition,
    /// Uptime of the last touch sample, press and release included.
    last_touch_ms: u64,
    wifi_scan_in_flight: bool,
    last_wifi_scan_ms: u64,
    commissioning: commissioning::State,
    restoring: Option<store::HomeAssistantSession>,
    session: Option<dashboard::Session>,
    audio: Option<audio::Controller>,
    host: String,
    selected_room: Option<RoomId>,
    details: Option<String>,
    dashboard_dirty: bool,
    last_dashboard_render: std::time::Instant,
    last_clock_check: std::time::Instant,
    clock_label: String,
    camera_image: Option<(String, Image)>,
    camera_in_flight: bool,
    camera_current_identity: Option<(String, u64)>,
    camera_request_identity: Option<(String, u64)>,
    media_card_image: Option<(String, u64, Image)>,
    media_card_in_flight: Option<(String, String, u64, std::time::Instant)>,
    media_card_attempt: Option<(String, String, u64, std::time::Instant)>,
    thumbnail_in_flight: Option<(usize, String, std::time::Instant)>,
    video: Option<VideoPreview>,
    video_sequence: u32,
    intercom_video_started: bool,
    intercom_requested: bool,
    intercom_pending: bool,
    intercom_monitoring: bool,
    intercom_last_poll: std::time::Instant,
    camera_last: std::time::Instant,
    camera_monitor_enabled: Arc<AtomicBool>,
    camera_motion_sensitivity: Arc<AtomicU8>,
    camera_monitor_events: Receiver<CameraMonitorEvent>,
    camera_last_ambient_log: std::time::Instant,
    setup_problem: Option<SetupProblem>,
    /// Shown on the loading screen after the panel restarted because of a crash.
    crash_notice: Option<String>,
    orientation: Orientation,
    /// `light`, `dark` or `automatic`.
    theme: String,
    /// Whether the sun was up when Home Assistant last said so; drives `automatic` until it
    /// answers again.
    last_daylight: Option<bool>,
    /// Repaint everything on the next frame, after the orientation changed.
    full_repaint: bool,
    /// What Home Assistant configured and the tablet applied (defaults until then).
    settings: Settings,
    /// Idle timeout and wake policy.
    display: DisplayController,
    notifications: notifications::Adapter,
    /// The display output last sent to the hardware; `None` until the first update.
    display_state: Option<DisplayState>,
    /// A wake touch is consumed until its release so it cannot press a control.
    swallow_gesture: bool,
    /// The room list is showing instead of the configured home view.
    rooms_page: bool,
    ui_action_sender: Sender<dashboard::UiAction>,
    ui_actions: Receiver<dashboard::UiAction>,
    action_sender: Sender<commissioning::Action>,
    actions: Receiver<commissioning::Action>,
}

struct VideoPreview {
    request_id: u32,
    camera: String,
    talkback: bool,
    started: std::time::Instant,
    last_frame: Option<std::time::Instant>,
}

/// Composes each scanline in internal RAM and writes it once to the PSRAM
/// framebuffer, avoiding PSRAM read-modify-write blending and L2 cache churn.
struct LineCopier<'a> {
    framebuffer: &'a mut [Rgb565Pixel],
    line: &'a mut [Rgb565Pixel],
}

impl LineBufferProvider for LineCopier<'_> {
    type TargetPixel = Rgb565Pixel;

    fn process_line(
        &mut self,
        line: usize,
        range: std::ops::Range<usize>,
        render_fn: impl FnOnce(&mut [Rgb565Pixel]),
    ) {
        let Some(buffer) = self.line.get_mut(range.clone()) else {
            return;
        };
        render_fn(buffer);
        let start = line * board::WIDTH + range.start;
        let end = line * board::WIDTH + range.end;
        if let Some(target) = self.framebuffer.get_mut(start..end) {
            target.copy_from_slice(buffer);
        }
    }
}

enum Screen {
    Commissioning(CommissioningWindow),
    Dashboard(MainWindow),
}

#[allow(unsafe_code)]
mod board {
    use std::{
        ffi::{CStr, CString},
        slice,
    };

    use esp_idf_sys::d1001;
    use slint::platform::software_renderer::Rgb565Pixel;

    pub const WIDTH: usize = d1001::NJORUN_D1001_WIDTH as usize;
    pub const HEIGHT: usize = d1001::NJORUN_D1001_HEIGHT as usize;
    const MAX_WIFI_NETWORKS: usize = d1001::NJORUN_D1001_MAX_WIFI_NETWORKS as usize;
    const MAX_HA_INSTANCES: usize = d1001::NJORUN_D1001_MAX_HA_INSTANCES as usize;
    const HTTP_RESPONSE_CAPACITY: usize = 16 * 1024;

    pub use njorun_app_core::wifi_list::Network as WifiNetwork;

    pub struct TouchPoint {
        pub x: u16,
        pub y: u16,
        pub pressed: bool,
    }

    #[derive(Clone, Copy, Debug)]
    pub struct CameraMotionSample {
        pub motion: bool,
        pub raw_min: u8,
        pub raw_mean: u8,
        pub raw_max: u8,
        pub changed_per_mille: u16,
        pub residual_mean_x100: u16,
    }

    #[derive(Clone, Copy, Debug)]
    pub struct AudioStatus {
        pub input_enabled: bool,
        pub output_enabled: bool,
        pub output_muted: bool,
        pub output_volume: u8,
        pub input_gain_db: i8,
        pub activity: njorun_app_core::live::AudioActivity,
    }

    #[derive(Clone)]
    pub struct HaInstance {
        pub name: String,
        pub endpoint: String,
    }

    pub fn display_framebuffer() -> Result<&'static mut [Rgb565Pixel], i32> {
        let mut pointer = std::ptr::null_mut();
        let mut pixel_count = 0;
        let result = unsafe { d1001::njorun_d1001_display_init(&mut pointer, &mut pixel_count) };
        if result != 0 {
            return Err(result);
        }
        if pointer.is_null() || pixel_count != WIDTH * HEIGHT {
            return Err(-1);
        }

        Ok(unsafe { slice::from_raw_parts_mut(pointer.cast::<Rgb565Pixel>(), pixel_count) })
    }

    const STORE_VALUE_CAPACITY: usize = 3600;

    const ERR_NOT_FOUND: i32 = 0x105;

    /// `Ok(None)` when the key is not saved; `Err` when storage cannot be read or the value
    /// is not text.
    pub fn store_get(key: &str) -> Result<Option<String>, i32> {
        let key = CString::new(key).map_err(|_| -1)?;
        let mut value = vec![0_u8; STORE_VALUE_CAPACITY];
        let mut length = 0;
        let result = unsafe {
            d1001::njorun_d1001_store_get(
                key.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
                &mut length,
            )
        };
        if result == ERR_NOT_FOUND {
            return Ok(None);
        }
        if result != 0 || length >= value.len() {
            return Err(if result == 0 { -1 } else { result });
        }
        value.truncate(length);
        String::from_utf8(value).map(Some).map_err(|_| -2)
    }

    pub fn store_set(key: &str, value: &str) -> Result<(), i32> {
        let key = CString::new(key).map_err(|_| -1)?;
        let value = CString::new(value).map_err(|_| -1)?;
        let result = unsafe { d1001::njorun_d1001_store_set(key.as_ptr(), value.as_ptr()) };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn store_erase() -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_store_erase_all() };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn restart() -> ! {
        unsafe { esp_idf_sys::esp_restart() }
    }

    pub const ERR_REJECTED: i32 = 0x10D;

    pub fn internal_heap() -> (usize, usize) {
        let caps = esp_idf_sys::MALLOC_CAP_INTERNAL | esp_idf_sys::MALLOC_CAP_8BIT;
        unsafe {
            (
                esp_idf_sys::heap_caps_get_free_size(caps),
                esp_idf_sys::heap_caps_get_largest_free_block(caps),
            )
        }
    }

    pub fn display_sync() -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_display_sync() };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn asset_storage_init(initialize_migrated_partition: bool) -> Result<(), i32> {
        let code = unsafe {
            d1001::njorun_d1001_asset_storage_init(initialize_migrated_partition)
        };
        if code == 0 { Ok(()) } else { Err(code) }
    }
    pub fn asset_storage_available() -> bool {
        unsafe { d1001::njorun_d1001_asset_storage_available() }
    }
    pub fn asset_storage_info() -> Result<(u32, u32), i32> {
        let (mut total, mut used) = (0, 0);
        let code = unsafe { d1001::njorun_d1001_asset_storage_info(&mut total, &mut used) };
        if code == 0 {
            Ok((total, used))
        } else {
            Err(code)
        }
    }

    pub fn backlight_set(percent: u8) -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_backlight_set(percent) };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn touch_init() -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_touch_init() };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn touch_read() -> Result<TouchPoint, i32> {
        let mut point = d1001::njorun_d1001_touch_point_t::default();
        let result = unsafe { d1001::njorun_d1001_touch_read(&mut point) };
        if result != 0 {
            return Err(result);
        }
        Ok(TouchPoint {
            x: point.x,
            y: point.y,
            pressed: point.pressed,
        })
    }

    pub fn audio_init() -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_audio_init() };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn audio_status() -> Option<AudioStatus> {
        let mut status = d1001::njorun_d1001_audio_status_t::default();
        let result = unsafe { d1001::njorun_d1001_audio_status(&mut status) };
        (result == 0 && status.initialized).then_some(AudioStatus {
            input_enabled: status.input_enabled,
            output_enabled: status.output_enabled,
            output_muted: status.output_muted,
            output_volume: status.output_volume,
            input_gain_db: status.input_gain_db,
            activity: match u32::from(status.activity) {
                d1001::NJORUN_D1001_AUDIO_MEDIA => njorun_app_core::live::AudioActivity::Media,
                d1001::NJORUN_D1001_AUDIO_ASSIST => njorun_app_core::live::AudioActivity::Assist,
                d1001::NJORUN_D1001_AUDIO_DOORBELL => {
                    njorun_app_core::live::AudioActivity::Doorbell
                }
                d1001::NJORUN_D1001_AUDIO_INTERCOM => {
                    njorun_app_core::live::AudioActivity::Intercom
                }
                d1001::NJORUN_D1001_AUDIO_EMERGENCY => {
                    njorun_app_core::live::AudioActivity::Emergency
                }
                _ => njorun_app_core::live::AudioActivity::Idle,
            },
        })
    }

    pub fn audio_input_enable(enabled: bool) -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_audio_input_enable(enabled) };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn audio_output_enable(enabled: bool) -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_audio_output_enable(enabled) };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn audio_output_flush() -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_audio_output_flush() };
        if result == 0 {
            Ok(())
        } else {
            Err(result)
        }
    }

    pub fn audio_output_volume(percent: u8) -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_audio_output_volume(percent) };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn audio_output_mute(muted: bool) -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_audio_output_mute(muted) };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn audio_input_gain(gain_db: i8) -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_audio_input_gain(gain_db) };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn audio_activity(activity: njorun_app_core::live::AudioActivity) -> Result<(), i32> {
        let raw = match activity {
            njorun_app_core::live::AudioActivity::Idle => d1001::NJORUN_D1001_AUDIO_IDLE,
            njorun_app_core::live::AudioActivity::Media => d1001::NJORUN_D1001_AUDIO_MEDIA,
            njorun_app_core::live::AudioActivity::Assist => d1001::NJORUN_D1001_AUDIO_ASSIST,
            njorun_app_core::live::AudioActivity::Doorbell => d1001::NJORUN_D1001_AUDIO_DOORBELL,
            njorun_app_core::live::AudioActivity::Intercom => d1001::NJORUN_D1001_AUDIO_INTERCOM,
            njorun_app_core::live::AudioActivity::Emergency => d1001::NJORUN_D1001_AUDIO_EMERGENCY,
        };
        let result =
            unsafe { d1001::njorun_d1001_audio_activity(u8::try_from(raw).unwrap_or_default()) };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn audio_write(samples: &mut [i16], timeout_ms: u32) -> Result<usize, i32> {
        let mut bytes_written = 0;
        let result = unsafe {
            d1001::njorun_d1001_audio_write(
                samples.as_mut_ptr().cast(),
                std::mem::size_of_val(samples),
                &mut bytes_written,
                timeout_ms,
            )
        };
        if result != 0 || bytes_written % std::mem::size_of::<i16>() != 0 {
            return Err(if result == 0 { -1 } else { result });
        }
        Ok(bytes_written / std::mem::size_of::<i16>())
    }

    pub fn audio_read(samples: &mut [i16], timeout_ms: u32) -> Result<usize, i32> {
        let mut bytes_read = 0;
        let result = unsafe {
            d1001::njorun_d1001_audio_read(
                samples.as_mut_ptr().cast(),
                std::mem::size_of_val(samples),
                &mut bytes_read,
                timeout_ms,
            )
        };
        if result != 0 || bytes_read % std::mem::size_of::<i16>() != 0 {
            return Err(if result == 0 { -1 } else { result });
        }
        Ok(bytes_read / std::mem::size_of::<i16>())
    }

    pub fn camera_monitor_start(sensitivity: u8) -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_camera_monitor_start(sensitivity) };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn camera_monitor_next() -> Result<Option<CameraMotionSample>, i32> {
        let mut sample = d1001::njorun_d1001_camera_motion_sample_t::default();
        let result = unsafe { d1001::njorun_d1001_camera_monitor_next(&mut sample) };
        if result != 0 {
            return Err(result);
        }
        Ok(sample.valid.then_some(CameraMotionSample {
            motion: sample.motion,
            raw_min: sample.raw_min,
            raw_mean: sample.raw_mean,
            raw_max: sample.raw_max,
            changed_per_mille: sample.changed_per_mille,
            residual_mean_x100: sample.residual_mean_x100,
        }))
    }

    pub fn camera_monitor_stop() -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_camera_monitor_stop() };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn scan_wifi() -> Result<Vec<WifiNetwork>, i32> {
        let mut records = [d1001::njorun_d1001_wifi_network_t::default(); MAX_WIFI_NETWORKS];
        let mut count = 0;
        let result = unsafe {
            d1001::njorun_d1001_wifi_scan(records.as_mut_ptr(), records.len(), &mut count)
        };
        if result != 0 {
            return Err(result);
        }
        records
            .get(..count)
            .ok_or(-1)?
            .iter()
            .map(|record| {
                let name = unsafe { CStr::from_ptr(record.ssid.as_ptr()) }
                    .to_str()
                    .map_err(|_| -1)?;
                Ok(WifiNetwork {
                    ssid: name.to_owned(),
                    rssi: record.rssi,
                    password_required: record.password_required,
                })
            })
            .collect()
    }

    pub fn connect_wifi(
        ssid: &str,
        password: &str,
        ip: &njorun_app_core::network::IpConfig,
    ) -> Result<(), i32> {
        let ssid = CString::new(ssid).map_err(|_| -1)?;
        let password = CString::new(password).map_err(|_| -1)?;
        let config = ip_config(ip)?;
        let result = unsafe {
            d1001::njorun_d1001_wifi_connect(ssid.as_ptr(), password.as_ptr(), &raw const config)
        };
        (result == 0).then_some(()).ok_or(result)
    }

    /// The C view of an IP setup. A fixed setup that lacks a part is refused here, so the C side
    /// never sees a half-filled one.
    fn ip_config(
        ip: &njorun_app_core::network::IpConfig,
    ) -> Result<d1001::njorun_d1001_ip_config_t, i32> {
        use njorun_app_core::network::Mode;
        let mut config = d1001::njorun_d1001_ip_config_t::default();
        // The name the router lists: the product name and the end of the tablet's ID.
        let name = crate::store::identity().map_or_else(
            || "njorun".to_owned(),
            |identity| njorun_management::pairing::hostname(identity.tablet_id()),
        );
        let room = config.hostname.len() - 1;
        for (slot, byte) in config.hostname.iter_mut().zip(name.bytes().take(room)) {
            *slot = std::ffi::c_char::try_from(byte).unwrap_or_default();
        }
        if ip.mode == Mode::Static {
            let (Some(address), Some(prefix), Some(gateway)) = (ip.address, ip.prefix, ip.gateway)
            else {
                return Err(-1);
            };
            config.use_static = true;
            config.address = address.octets();
            config.gateway = gateway.octets();
            config.prefix = prefix;
            for (slot, server) in config.dns.iter_mut().zip(&ip.dns) {
                *slot = server.octets();
            }
            config.dns_count = u8::try_from(ip.dns.len().min(2)).map_err(|_| -1)?;
        }
        Ok(config)
    }

    pub fn discover_home_assistant() -> Result<Vec<HaInstance>, i32> {
        let mut records = [d1001::njorun_d1001_ha_instance_t::default(); MAX_HA_INSTANCES];
        let mut count = 0;
        let result = unsafe {
            d1001::njorun_d1001_ha_discover(records.as_mut_ptr(), records.len(), &mut count)
        };
        if result != 0 {
            return Err(result);
        }
        records
            .get(..count)
            .ok_or(-1)?
            .iter()
            .map(|record| {
                let name = unsafe { CStr::from_ptr(record.name.as_ptr()) }
                    .to_str()
                    .map_err(|_| -1)?;
                let endpoint = unsafe { CStr::from_ptr(record.endpoint.as_ptr()) }
                    .to_str()
                    .map_err(|_| -1)?;
                Ok(HaInstance {
                    name: name.to_owned(),
                    endpoint: endpoint.to_owned(),
                })
            })
            .collect()
    }

    /// Fills `buffer` from the hardware random number generator. On the ESP32-P4, ESP-IDF
    /// keeps the SAR ADC entropy source enabled after startup, so these are true random bytes.
    pub fn fill_random(buffer: &mut [u8]) -> Result<(), i32> {
        let result =
            unsafe { d1001::njorun_d1001_random(buffer.as_mut_ptr().cast(), buffer.len()) };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn post_form(url: &str, body: &str) -> Result<Vec<u8>, i32> {
        let url = CString::new(url).map_err(|_| -1)?;
        let body = CString::new(body).map_err(|_| -1)?;
        let mut response = vec![0_u8; HTTP_RESPONSE_CAPACITY];
        let mut length = 0;
        let result = unsafe {
            d1001::njorun_d1001_http_post_form(
                url.as_ptr(),
                body.as_ptr(),
                response.as_mut_ptr().cast(),
                response.len(),
                &mut length,
            )
        };
        if result != 0 || length >= response.len() {
            return Err(if result == 0 { -1 } else { result });
        }
        response.truncate(length);
        Ok(response)
    }

    /// Reads what arrives on the USB-C serial port, waiting up to `timeout_ms`; 0 bytes when
    /// nothing came.
    pub fn serial_read(buffer: &mut [u8], timeout_ms: u32) -> Result<usize, i32> {
        let mut length = 0;
        let result = unsafe {
            d1001::njorun_d1001_serial_read(
                buffer.as_mut_ptr(),
                buffer.len(),
                timeout_ms,
                &mut length,
            )
        };
        (result == 0).then_some(length).ok_or(result)
    }

    pub fn serial_write(data: &[u8]) -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_serial_write(data.as_ptr(), data.len()) };
        (result == 0).then_some(()).ok_or(result)
    }

    /// Sets the clock to UTC Unix seconds.
    pub fn set_utc(seconds: i64) -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_set_utc(seconds) };
        (result == 0).then_some(()).ok_or(result)
    }

    /// POSTs a JSON body and returns the HTTP status with the body. Every status counts as an
    /// answer; only a failed connection is an error (with the code `ConnectionProblem` maps).
    pub fn post_json(url: &str, body: &str) -> Result<(u16, Vec<u8>), i32> {
        let url = CString::new(url).map_err(|_| -1)?;
        let body = CString::new(body).map_err(|_| -1)?;
        let mut response = vec![0_u8; HTTP_RESPONSE_CAPACITY];
        let mut length = 0;
        let mut status = 0;
        let result = unsafe {
            d1001::njorun_d1001_http_post_json(
                url.as_ptr(),
                body.as_ptr(),
                response.as_mut_ptr().cast(),
                response.len(),
                &mut length,
                &mut status,
            )
        };
        if result != 0 || length >= response.len() {
            return Err(if result == 0 { -1 } else { result });
        }
        response.truncate(length);
        Ok((u16::try_from(status).map_err(|_| -1)?, response))
    }

    const ERR_INVALID_STATE: i32 = 0x103;
    const ERR_TIMEOUT: i32 = 0x107;

    pub fn ha_open(websocket_url: &str, auth_message: &str) -> Result<(), i32> {
        let url = CString::new(websocket_url).map_err(|_| -1)?;
        let auth = CString::new(auth_message).map_err(|_| -1)?;
        let result = unsafe { d1001::njorun_d1001_ha_session_open(url.as_ptr(), auth.as_ptr()) };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn ha_request(message: &str, buffer: &mut [u8], timeout_ms: u32) -> Result<usize, i32> {
        let message = CString::new(message).map_err(|_| -1)?;
        let mut length = 0;
        let result = unsafe {
            d1001::njorun_d1001_ha_session_request(
                message.as_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut length,
                timeout_ms,
            )
        };
        (result == 0).then_some(length).ok_or(result)
    }

    /// `Ok(None)` when no event arrived in time; `Err` once the session has ended.
    pub fn ha_poll_event(buffer: &mut [u8], timeout_ms: u32) -> Result<Option<usize>, i32> {
        let mut length = 0;
        let result = unsafe {
            d1001::njorun_d1001_ha_session_poll_event(
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut length,
                timeout_ms,
            )
        };
        match result {
            0 => Ok(Some(length)),
            ERR_TIMEOUT => Ok(None),
            other => Err(other),
        }
    }

    const CAMERA_MAX_BYTES: usize = 1536 * 1024;

    /// GET with a bearer token; HTTP 401 and 403 come back as `ERR_REJECTED`.
    pub fn http_get_bearer(url: &str, token: &str) -> Result<Vec<u8>, i32> {
        let url = CString::new(url).map_err(|_| -1)?;
        let token = CString::new(token).map_err(|_| -1)?;
        let mut body = vec![0_u8; CAMERA_MAX_BYTES];
        let mut length = 0;
        let result = unsafe {
            d1001::njorun_d1001_http_get_bearer(
                url.as_ptr(),
                token.as_ptr(),
                body.as_mut_ptr().cast(),
                body.len(),
                &mut length,
            )
        };
        if result != 0 || length >= body.len() {
            return Err(if result == 0 { -1 } else { result });
        }
        body.truncate(length);
        Ok(body)
    }

    /// Milliseconds since boot, the clock ESP-IDF stamps on its log lines.
    pub fn uptime_ms() -> u64 {
        let micros = unsafe { esp_idf_sys::esp_timer_get_time() };
        u64::try_from(micros / 1000).unwrap_or(0)
    }

    pub fn log_init() -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_log_init() };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn log_append(line: &str) {
        unsafe { d1001::njorun_d1001_log_append(line.as_ptr().cast(), line.len()) };
    }

    pub fn log_boot() -> u32 {
        unsafe { d1001::njorun_d1001_log_boot() }
    }

    /// The crash ring of the boot before this one, with that boot's number.
    pub fn log_previous() -> Option<(u32, String)> {
        let mut buffer = vec![0_u8; 6 * 1024 + 1];
        let mut boot = 0;
        let length = unsafe {
            d1001::njorun_d1001_log_previous(buffer.as_mut_ptr().cast(), buffer.len(), &mut boot)
        };
        (length > 0).then(|| {
            (
                boot,
                String::from_utf8_lossy(&buffer[..length]).into_owned(),
            )
        })
    }

    /// Whole queued lines, and how many lines were dropped since the last call.
    pub fn log_drain(buffer: &mut [u8]) -> (String, u32) {
        let mut dropped = 0;
        let length = unsafe {
            d1001::njorun_d1001_log_drain(buffer.as_mut_ptr().cast(), buffer.len(), &mut dropped)
        };
        (
            String::from_utf8_lossy(&buffer[..length.min(buffer.len())]).into_owned(),
            dropped,
        )
    }

    pub fn http_post(
        url: &str,
        content_type: &str,
        body: &[u8],
        timeout_ms: u32,
    ) -> Result<(), i32> {
        let url = CString::new(url).map_err(|_| -1)?;
        let content_type = CString::new(content_type).map_err(|_| -1)?;
        let result = unsafe {
            d1001::njorun_d1001_http_post(
                url.as_ptr(),
                content_type.as_ptr(),
                body.as_ptr().cast(),
                body.len(),
                timeout_ms,
            )
        };
        (result == 0).then_some(()).ok_or(result)
    }

    /// The station MAC as twelve hex digits, a stable name for this panel.
    pub fn station_mac() -> String {
        let mut mac = [0_u8; 6];
        let result = unsafe { esp_idf_sys::esp_efuse_mac_get_default(mac.as_mut_ptr()) };
        if result != 0 {
            return "unknown".to_owned();
        }
        mac.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    pub fn crash_save(message: &str) {
        let text: String = message.chars().filter(|c| *c != '\0').take(255).collect();
        if let Ok(text) = CString::new(text) {
            unsafe { d1001::njorun_d1001_crash_save(text.as_ptr()) };
        }
    }

    /// The message saved by the last crash, once.
    pub fn crash_take() -> Option<String> {
        let mut buffer = [0_u8; 256];
        let length =
            unsafe { d1001::njorun_d1001_crash_take(buffer.as_mut_ptr().cast(), buffer.len()) };
        (length > 0).then(|| String::from_utf8_lossy(&buffer[..length]).into_owned())
    }

    pub fn reset_reason() -> String {
        let reason = unsafe { CStr::from_ptr(d1001::njorun_d1001_reset_reason()) };
        reason.to_string_lossy().into_owned()
    }

    pub fn ha_send(message: &str) -> Result<(), i32> {
        let message = CString::new(message).map_err(|_| -1)?;
        let result = unsafe { d1001::njorun_d1001_ha_session_send(message.as_ptr()) };
        (result == 0).then_some(()).ok_or(result)
    }

    /// Free internal RAM in bytes (for the telemetry).
    pub fn free_heap() -> u32 {
        let caps = esp_idf_sys::MALLOC_CAP_INTERNAL | esp_idf_sys::MALLOC_CAP_8BIT;
        let free = unsafe { esp_idf_sys::heap_caps_get_free_size(caps) };
        u32::try_from(free).unwrap_or(u32::MAX)
    }

    /// Signal of the Wi-Fi link in dBm; `None` while there is no link.
    /// The station's IPv4 address, when it has one.
    pub fn wifi_address() -> Option<std::net::Ipv4Addr> {
        let mut octets = [0_u8; 4];
        let result = unsafe { d1001::njorun_d1001_wifi_ipv4(octets.as_mut_ptr()) };
        (result == 0).then(|| std::net::Ipv4Addr::from(octets))
    }

    /// Why the last `connect_wifi` failed: 1 the network could not be joined, 2 it was joined
    /// but no address came or the fixed one could not be used, 3 anything else.
    pub fn wifi_failure() -> i32 {
        unsafe { d1001::njorun_d1001_wifi_last_failure() }
    }

    /// Whether this build has a wired interface (the Kconfig option `NJORUN_ETHERNET`). The
    /// D1001 has none.
    pub fn has_ethernet() -> bool {
        unsafe { d1001::njorun_d1001_ethernet_present() }
    }

    /// Starts the wired interface with these values, or applies them to it when it runs, and
    /// waits `wait_ms` for link and address (0 does not wait). Unverified on hardware.
    pub fn connect_ethernet(
        ip: &njorun_app_core::network::IpConfig,
        wait_ms: u32,
    ) -> Result<(), i32> {
        let config = ip_config(ip)?;
        let started = unsafe { d1001::njorun_d1001_ethernet_start(&raw const config) };
        if started != 0 {
            return Err(started);
        }
        if wait_ms == 0 {
            return Ok(());
        }
        let result = unsafe { d1001::njorun_d1001_ethernet_wait(wait_ms) };
        (result == 0).then_some(()).ok_or(result)
    }

    /// Why the last `connect_ethernet` failed: 1 no link, 2 no address, 3 anything else.
    pub fn ethernet_failure() -> i32 {
        unsafe { d1001::njorun_d1001_ethernet_last_failure() }
    }

    pub fn ethernet_address() -> Option<std::net::Ipv4Addr> {
        let mut octets = [0_u8; 4];
        let result = unsafe { d1001::njorun_d1001_ethernet_ipv4(octets.as_mut_ptr()) };
        (result == 0).then(|| std::net::Ipv4Addr::from(octets))
    }

    /// Makes `interface` carry the default route.
    pub fn prefer_interface(interface: njorun_app_core::network::Interface) -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_prefer_interface(interface_number(interface)) };
        (result == 0).then_some(()).ok_or(result)
    }

    /// Opens and closes a TCP connection to `host:port` over `interface` only.
    pub fn probe_tcp(
        interface: njorun_app_core::network::Interface,
        host: &str,
        port: u16,
        timeout_ms: u32,
    ) -> bool {
        let Ok(host) = CString::new(host) else {
            return false;
        };
        let result = unsafe {
            d1001::njorun_d1001_tcp_probe(
                interface_number(interface),
                host.as_ptr(),
                port,
                timeout_ms,
            )
        };
        result == 0
    }

    fn interface_number(interface: njorun_app_core::network::Interface) -> i32 {
        use njorun_app_core::network::Interface;
        match interface {
            Interface::Wifi => 0,
            Interface::Ethernet => 1,
        }
    }

    pub fn wifi_rssi() -> Option<i16> {
        let mut rssi = 0_i8;
        let result = unsafe { d1001::njorun_d1001_wifi_rssi(&mut rssi) };
        (result == 0 && rssi <= 0).then_some(i16::from(rssi))
    }

    pub fn internal_min_free() -> usize {
        let caps = esp_idf_sys::MALLOC_CAP_INTERNAL | esp_idf_sys::MALLOC_CAP_8BIT;
        unsafe { esp_idf_sys::heap_caps_get_minimum_free_size(caps) }
    }

    pub fn ha_events_lost() -> bool {
        unsafe { d1001::njorun_d1001_ha_session_take_events_lost() }
    }

    /// Number of OTA app slots in the flashed partition table and the size of the inactive one.
    pub fn ota_partitions() -> Result<(usize, u32), i32> {
        let (mut count, mut slot_bytes) = (0_u32, 0_u32);
        let result = unsafe { d1001::njorun_d1001_ota_partitions(&mut count, &mut slot_bytes) };
        (result == 0)
            .then(|| (usize::try_from(count).unwrap_or(0), slot_bytes))
            .ok_or(result)
    }

    /// Whether the bootloader waits for this image to be marked valid.
    pub fn ota_verdict_pending() -> bool {
        unsafe { d1001::njorun_d1001_ota_verdict_pending() }
    }

    pub fn ota_mark_valid() -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_ota_mark_valid() };
        (result == 0).then_some(()).ok_or(result)
    }

    /// Returns to the previous image; does not return.
    pub fn ota_rollback() -> ! {
        unsafe { d1001::njorun_d1001_ota_rollback() };
        restart()
    }

    /// Opens a GET with the bearer token; the content length of the body.
    pub fn ota_http_open(url: &str, token: &str) -> Result<u32, i32> {
        let url = CString::new(url).map_err(|_| -1)?;
        let token = CString::new(token).map_err(|_| -1)?;
        let mut length = 0_u32;
        let result =
            unsafe { d1001::njorun_d1001_ota_http_open(url.as_ptr(), token.as_ptr(), &mut length) };
        (result == 0).then_some(length).ok_or(result)
    }

    /// Reads the next part of the body; 0 at its end.
    pub fn ota_http_read(buffer: &mut [u8]) -> Result<usize, i32> {
        let mut length = 0;
        let result = unsafe {
            d1001::njorun_d1001_ota_http_read(buffer.as_mut_ptr().cast(), buffer.len(), &mut length)
        };
        (result == 0).then_some(length).ok_or(result)
    }

    pub fn ota_http_close() {
        unsafe { d1001::njorun_d1001_ota_http_close() };
    }

    pub fn ota_begin(size: u32) -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_ota_begin(size) };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn ota_write(chunk: &[u8]) -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_ota_write(chunk.as_ptr().cast(), chunk.len()) };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn ota_end() -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_ota_end() };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn ota_abort() {
        unsafe { d1001::njorun_d1001_ota_abort() };
    }

    pub fn ota_activate() -> Result<(), i32> {
        let result = unsafe { d1001::njorun_d1001_ota_activate() };
        (result == 0).then_some(()).ok_or(result)
    }

    pub fn ha_close() {
        unsafe { d1001::njorun_d1001_ha_session_close() };
    }

    #[allow(dead_code)]
    pub const SESSION_ENDED: i32 = ERR_INVALID_STATE;
}

enum CameraMonitorEvent {
    Sample(board::CameraMotionSample),
    Failed(i32),
}

fn spawn_camera_monitor(
    enabled: Arc<AtomicBool>,
    sensitivity: Arc<AtomicU8>,
    sender: Sender<CameraMonitorEvent>,
) -> Result<(), String> {
    std::thread::Builder::new()
        .name("camera-motion".to_owned())
        .stack_size(8 * 1024)
        .spawn(move || {
            let mut active = false;
            let mut active_sensitivity = 0;
            loop {
                if !enabled.load(Ordering::Acquire) {
                    if active {
                        if let Err(code) = board::camera_monitor_stop() {
                            log::warn!(target: "camera", "motion monitor stop failed: {code}");
                        }
                        active = false;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                let requested_sensitivity = sensitivity.load(Ordering::Acquire);
                if active && requested_sensitivity != active_sensitivity {
                    if let Err(code) = board::camera_monitor_stop() {
                        log::warn!(target: "camera", "motion monitor restart failed to stop: {code}");
                    }
                    active = false;
                }
                if !active {
                    match board::camera_monitor_start(requested_sensitivity) {
                        Ok(()) => {
                            active = true;
                            active_sensitivity = requested_sensitivity;
                        }
                        Err(code) => {
                            if sender.send(CameraMonitorEvent::Failed(code)).is_err() {
                                break;
                            }
                            std::thread::sleep(Duration::from_secs(5));
                            continue;
                        }
                    }
                }
                match board::camera_monitor_next() {
                    Ok(Some(sample)) => {
                        if sender.send(CameraMonitorEvent::Sample(sample)).is_err() {
                            break;
                        }
                    }
                    Ok(None) => {}
                    Err(code) => {
                        let _ = board::camera_monitor_stop();
                        active = false;
                        if sender.send(CameraMonitorEvent::Failed(code)).is_err() {
                            break;
                        }
                        std::thread::sleep(Duration::from_secs(2));
                    }
                }
            }
            if active {
                let _ = board::camera_monitor_stop();
            }
        })
        .map(|_| ())
        .map_err(|error| error.to_string())
}

impl D1001Ui {
    fn new(orientation: Orientation, german: bool) -> Result<Self, String> {
        log::info!(target: "app", "initializing display");
        let framebuffer = board::display_framebuffer().map_err(|error| error.to_string())?;
        log::debug!(target: "app", "framebuffer acquired");

        // Establish a visible, deterministic panel baseline before Slint does
        // its first full-frame render. This prevents an uninitialized scanout
        // while the commissioning component is being constructed.
        framebuffer.fill(Rgb565Pixel(0x0000));
        board::display_sync().map_err(|error| error.to_string())?;
        board::backlight_set(70).map_err(|error| error.to_string())?;
        log::debug!(target: "app", "initial frame visible");
        let audio = match board::audio_init().and_then(|()| {
            audio::Controller::start().map_err(|error| {
                log::error!(target: "audio", "D1001 audio worker failed: {error}");
                -1
            })
        }) {
            Ok(controller) => Some(controller),
            Err(error) => {
                log::error!(target: "audio", "D1001 audio initialization failed: {error}");
                None
            }
        };

        let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
        // Slint's MCU configuration uses single-threaded global state. All UI
        // creation, updates and rendering remain on this application thread.
        slint::platform::set_platform(Box::new(D1001Platform {
            window: window.clone(),
        }))
        .map_err(|_| "Slint platform was already initialized")?;
        log::debug!(target: "app", "Slint platform ready");

        let ui = CommissioningWindow::new().map_err(|error| error.to_string())?;
        ui.set_boot_version(ota::VERSION.into());
        log::debug!(target: "app", "commissioning component created");
        let mut commissioning = commissioning::State::booting();
        commissioning::set_german(&mut commissioning, german);
        commissioning::render(&ui, &commissioning)?;
        log::debug!(target: "app", "commissioning model rendered");
        let (action_sender, actions) = channel();
        let (ui_action_sender, ui_actions) = channel();
        let camera_monitor_enabled = Arc::new(AtomicBool::new(false));
        let camera_motion_sensitivity =
            Arc::new(AtomicU8::new(Settings::default().camera_motion_sensitivity));
        let (camera_monitor_sender, camera_monitor_events) = channel();
        commissioning::install_callbacks(&ui, action_sender.clone());

        let asset_layout = "d1001-assets-v1";
        let initialize_assets = board::store_get("asset_layout")
            .map_or(true, |stored| stored.as_deref() != Some(asset_layout));
        if let Err(code) = board::asset_storage_init(initialize_assets) {
            log::warn!(target: "assets", "asset storage unavailable: {code}");
        } else if initialize_assets {
            if let Err(code) = board::store_set("asset_layout", asset_layout) {
                log::warn!(target: "assets", "asset layout marker was not stored: {code}");
            }
        }
        let mut result = Self {
            screen: Screen::Commissioning(ui.clone_strong()),
            window,
            framebuffer,
            line_buffer: vec![Rgb565Pixel(0); board::WIDTH],
            pointer_pressed: false,
            pointer_position: LogicalPosition::default(),
            last_touch_ms: 0,
            wifi_scan_in_flight: false,
            last_wifi_scan_ms: board::uptime_ms(),
            commissioning,
            restoring: None,
            session: None,
            audio,
            host: String::new(),
            selected_room: None,
            details: None,
            dashboard_dirty: false,
            last_dashboard_render: std::time::Instant::now(),
            last_clock_check: std::time::Instant::now() - Duration::from_secs(2),
            clock_label: String::new(),
            camera_image: None,
            camera_in_flight: false,
            camera_current_identity: None,
            camera_request_identity: None,
            media_card_image: None,
            media_card_in_flight: None,
            media_card_attempt: None,
            thumbnail_in_flight: None,
            video: None,
            video_sequence: 0,
            intercom_video_started: false,
            intercom_requested: false,
            intercom_pending: false,
            intercom_monitoring: false,
            intercom_last_poll: std::time::Instant::now(),
            camera_last: std::time::Instant::now(),
            camera_monitor_enabled: camera_monitor_enabled.clone(),
            camera_motion_sensitivity: camera_motion_sensitivity.clone(),
            camera_monitor_events,
            camera_last_ambient_log: std::time::Instant::now() - Duration::from_secs(60),
            setup_problem: None,
            crash_notice: None,
            orientation,
            theme: Settings::default().theme,
            last_daylight: None,
            full_repaint: false,
            settings: Settings::default(),
            display: DisplayController::new(0),
            notifications: notifications::Adapter::default(),
            display_state: None,
            swallow_gesture: false,
            rooms_page: false,
            ui_action_sender,
            ui_actions,
            action_sender,
            actions,
        };
        // Size and rotate the splash before drawing any branded frame.
        result.apply_orientation(orientation);
        ui.show().map_err(|error| error.to_string())?;
        log::debug!(target: "app", "starting first frame render ({})", orientation.key());
        result.render()?;
        log::info!(target: "app", "first boot frame rendered ({})", orientation.key());
        board::touch_init().map_err(|error| error.to_string())?;
        if let Err(error) = spawn_camera_monitor(
            camera_monitor_enabled,
            camera_motion_sensitivity,
            camera_monitor_sender,
        ) {
            log::error!(target: "camera", "motion monitor task failed: {error}");
        }
        Ok(result)
    }

    /// Reconnects with saved Wi-Fi and Home Assistant credentials instead of showing setup.
    fn begin_restore(
        &mut self,
        wifi: store::WifiCredentials,
        session: store::HomeAssistantSession,
    ) -> Result<(), String> {
        self.restoring = Some(session);
        let effect = commissioning::begin_restore(&mut self.commissioning, wifi);
        if let Screen::Commissioning(ui) = &self.screen {
            commissioning::render(ui, &self.commissioning)?;
        }
        self.start_effect(effect)?;
        self.render()
    }

    fn set_wifi_networks(&mut self, networks: Vec<board::WifiNetwork>) -> Result<(), String> {
        let german = commissioning::is_german(&self.commissioning);
        // The first scan can end while the user is still on the first-start theme page.
        let on_theme_page = commissioning::in_theme_stage(&self.commissioning);
        self.commissioning = commissioning::State::new(networks);
        self.wifi_scan_settled();
        commissioning::set_german(&mut self.commissioning, german);
        if on_theme_page {
            commissioning::show_theme_page(&mut self.commissioning, &self.theme);
        }
        if let Some(problem) = self.setup_problem.take() {
            commissioning::set_setup_problem(&mut self.commissioning, problem);
        }
        if let Screen::Commissioning(ui) = &self.screen {
            commissioning::render(ui, &self.commissioning)?;
        }
        self.render()
    }

    /// Starts the first-start setup with the theme page.
    fn show_theme_page(&mut self) -> Result<(), String> {
        commissioning::show_theme_page(&mut self.commissioning, &self.theme);
        if let Screen::Commissioning(ui) = &self.screen {
            commissioning::render(ui, &self.commissioning)?;
        }
        Ok(())
    }

    /// The first scan is run by the main loop, which tells the screen when it started and ended.
    fn wifi_scan_started(&mut self) {
        self.wifi_scan_in_flight = true;
    }

    fn wifi_scan_settled(&mut self) {
        self.wifi_scan_in_flight = false;
        self.last_wifi_scan_ms = board::uptime_ms();
    }

    /// Keeps the Wi-Fi list current while the user chooses a network: a new scan every
    /// `WIFI_RESCAN_MS`, and a changed list only shown once the finger has been off the display
    /// for `WIFI_LIST_QUIET_MS`, so the rows never move under a finger.
    fn update_wifi_list(&mut self) -> Result<(), String> {
        if !matches!(self.screen, Screen::Commissioning(_))
            || !commissioning::is_wifi_stage(&self.commissioning)
        {
            return Ok(());
        }
        let now = board::uptime_ms();
        let quiet =
            !self.pointer_pressed && now.saturating_sub(self.last_touch_ms) >= WIFI_LIST_QUIET_MS;
        if quiet && commissioning::publish_networks(&mut self.commissioning) {
            if let Screen::Commissioning(ui) = &self.screen {
                commissioning::render(ui, &self.commissioning)?;
            }
            self.render()?;
        }
        if self.restoring.is_none()
            && !self.wifi_scan_in_flight
            && now.saturating_sub(self.last_wifi_scan_ms) >= WIFI_RESCAN_MS
        {
            self.wifi_scan_in_flight = true;
            self.start_effect(commissioning::Effect::RescanWifi)?;
        }
        Ok(())
    }

    fn dispatch_event(&self, event: WindowEvent) {
        match &self.screen {
            Screen::Commissioning(ui) => ui.window().dispatch_event(event),
            Screen::Dashboard(ui) => ui.window().dispatch_event(event),
        }
    }

    fn process_actions(&mut self) -> Result<(), String> {
        if !matches!(self.screen, Screen::Commissioning(_)) {
            return Ok(());
        }
        loop {
            match self.actions.try_recv() {
                Ok(commissioning::Action::RestoreFinished(Ok(()))) => {
                    if let Some(session) = self.restoring.take() {
                        self.start_session(session, None)?;
                    }
                }
                // Approved in Home Assistant: its access arrived, the session starts like after
                // a restart (the access token is fetched with the refresh token).
                Ok(commissioning::Action::PairingFinished(
                    generation,
                    Ok(pairing::Round::Granted(session)),
                )) if commissioning::is_current_pairing(&self.commissioning, generation) => {
                    self.start_session(session, None)?;
                }
                // First-start theme page: the tile is applied at once, so the user sees the result.
                Ok(commissioning::Action::ThemeChosen(choice))
                    if ["light", "dark", "automatic"].contains(&choice.as_str()) =>
                {
                    store::save_theme(&choice);
                    self.theme.clone_from(&choice);
                    commissioning::handle_action(
                        commissioning::Action::ThemeChosen(choice),
                        &mut self.commissioning,
                    );
                    self.sync_commissioning_theme();
                    if let Screen::Commissioning(ui) = &self.screen {
                        commissioning::render(ui, &self.commissioning)?;
                    }
                }
                Ok(action) => {
                    if matches!(action, commissioning::Action::Rescanned(_)) {
                        self.wifi_scan_settled();
                    }
                    let effect = commissioning::handle_action(action, &mut self.commissioning);
                    if let Screen::Commissioning(ui) = &self.screen {
                        commissioning::render(ui, &self.commissioning)?;
                    }
                    if let Some(effect) = effect {
                        self.start_effect(effect)?;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    return Err("commissioning action channel disconnected".to_owned());
                }
            }
        }
        Ok(())
    }

    fn start_effect(&self, effect: commissioning::Effect) -> Result<(), String> {
        let sender = self.action_sender.clone();
        let failure = commissioning::failed_action(&effect);
        let (free, largest) = board::internal_heap();
        log::debug!(target: "app", "starting task, internal heap free {free} largest {largest}");
        let spawned = std::thread::Builder::new()
            .name("commissioning".to_owned())
            .stack_size(EFFECT_STACK_BYTES)
            .spawn(move || {
                let _ = sender.send(commissioning::run_effect(effect));
            });
        if let Err(error) = spawned {
            log::error!(target: "app", "could not start commissioning task: {error}");
            let _ = self.action_sender.send(failure);
        }
        Ok(())
    }

    /// Starts the Home Assistant session; the dashboard appears once its first snapshot lands.
    fn start_session(
        &mut self,
        session: store::HomeAssistantSession,
        access_token: Option<String>,
    ) -> Result<(), String> {
        commissioning::begin_loading(&mut self.commissioning, &session.url);
        if let Some(notice) = self.crash_notice.take() {
            let german = commissioning::is_german(&self.commissioning);
            commissioning::set_error(
                &mut self.commissioning,
                format!(
                    "{}: {notice}",
                    if german {
                        "Neustart nach einem Fehler"
                    } else {
                        "Restarted after an error"
                    }
                ),
            );
        }
        self.host = self.commissioning_host();
        if let Screen::Commissioning(ui) = &self.screen {
            commissioning::render(ui, &self.commissioning)?;
        }
        match dashboard::Session::start(session, access_token, self.settings.clone()) {
            Ok(started) => self.session = Some(started),
            Err(error) => commissioning::set_error(&mut self.commissioning, error),
        }
        Ok(())
    }

    fn commissioning_host(&self) -> String {
        commissioning::loading_host(&self.commissioning)
    }

    fn process_session(&mut self) -> Result<(), String> {
        let Some(session) = self.session.as_mut() else {
            return Ok(());
        };
        let mut changes = session.poll();
        if session.tick() {
            changes.push(dashboard::Change::Updated);
        }
        let daylight = session.daylight();
        for change in changes {
            match change {
                dashboard::Change::FirstSnapshot => {
                    self.show_dashboard()?;
                    self.report_backlight();
                }
                dashboard::Change::Camera(entity_id, result) => {
                    self.camera_in_flight = false;
                    if self.video.is_some() {
                        continue;
                    }
                    let request_identity = self.camera_request_identity.take();
                    let current_identity = self.current_camera_identity();
                    if request_identity.as_ref() != current_identity.as_ref()
                        || request_identity
                            .as_ref()
                            .is_none_or(|(requested_id, _)| requested_id != &entity_id)
                    {
                        if current_identity.is_some() {
                            self.camera_last = std::time::Instant::now() - CAMERA_REFRESH;
                        }
                        self.dashboard_dirty = true;
                        continue;
                    }
                    self.camera_last = std::time::Instant::now();
                    if let Ok(frame) = result {
                        let pixels = SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(
                            &frame.rgb,
                            frame.width,
                            frame.height,
                        );
                        self.camera_image = Some((entity_id, Image::from_rgb8(pixels)));
                        if let Screen::Dashboard(ui) = &self.screen {
                            ui.set_image_status("".into());
                        }
                    } else {
                        self.camera_image = None;
                        if let Screen::Dashboard(ui) = &self.screen {
                            ui.set_image_status(
                                if self.settings.language == "de" {
                                    "Bild nicht verfügbar · Erneuter Versuch"
                                } else {
                                    "Image unavailable · Retrying"
                                }
                                .into(),
                            );
                        }
                    }
                    self.dashboard_dirty = true;
                }
                dashboard::Change::ActionResult(entity_id, value) => {
                    if self.details.as_deref() == Some(entity_id.as_str()) {
                        if let Screen::Dashboard(ui) = &self.screen {
                            dashboard::control_adapter::response(ui, &value);
                        }
                    }
                }
                dashboard::Change::ActionError(entity_id, error) => {
                    self.show_action_error(&error);
                    if self.details.as_deref() == Some(entity_id.as_str()) {
                        if let Screen::Dashboard(ui) = &self.screen {
                            ui.set_entity_error(error.into());
                        }
                    }
                }
                dashboard::Change::MediaQueryResult(entity_id, generation, value) => {
                    if let Screen::Dashboard(ui) = &self.screen {
                        dashboard::control_adapter::media_query_response(
                            ui, &entity_id, generation, &value,
                        );
                    }
                }
                dashboard::Change::MediaQueryError(entity_id, generation, error) => {
                    if let Screen::Dashboard(ui) = &self.screen {
                        dashboard::control_adapter::media_query_error(
                            ui, &entity_id, generation, &error,
                        );
                    }
                }
                dashboard::Change::Thumbnail(index, path, result) => {
                    if index == MEDIA_CARD_THUMBNAIL {
                        let Some((entity_id, requested_path, identity, _)) =
                            self.media_card_in_flight.take()
                        else {
                            continue;
                        };
                        if requested_path != path
                            || self.media_card_target().as_ref()
                                != Some(&(entity_id.clone(), path.clone(), identity))
                        {
                            self.dashboard_dirty = true;
                            continue;
                        }
                        if let Ok(frame) = result {
                            let pixels = SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(
                                &frame.rgb,
                                frame.width,
                                frame.height,
                            );
                            self.media_card_image =
                                Some((entity_id, identity, Image::from_rgb8(pixels)));
                        }
                        self.dashboard_dirty = true;
                        continue;
                    }
                    if !self
                        .thumbnail_in_flight
                        .as_ref()
                        .is_some_and(|(requested, url, _)| *requested == index && *url == path)
                    {
                        continue;
                    }
                    self.thumbnail_in_flight = None;
                    if let (Screen::Dashboard(ui), Ok(frame)) = (&self.screen, result) {
                        let pixels = SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(
                            &frame.rgb,
                            frame.width,
                            frame.height,
                        );
                        dashboard::control_adapter::apply_media_thumbnail(
                            ui,
                            index,
                            &path,
                            Image::from_rgb8(pixels),
                        );
                    }
                }
                dashboard::Change::Intercom(result) => {
                    if result == Ok(ha::IntercomState::Active)
                        && self.intercom_requested
                        && !self.intercom_video_started
                    {
                        self.intercom_video_started = true;
                        if let Some(camera) = self.details.clone() {
                            if camera == self.settings.intercom_camera {
                                self.start_video(&camera, true);
                            }
                        }
                    }
                    let (pending, monitoring, error) = match result {
                        Ok(ha::IntercomState::Starting | ha::IntercomState::Stopping) => {
                            (true, true, String::new())
                        }
                        Ok(ha::IntercomState::Active) => (false, true, String::new()),
                        Ok(ha::IntercomState::Idle) => (false, false, String::new()),
                        Ok(ha::IntercomState::Error(error)) | Err(error) => (false, false, error),
                    };
                    self.intercom_pending = pending;
                    self.intercom_monitoring = monitoring;
                    if !monitoring {
                        self.intercom_requested = false;
                        self.intercom_video_started = false;
                        if self.video.as_ref().is_some_and(|preview| preview.talkback) {
                            self.stop_video(false);
                        }
                    }
                    if let Screen::Dashboard(ui) = &self.screen {
                        ui.set_entity_error(error.into());
                    }
                    self.dashboard_dirty = true;
                }
                dashboard::Change::VideoFailed(id) => {
                    if self
                        .video
                        .as_ref()
                        .is_some_and(|preview| preview.request_id == id)
                    {
                        self.stop_video(true);
                    }
                }
                dashboard::Change::Updated => self.dashboard_dirty = true,
                dashboard::Change::Live(command) => self.run_live(&command),
                dashboard::Change::Notification(delivery) => {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(u64::MAX, |time| time.as_secs());
                    if let Some(receipt) = self.notifications.receive(
                        delivery,
                        now,
                        board::uptime_ms(),
                        &mut self.display,
                    ) {
                        self.update_display();
                        self.render_notifications();
                        if let Some(session) = &self.session {
                            session.notification_done(receipt);
                        }
                    }
                }
                dashboard::Change::Settings(applied) => {
                    self.apply_settings(&applied);
                    if let Some(session) = self.session.as_mut() {
                        let layout_changed = session.set_settings(applied.settings.clone());
                        session.settings_applied(applied.revision);
                        if layout_changed {
                            session.resync();
                        }
                    }
                }
                dashboard::Change::Theme => {
                    if let Some(up) = daylight {
                        if self.last_daylight != Some(up) {
                            self.last_daylight = Some(up);
                            store::save_daylight(up);
                        }
                    }
                    self.dashboard_dirty = true;
                }
                dashboard::Change::Offline(_) | dashboard::Change::DataError => {
                    self.stop_video(self.video.is_some());
                    self.intercom_requested = false;
                    self.intercom_video_started = false;
                    self.intercom_pending = false;
                    self.intercom_monitoring = false;
                    if matches!(self.screen, Screen::Dashboard(_)) {
                        self.dashboard_dirty = true;
                    } else {
                        let problem = match change {
                            dashboard::Change::Offline(problem) => problem,
                            _ => ConnectionProblem::BadResponse,
                        };
                        commissioning::set_loading_error(&mut self.commissioning, Some(problem));
                        if let Screen::Commissioning(ui) = &self.screen {
                            commissioning::render(ui, &self.commissioning)?;
                        }
                    }
                }
                dashboard::Change::Rejected => {
                    self.stop_video(false);
                    self.session = None;
                    if matches!(self.screen, Screen::Dashboard(_)) {
                        store::clear_home_assistant();
                        board::restart();
                    }
                    let effect = commissioning::session_rejected(&mut self.commissioning);
                    if let Screen::Commissioning(ui) = &self.screen {
                        commissioning::render(ui, &self.commissioning)?;
                    }
                    self.start_effect(effect)?;
                    return Ok(());
                }
            }
        }
        self.update_video();
        if self.intercom_monitoring
            && self.intercom_last_poll.elapsed() >= Duration::from_millis(500)
        {
            if self
                .session
                .as_ref()
                .is_some_and(dashboard::Session::intercom_status)
            {
                self.intercom_last_poll = std::time::Instant::now();
            }
        }
        if self.dashboard_dirty
            && self.last_dashboard_render.elapsed() >= Duration::from_millis(250)
        {
            self.render_dashboard();
        }
        self.update_clock();
        self.update_camera();
        self.update_media_card();
        Ok(())
    }

    fn current_camera_identity(&self) -> Option<(String, u64)> {
        let entity_id = self.details.as_ref()?;
        let tile = self
            .session
            .as_ref()?
            .dashboard()
            .entity(entity_id)
            .filter(|tile| !tile.is_stale && tile.is_available())?;
        let identity = match tile.domain {
            EntityDomain::Camera | EntityDomain::Image => 0,
            EntityDomain::MediaPlayer => njorun_app_core::media::artwork_identity(tile)?,
            _ => return None,
        };
        Some((entity_id.clone(), identity))
    }

    fn process_audio(&mut self) {
        let Some(audio) = self.audio.as_ref() else {
            return;
        };
        let mut disconnected = false;
        loop {
            match audio.try_result() {
                Ok(result) => {
                    if let Some(session) = self.session.as_ref() {
                        session.live_done(result.command_id, result.ok);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    log::error!(target: "audio", "D1001 audio worker stopped");
                    disconnected = true;
                    break;
                }
            }
        }
        if disconnected {
            self.audio = None;
        }
    }

    /// Fetches the selected camera or media-player image through the authenticated HA proxy.
    fn update_camera(&mut self) {
        if self.camera_in_use() {
            return;
        }
        let target = self.current_camera_identity();
        if target != self.camera_current_identity {
            self.camera_current_identity = target.clone();
            self.camera_image = None;
            self.camera_last = std::time::Instant::now() - CAMERA_REFRESH;
            self.dashboard_dirty = true;
            if let Screen::Dashboard(ui) = &self.screen {
                ui.set_image_status("".into());
            }
            self.render_dashboard();
        }
        let Some((entity_id, identity)) = target else {
            return;
        };
        if !self.camera_in_flight && self.camera_last.elapsed() >= CAMERA_REFRESH {
            if self
                .session
                .as_ref()
                .is_some_and(|session| session.fetch_camera(&entity_id))
            {
                self.camera_in_flight = true;
                self.camera_request_identity = Some((entity_id, identity));
                self.dashboard_dirty = true;
            } else {
                self.camera_last = std::time::Instant::now();
            }
        }
    }

    fn media_card_target(&self) -> Option<(String, String, u64)> {
        if self.details.is_some() {
            return None;
        }
        let session = self.session.as_ref()?;
        let dashboard = session.dashboard();
        let mut candidates: Vec<&EntityTile> = self.selected_room.as_ref().map_or_else(
            || {
                session
                    .settings()
                    .favorites
                    .iter()
                    .filter_map(|entity_id| dashboard.entity(entity_id))
                    .collect()
            },
            |selected| {
                dashboard
                    .rooms
                    .iter()
                    .find(|room| &room.id == selected)
                    .into_iter()
                    .flat_map(|room| &room.entities)
                    .collect()
            },
        );
        candidates.retain(|tile| {
            tile.domain == EntityDomain::MediaPlayer
                && tile.is_available()
                && !tile.is_stale
                && njorun_app_core::media::artwork_identity(tile).is_some()
        });
        candidates.sort_by_key(|tile| match tile.state_value().unwrap_or("unknown") {
            "playing" | "buffering" => 0,
            "paused" => 1,
            _ => 2,
        });
        let tile = candidates.first()?;
        Some((
            tile.entity_id.clone(),
            format!("/api/media_player_proxy/{}", tile.entity_id),
            njorun_app_core::media::artwork_identity(tile)?,
        ))
    }

    fn update_media_card(&mut self) {
        let Some((entity_id, path, identity)) = self.media_card_target() else {
            if self.media_card_image.take().is_some() {
                self.dashboard_dirty = true;
            }
            self.media_card_in_flight = None;
            self.media_card_attempt = None;
            return;
        };
        if self
            .media_card_image
            .as_ref()
            .is_some_and(|(cached_id, cached_identity, _)| {
                cached_id == &entity_id && *cached_identity == identity
            })
        {
            return;
        }
        if self.media_card_image.take().is_some() {
            self.dashboard_dirty = true;
        }
        if self.media_card_in_flight.as_ref().is_some_and(
            |(requested_id, requested_path, requested_identity, requested_at)| {
                requested_id == &entity_id
                    && requested_path == &path
                    && *requested_identity == identity
                    && requested_at.elapsed() < Duration::from_secs(15)
            },
        ) {
            return;
        }
        if self.media_card_in_flight.is_some() {
            return;
        }
        if self.media_card_attempt.as_ref().is_some_and(
            |(attempted_id, attempted_path, attempted_identity, attempted_at)| {
                attempted_id == &entity_id
                    && attempted_path == &path
                    && *attempted_identity == identity
                    && attempted_at.elapsed() < Duration::from_secs(10)
            },
        ) {
            return;
        }
        if self
            .session
            .as_ref()
            .is_some_and(|session| session.fetch_thumbnail(MEDIA_CARD_THUMBNAIL, path.clone()))
        {
            let now = std::time::Instant::now();
            self.media_card_in_flight = Some((entity_id.clone(), path.clone(), identity, now));
            self.media_card_attempt = Some((entity_id, path, identity, now));
        }
    }

    /// Shows local time: device UTC (NTP) plus the offset Home Assistant reports.
    fn update_clock(&mut self) {
        if self.last_clock_check.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.last_clock_check = std::time::Instant::now();
        let (Screen::Dashboard(ui), Some(session)) = (&self.screen, &self.session) else {
            return;
        };
        if self
            .thumbnail_in_flight
            .as_ref()
            .is_none_or(|(_, _, at)| at.elapsed() > Duration::from_secs(15))
        {
            if let Some((index, path)) = dashboard::control_adapter::next_media_thumbnail(ui) {
                if session.fetch_thumbnail(index, path.clone()) {
                    self.thumbnail_in_flight = Some((index, path, std::time::Instant::now()));
                }
            }
        }
        dashboard::control_adapter::render_media(
            ui,
            self.details
                .as_ref()
                .and_then(|id| session.dashboard().entity(id)),
        );
        if self.video.is_none()
            && self
                .camera_image
                .as_ref()
                .is_some_and(|(id, _)| self.details.as_deref() == Some(id.as_str()))
        {
            ui.set_image_status(
                if self.settings.language == "de" {
                    format!(
                        "Bild vor {} s aktualisiert",
                        self.camera_last.elapsed().as_secs()
                    )
                } else {
                    format!(
                        "Image updated {}s ago",
                        self.camera_last.elapsed().as_secs()
                    )
                }
                .into(),
            );
        }

        // The cable shows as soon as the session runs over it (plan 006, N8).
        if board::has_ethernet() {
            ui.set_network_link(
                if uplink::carries(njorun_app_core::network::Interface::Ethernet) {
                    "ethernet"
                } else {
                    "wifi"
                }
                .into(),
            );
        }
        let unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(0));
        let german = commissioning::is_german(&self.commissioning);
        let label = session.utc_offset().map_or_else(
            || "--:--".to_owned(),
            |offset| presentation::local_clock_label(unix, offset, german),
        );
        if label != self.clock_label {
            ui.set_clock_time(label.as_str().into());
            self.clock_label = label;
        }
    }

    fn request_initial_detail_data(&mut self, entity_id: &str) {
        let query = self
            .session
            .as_ref()
            .and_then(|session| session.dashboard().entity(entity_id))
            .and_then(dashboard::control_adapter::initial_detail_query);
        let Some((key, argument)) = query else {
            return;
        };
        if let Some(session) = self.session.as_mut() {
            let outcome = session.detail_action(entity_id, key, &argument);
            if let dashboard::Tap::Error(error) = outcome {
                self.show_action_error(&error);
                if let Screen::Dashboard(ui) = &self.screen {
                    ui.set_entity_error(error.into());
                }
            }
        }
    }

    fn process_ui_actions(&mut self) {
        while let Ok(action) = self.ui_actions.try_recv() {
            match action {
                dashboard::UiAction::Notification(action) => {
                    self.notifications.action(action);
                    self.display.activity(board::uptime_ms());
                    self.render_notifications();
                }
                dashboard::UiAction::SelectRoom(index) => {
                    self.stop_intercom();
                    self.selected_room = self
                        .session
                        .as_ref()
                        .and_then(|session| dashboard::room_at(session.dashboard(), index));
                    self.details = None;
                    self.dashboard_dirty = true;
                }
                dashboard::UiAction::Activate(entity_id) => {
                    if self.details.as_deref() != Some(entity_id.as_str()) {
                        self.stop_intercom();
                    }
                    let outcome = self.session.as_mut().map(|session| session.tap(&entity_id));
                    let inspected = match outcome {
                        Some(dashboard::Tap::Inspect(id)) => Some(id),
                        Some(dashboard::Tap::Error(error)) => {
                            self.show_action_error(&error);
                            None
                        }
                        _ => None,
                    };
                    if let Some(id) = inspected {
                        self.details = Some(id.clone());
                        self.request_initial_detail_data(&id);
                    }
                    self.dashboard_dirty = true;
                }
                dashboard::UiAction::Details(entity_id) => {
                    if self.details.as_deref() != Some(entity_id.as_str()) {
                        self.stop_intercom();
                    }
                    self.details = Some(entity_id.clone());
                    self.request_initial_detail_data(&entity_id);
                    self.dashboard_dirty = true;
                }
                dashboard::UiAction::Orientation(choice) => {
                    let next = match choice.as_str() {
                        "flip" => self.orientation.flipped(),
                        "landscape" => self.orientation.with_landscape(true),
                        _ => self.orientation.with_landscape(false),
                    };
                    if next != self.orientation {
                        store::save_orientation(next.key());
                        self.apply_orientation(next);
                        self.dashboard_dirty = true;
                    }
                }
                dashboard::UiAction::Theme(choice) => {
                    if ["light", "dark", "automatic"].contains(&choice.as_str()) {
                        store::save_theme(&choice);
                        self.theme = choice;
                        self.dashboard_dirty = true;
                    }
                }
                dashboard::UiAction::ToggleLanguage => {
                    let german = !commissioning::is_german(&self.commissioning);
                    commissioning::set_german(&mut self.commissioning, german);
                    store::save_language(german);
                    self.clock_label.clear();
                    self.dashboard_dirty = true;
                }
                dashboard::UiAction::ShowRooms => {
                    self.stop_intercom();
                    self.rooms_page = true;
                    self.selected_room = None;
                    self.details = None;
                    self.dashboard_dirty = true;
                }
                dashboard::UiAction::GoHome => {
                    self.stop_intercom();
                    self.rooms_page = false;
                    self.selected_room = None;
                    self.details = None;
                    self.dashboard_dirty = true;
                }
                dashboard::UiAction::DismissDetails => {
                    self.stop_intercom();
                    self.details = None;
                    self.dashboard_dirty = true;
                }
                dashboard::UiAction::Detail(_, key, _) if key == "refresh_camera" => {
                    self.camera_last = std::time::Instant::now() - CAMERA_REFRESH;
                }
                dashboard::UiAction::Detail(entity_id, key, _) if key == "camera_live_start" => {
                    self.start_video(&entity_id, self.intercom_active());
                }
                dashboard::UiAction::Detail(_, key, _) if key == "camera_live_stop" => {
                    self.stop_video(false);
                }
                dashboard::UiAction::Detail(entity_id, key, _)
                    if key == "intercom_start" || key == "intercom_stop" =>
                {
                    if !self.intercom_pending {
                        let start = key == "intercom_start";
                        if self.details.as_deref() != Some(entity_id.as_str())
                            || entity_id != self.settings.intercom_camera
                        {
                            continue;
                        }
                        self.stop_video(false);
                        self.intercom_video_started = false;
                        if self
                            .session
                            .as_ref()
                            .is_some_and(|session| session.intercom(start))
                        {
                            self.intercom_requested = start;
                            self.intercom_pending = true;
                            self.intercom_monitoring = true;
                            self.intercom_last_poll = std::time::Instant::now();
                            if let Screen::Dashboard(ui) = &self.screen {
                                ui.set_entity_error("".into());
                            }
                            self.dashboard_dirty = true;
                        }
                    }
                }
                dashboard::UiAction::Detail(entity_id, key, argument) => {
                    if let Some(session) = self.session.as_mut() {
                        let outcome = session.detail_action(&entity_id, &key, &argument);
                        if let dashboard::Tap::Error(error) = &outcome {
                            self.show_action_error(error);
                        }
                        if let Screen::Dashboard(ui) = &self.screen {
                            ui.set_entity_error(match outcome {
                                dashboard::Tap::Error(error) => error.into(),
                                _ => "".into(),
                            });
                        }
                        self.dashboard_dirty = true;
                    }
                }
                dashboard::UiAction::MediaQuery(entity_id, key, argument, generation) => {
                    if let Some(session) = self.session.as_mut() {
                        let outcome = session.media_query(&entity_id, &key, &argument, generation);
                        if let Screen::Dashboard(ui) = &self.screen {
                            match outcome {
                                dashboard::Tap::Error(error) => {
                                    dashboard::control_adapter::media_query_error(
                                        ui, &entity_id, generation, &error,
                                    );
                                }
                                dashboard::Tap::Ignored => {
                                    dashboard::control_adapter::media_query_error(
                                        ui,
                                        &entity_id,
                                        generation,
                                        "Could not send the media query",
                                    );
                                }
                                dashboard::Tap::Sent | dashboard::Tap::Inspect(_) => {}
                            }
                        }
                        self.dashboard_dirty = true;
                    } else if let Screen::Dashboard(ui) = &self.screen {
                        dashboard::control_adapter::media_query_error(
                            ui,
                            &entity_id,
                            generation,
                            "Home Assistant session is unavailable",
                        );
                    }
                }
            }
        }
    }

    fn render_dashboard(&mut self) {
        self.dashboard_dirty = false;
        self.last_dashboard_render = std::time::Instant::now();
        let dark_mode = self.dark_mode();
        let (Screen::Dashboard(ui), Some(session)) = (&self.screen, &self.session) else {
            return;
        };
        let german = commissioning::is_german(&self.commissioning);
        ui.set_omitted_entities(i32::try_from(session.omitted_entities()).unwrap_or(i32::MAX));
        ui.set_dark_mode(dark_mode);
        ui.set_theme(self.theme.as_str().into());
        ui.set_camera_live_supported(
            self.details
                .as_deref()
                .is_some_and(|id| session.can_watch(id)),
        );
        ui.set_camera_live_mode(
            self.video
                .as_ref()
                .map_or("", |preview| {
                    if preview.last_frame.is_some() {
                        "live"
                    } else {
                        "starting"
                    }
                })
                .into(),
        );
        dashboard::render(
            ui,
            session.dashboard(),
            self.selected_room.as_ref(),
            self.details.as_deref(),
            german,
            dark_mode,
            &self.host,
            session.utc_offset(),
            &dashboard::CameraView {
                image: self
                    .camera_image
                    .as_ref()
                    .filter(|(id, _)| Some(id.as_str()) == self.details.as_deref())
                    .map(|(_, image)| image),
                loading: self.camera_in_flight,
                card_entity_id: self
                    .media_card_image
                    .as_ref()
                    .map(|(entity_id, _, _)| entity_id.as_str()),
                card_image: self.media_card_image.as_ref().map(|(_, _, image)| image),
            },
            session.problem(),
            session.management(),
            session.settings(),
            self.rooms_page,
            self.intercom_active(),
            self.intercom_pending,
        );
        self.render_notifications();
    }

    fn render_notifications(&mut self) {
        if let Screen::Dashboard(ui) = &self.screen {
            let omitted = self
                .session
                .as_ref()
                .map_or(0, dashboard::Session::omitted_entities);
            self.notifications.render(
                ui,
                commissioning::is_german(&self.commissioning),
                omitted,
                board::uptime_ms(),
            );
        }
    }

    fn show_action_error(&mut self, message: &str) {
        self.notifications.action_error(
            message,
            commissioning::is_german(&self.commissioning),
            board::uptime_ms(),
        );
        self.render_notifications();
    }

    fn intercom_active(&self) -> bool {
        board::audio_status()
            .is_some_and(|status| status.activity == njorun_app_core::live::AudioActivity::Intercom)
    }

    fn stop_intercom(&mut self) {
        self.stop_video(false);
        self.intercom_video_started = false;
        self.intercom_requested = false;
        if (self.intercom_active() || self.intercom_pending)
            && self
                .session
                .as_ref()
                .is_some_and(|session| session.intercom(false))
        {
            self.intercom_pending = true;
            self.intercom_monitoring = true;
            self.intercom_last_poll = std::time::Instant::now();
        }
    }

    fn start_video(&mut self, camera: &str, talkback: bool) {
        if self.details.as_deref() != Some(camera)
            || !self
                .session
                .as_ref()
                .is_some_and(|session| session.can_watch(camera))
        {
            return;
        }
        self.stop_video(false);
        self.video_sequence = self.video_sequence.wrapping_add(1).max(1);
        if self
            .session
            .as_ref()
            .is_some_and(|session| session.start_video(self.video_sequence, camera, talkback))
        {
            self.video = Some(VideoPreview {
                request_id: self.video_sequence,
                camera: camera.to_owned(),
                talkback,
                started: std::time::Instant::now(),
                last_frame: None,
            });
            self.display.activity(board::uptime_ms());
            if let Screen::Dashboard(ui) = &self.screen {
                ui.set_image_status("".into());
                ui.set_entity_error("".into());
            }
            self.dashboard_dirty = true;
        }
    }

    fn stop_video(&mut self, failed: bool) {
        let Some(preview) = self.video.take() else {
            return;
        };
        if let Some(session) = &self.session {
            session.stop_video(preview.request_id);
        }
        self.camera_image = None;
        self.camera_last = std::time::Instant::now() - CAMERA_REFRESH;
        if let Screen::Dashboard(ui) = &self.screen {
            ui.set_entity_image(Image::default());
            ui.set_camera_live_mode("".into());
            if failed {
                ui.set_entity_error(
                    if self.settings.language == "de" {
                        "Livebild nicht verfügbar. Standbild wird geladen."
                    } else {
                        "Live video unavailable. Loading a still image."
                    }
                    .into(),
                );
            }
        }
        self.dashboard_dirty = true;
    }

    fn update_video(&mut self) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let frame = session.video_frame();
        let Some(preview) = self.video.as_mut() else {
            return;
        };
        if self.details.as_deref() != Some(preview.camera.as_str())
            || !session.can_watch(&preview.camera)
        {
            self.stop_video(false);
            return;
        }
        if let Some(frame) = frame.filter(|frame| frame.request_id == preview.request_id) {
            let picture = frame.picture;
            let pixels = SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(
                &picture.rgb,
                picture.width,
                picture.height,
            );
            let image = Image::from_rgb8(pixels);
            preview.last_frame = Some(std::time::Instant::now());
            self.camera_image = Some((preview.camera.clone(), image.clone()));
            if let Screen::Dashboard(ui) = &self.screen {
                ui.set_camera_live_mode("live".into());
                ui.set_entity_image(image);
            }
        }
        if preview.last_frame.map_or(
            preview.started.elapsed() >= Duration::from_secs(38),
            |last| last.elapsed() >= Duration::from_secs(5),
        ) {
            self.stop_video(true);
        }
    }

    fn camera_in_use(&self) -> bool {
        self.video.is_some() || self.intercom_pending || self.intercom_monitoring
    }

    fn show_dashboard(&mut self) -> Result<(), String> {
        if let Screen::Commissioning(ui) = &self.screen {
            ui.hide().map_err(|error| error.to_string())?;
        }
        let ui = MainWindow::new().map_err(|error| error.to_string())?;
        ui.set_boot_version(ota::VERSION.into());
        ui.set_home_view("mixed".into());
        ui.set_color_scheme(
            self.settings
                .effective_color_scheme(self.dark_mode())
                .into(),
        );
        ui.set_increased_contrast(self.settings.effective_increased_contrast());
        ui.set_reduced_motion(self.settings.reduced_motion);
        ui.set_rooms_page(false);
        ui.set_network_link("wifi".into());
        ui.set_allow_forget(true);
        let notification_sender = self.ui_action_sender.clone();
        notifications::install(&ui, move |action| {
            let _ = notification_sender.send(dashboard::UiAction::Notification(action));
        });
        let orientation = self.ui_action_sender.clone();
        ui.on_set_orientation(move |choice| {
            let _ = orientation.send(dashboard::UiAction::Orientation(choice.to_string()));
        });
        let theme = self.ui_action_sender.clone();
        ui.on_set_theme(move |choice| {
            let _ = theme.send(dashboard::UiAction::Theme(choice.to_string()));
        });
        let language = self.ui_action_sender.clone();
        ui.on_toggle_language(move || {
            let _ = language.send(dashboard::UiAction::ToggleLanguage);
        });
        ui.on_forget_setup(|| {
            store::forget_all();
            board::restart();
        });
        for register in [
            Self::wire_room_selection as fn(&MainWindow, &Sender<dashboard::UiAction>),
            Self::wire_entities,
        ] {
            register(&ui, &self.ui_action_sender);
        }
        ui.show().map_err(|error| error.to_string())?;
        self.screen = Screen::Dashboard(ui);
        self.apply_orientation(self.orientation);
        self.render_dashboard_now();
        Ok(())
    }

    /// Sizes the logical screen for `orientation` and repaints everything; touches follow
    /// through `Orientation::to_logical` in `poll`.
    fn apply_orientation(&mut self, orientation: Orientation) {
        self.orientation = orientation;
        let (width, height) = orientation.logical_size(PANEL_WIDTH, PANEL_HEIGHT);
        self.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: self.scale_factor(),
        });
        self.window.set_size(PhysicalSize::new(width, height));
        match &self.screen {
            Screen::Commissioning(ui) => {
                ui.set_viewport_width(i32::try_from(width).unwrap_or(i32::MAX));
                ui.set_viewport_height(i32::try_from(height).unwrap_or(i32::MAX));
                ui.set_landscape(orientation.is_landscape());
            }
            Screen::Dashboard(ui) => {
                ui.set_orientation_landscape(orientation.is_landscape());
                ui.set_orientation_flipped(orientation.is_flipped());
            }
        }
        self.full_repaint = true;
        self.window.request_redraw();
    }

    /// How much larger the interface is drawn than the panel's pixels. The dashboard follows the
    /// setting from Home Assistant; the setup screens always use the panel as it is.
    fn scale_factor(&self) -> f32 {
        match self.screen {
            Screen::Dashboard(_) => f32::from(self.settings.ui_scale) / 100.0,
            Screen::Commissioning(_) => 1.0,
        }
    }

    /// Dark mode for the chosen theme; `automatic` follows Home Assistant's sun.
    fn dark_mode(&self) -> bool {
        let daylight = self
            .session
            .as_ref()
            .and_then(dashboard::Session::daylight)
            .or(self.last_daylight);
        presentation::dark_mode(&self.theme, daylight)
    }

    /// Applies what Home Assistant configured. Language, theme and orientation are also kept
    /// in the local keys the boot path reads, so they hold before Home Assistant answers after
    /// a restart; the stored settings themselves drive idle, brightness, home view, favorites,
    /// order, exclusions and details at start. The update settings are stored and acknowledged
    /// but belong to the update mechanism (M3).
    fn apply_settings(&mut self, applied: &njorun_app_core::settings::AppliedSettings) {
        let settings = &applied.settings;
        if self.intercom_requested && settings.intercom_camera != self.settings.intercom_camera {
            self.stop_intercom();
        }
        let german = settings.language == "de";
        if german != commissioning::is_german(&self.commissioning) {
            commissioning::set_german(&mut self.commissioning, german);
            store::save_language(german);
            self.clock_label.clear();
        }
        if self.theme != settings.theme {
            store::save_theme(&settings.theme);
            self.theme.clone_from(&settings.theme);
        }
        if let Some(next) = Orientation::from_key(&settings.orientation) {
            if next != self.orientation {
                store::save_orientation(next.key());
                self.apply_orientation(next);
            }
        }
        let scale_changed = self.settings.ui_scale != settings.ui_scale;
        self.settings = settings.clone();
        if scale_changed {
            self.apply_orientation(self.orientation);
        }
        // A new configuration ends any live backlight state: the display shows the setting.
        self.display.reset_live(board::uptime_ms());
        self.dashboard_dirty = true;
        log::info!(target: "app",
            "settings revision {} applied: {}, {}, {}, brightness {}%, idle {} s ({}), home view {}, camera motion {} at {}%",
            applied.revision, settings.language, settings.theme, settings.orientation,
            settings.brightness, settings.idle_timeout, settings.screensaver, settings.home_view,
            if settings.camera_motion_enabled { "on" } else { "off" },
            settings.camera_motion_sensitivity);
    }

    /// Sends the display output the idle policy asks for to the hardware, when it changed.
    /// Only the dashboard idles: setup screens stay lit.
    fn update_display(&mut self) {
        let now = board::uptime_ms();
        let dashboard = matches!(self.screen, Screen::Dashboard(_));
        if dashboard && self.camera_in_use() {
            self.display.activity(now);
        }
        let target = if dashboard {
            self.display.state(now, &self.settings)
        } else {
            DisplayState {
                is_off: false,
                brightness: self.settings.brightness,
                show_clock: false,
            }
        };
        self.camera_motion_sensitivity
            .store(self.settings.camera_motion_sensitivity, Ordering::Release);
        if target.is_off && self.display_state != Some(target) && self.camera_in_use() {
            self.stop_intercom();
        }
        let motion_armed = self.settings.camera_motion_enabled
            && dashboard
            && !self.camera_in_use()
            && self.display.motion_wake_armed(now, &self.settings);
        let was_armed = self
            .camera_monitor_enabled
            .swap(motion_armed, Ordering::Release);
        if was_armed != motion_armed {
            log::info!(target: "camera", "motion wake {}", if motion_armed { "armed" } else { "disarmed" });
        }
        if self.display_state == Some(target) {
            return;
        }
        if let Err(code) = board::backlight_set(target.brightness) {
            log::warn!(target: "app", "could not set the brightness: error {code}");
        }
        if let Screen::Dashboard(ui) = &self.screen {
            ui.set_show_clock(target.show_clock);
        }
        log::info!(target: "app", "display: brightness {}%{}{}",
            target.brightness,
            if target.is_off { ", off" } else { "" },
            if target.show_clock { ", clock" } else { "" });
        self.display_state = Some(target);
        self.report_backlight();
        self.dashboard_dirty = true;
    }

    fn process_camera_monitor(&mut self) {
        loop {
            match self.camera_monitor_events.try_recv() {
                Ok(CameraMonitorEvent::Sample(sample)) => {
                    if self.camera_last_ambient_log.elapsed() >= Duration::from_secs(60) {
                        log::info!(
                            target: "camera",
                            "relative ambient RAW8 min/mean/max {}/{}/{}, changed {} permille, residual x100 {}",
                            sample.raw_min,
                            sample.raw_mean,
                            sample.raw_max,
                            sample.changed_per_mille,
                            sample.residual_mean_x100,
                        );
                        self.camera_last_ambient_log = std::time::Instant::now();
                    }
                    let now = board::uptime_ms();
                    if sample.motion
                        && self.settings.camera_motion_enabled
                        && !self.camera_in_use()
                        && self.display.motion_wake_armed(now, &self.settings)
                    {
                        self.display.wake(now);
                        log::info!(
                            target: "camera",
                            "qualified motion woke display: changed {} permille, residual x100 {}, mean {}",
                            sample.changed_per_mille,
                            sample.residual_mean_x100,
                            sample.raw_mean,
                        );
                    }
                }
                Ok(CameraMonitorEvent::Failed(code)) => {
                    log::warn!(target: "camera", "motion monitor failed: error {code}");
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.camera_monitor_enabled.store(false, Ordering::Release);
                    break;
                }
            }
        }
    }

    /// Tells the management link what the display shows now (for the telemetry). Off reports
    /// the level the display returns to.
    fn report_backlight(&self) {
        let (Some(state), Some(session)) = (self.display_state, self.session.as_ref()) else {
            return;
        };
        session.backlight(njorun_app_core::live::Backlight {
            on: !state.is_off,
            brightness: if state.is_off {
                self.display.level(&self.settings)
            } else {
                state.brightness
            },
        });
    }

    /// Carries out a live command of Home Assistant (decision D6) and reports the outcome.
    fn run_live(&mut self, command: &njorun_app_core::live::Command) {
        use njorun_app_core::live::Action;
        let now = board::uptime_ms();
        match command.action.clone() {
            Action::Wake => {
                self.display.wake(now);
                self.update_display();
            }
            Action::Backlight { on, brightness } => {
                self.display.backlight(on, brightness, now);
                self.update_display();
            }
            Action::Audio(action) => {
                let queued = self
                    .audio
                    .as_ref()
                    .is_some_and(|audio| audio.execute(&command.command_id, action).is_ok());
                if !queued {
                    if let Some(session) = self.session.as_ref() {
                        session.live_done(command.command_id.clone(), false);
                    }
                }
                return;
            }
            Action::Video(_) => return, // The HA worker handles negotiated preview endpoints.
        }
        log::info!(target: "app", "live command {:?} carried out", command.action);
        if let Some(session) = self.session.as_ref() {
            session.live_done(command.command_id.clone(), true);
        }
    }

    /// Gives the first-run and connection screens the chosen theme.
    fn sync_commissioning_theme(&self) {
        if let Screen::Commissioning(ui) = &self.screen {
            ui.set_dark_mode(self.dark_mode());
        }
    }

    fn render_dashboard_now(&mut self) {
        self.dashboard_dirty = true;
        self.last_dashboard_render = std::time::Instant::now() - Duration::from_secs(1);
        self.render_dashboard();
    }

    fn wire_room_selection(ui: &MainWindow, sender: &Sender<dashboard::UiAction>) {
        let room = sender.clone();
        ui.on_room_selected(move |index| {
            let _ = room.send(dashboard::UiAction::SelectRoom(index));
        });
        let home = sender.clone();
        ui.on_go_home(move || {
            let _ = home.send(dashboard::UiAction::GoHome);
        });
        let rooms = sender.clone();
        ui.on_show_rooms(move || {
            let _ = rooms.send(dashboard::UiAction::ShowRooms);
        });
    }

    fn wire_entities(ui: &MainWindow, sender: &Sender<dashboard::UiAction>) {
        let activate = sender.clone();
        ui.on_activate_entity(move |id| {
            let _ = activate.send(dashboard::UiAction::Activate(id.to_string()));
        });
        let details = sender.clone();
        ui.on_request_details(move |id| {
            let _ = details.send(dashboard::UiAction::Details(id.to_string()));
        });
        let dismiss = sender.clone();
        let dismiss_window = ui.as_weak();
        ui.on_dismiss_details(move || {
            if let Some(ui) = dismiss_window.upgrade() {
                dashboard::control_adapter::invalidate_media_query(&ui);
            }
            let _ = dismiss.send(dashboard::UiAction::DismissDetails);
        });
        let keyboard_window = ui.as_weak();
        ui.on_virtual_key(move |key| {
            if let Some(ui) = keyboard_window.upgrade() {
                dashboard::control_adapter::virtual_key(&ui, key.as_str());
            }
        });
        let forms = sender.clone();
        let form_window = ui.as_weak();
        ui.on_control_submit(move |entity_id, key, fields| {
            match dashboard::control_adapter::form_argument(&fields) {
                Ok(argument) => {
                    let result = forms.send(dashboard::UiAction::Detail(
                        entity_id.to_string(),
                        format!("entity:{key}"),
                        argument.to_string(),
                    ));
                    if let Some(ui) = form_window.upgrade() {
                        ui.set_entity_error(
                            if result.is_err() {
                                "Could not send the action"
                            } else {
                                ""
                            }
                            .into(),
                        );
                    }
                }
                Err(error) => {
                    if let Some(ui) = form_window.upgrade() {
                        ui.set_entity_error(error.into());
                    }
                }
            }
        });
        let detail = sender.clone();
        ui.on_detail_action(move |entity_id, key, argument| {
            let _ = detail.send(dashboard::UiAction::Detail(
                entity_id.to_string(),
                key.to_string(),
                argument.to_string(),
            ));
        });
        let query = sender.clone();
        let query_window = ui.as_weak();
        ui.on_media_query(move |entity_id, key, argument, generation| {
            if query
                .send(dashboard::UiAction::MediaQuery(
                    entity_id.to_string(),
                    key.to_string(),
                    argument.to_string(),
                    generation,
                ))
                .is_err()
            {
                if let Some(ui) = query_window.upgrade() {
                    dashboard::control_adapter::media_query_error(
                        &ui,
                        entity_id.as_ref(),
                        generation,
                        "Could not queue the media query",
                    );
                }
            }
        });
        dashboard::control_adapter::install_media_navigation(ui);
    }

    fn render(&mut self) -> Result<(), String> {
        let started = std::time::Instant::now();
        let mut dirty = (0, 0);
        let rotation = match self.orientation.rotation_degrees() {
            90 => RenderingRotation::Rotate90,
            180 => RenderingRotation::Rotate180,
            270 => RenderingRotation::Rotate270,
            _ => RenderingRotation::NoRotation,
        };
        let full_repaint = std::mem::take(&mut self.full_repaint);
        let rendered = self.window.draw_if_needed(|renderer| {
            renderer.set_rendering_rotation(rotation);
            if full_repaint {
                // Switching the buffer type is the renderer's only way to drop its cache.
                renderer.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
                renderer.set_repaint_buffer_type(RepaintBufferType::ReusedBuffer);
            }
            let region = renderer.render_by_line(LineCopier {
                framebuffer: &mut *self.framebuffer,
                line: &mut self.line_buffer,
            });
            let size = region.bounding_box_size();
            dirty = (size.width, size.height);
        });
        if rendered {
            let drawn = started.elapsed();
            board::display_sync().map_err(|error| error.to_string())?;
            if drawn.as_millis() >= 120 {
                log::warn!(target: "app", "slow frame: dirty {}x{} drawn in {} ms",
                    dirty.0,
                    dirty.1,
                    drawn.as_millis()
                );
            }
        }
        Ok(())
    }

    fn poll(&mut self) -> Result<(), String> {
        let point = board::touch_read().map_err(|error| error.to_string())?;
        if point.pressed {
            let (x, y) = self.orientation.to_logical(
                u32::from(point.x),
                u32::from(point.y),
                PANEL_WIDTH,
                PANEL_HEIGHT,
            );
            // The interface may be drawn larger or smaller than the panel's pixels.
            let scale = self.scale_factor();
            #[allow(clippy::cast_precision_loss)]
            let position = LogicalPosition::new(x as f32 / scale, y as f32 / scale);
            let now = board::uptime_ms();
            self.last_touch_ms = now;
            if !self.pointer_pressed {
                // The first touch after the screen went idle only wakes it, release included.
                self.swallow_gesture = matches!(self.screen, Screen::Dashboard(_))
                    && self.display.touch(now, &self.settings) == TouchDisposition::WakeOnly;
            } else {
                self.display.activity(now);
            }
            if !self.swallow_gesture {
                self.dispatch_event(WindowEvent::PointerMoved { position });
                if !self.pointer_pressed {
                    self.dispatch_event(WindowEvent::PointerPressed {
                        position,
                        button: PointerEventButton::Left,
                    });
                }
            }
            self.pointer_position = position;
        } else if self.pointer_pressed {
            self.last_touch_ms = board::uptime_ms();
            if !self.swallow_gesture {
                self.dispatch_event(WindowEvent::PointerReleased {
                    position: self.pointer_position,
                    button: PointerEventButton::Left,
                });
            }
            self.swallow_gesture = false;
        }
        self.pointer_pressed = point.pressed;
        self.process_camera_monitor();
        self.process_audio();
        self.update_display();
        self.process_actions()?;
        self.update_wifi_list()?;
        self.process_session()?;
        self.process_ui_actions();
        if self.notifications.expire(board::uptime_ms()) {
            self.render_notifications();
        }
        if let Some(player) = &self.audio {
            player.apply(self.notifications.audio_tick(
                &self.settings.notification_audio,
                board::uptime_ms(),
                player.busy(),
            ));
        }
        slint::platform::update_timers_and_animations();
        self.render()
    }
}

const CAMERA_REFRESH: Duration = Duration::from_secs(3);
const MEDIA_CARD_THUMBNAIL: usize = usize::MAX;
/// The D1001 panel is natively portrait.
const PANEL_WIDTH: u32 = board::WIDTH as u32;
const PANEL_HEIGHT: u32 = board::HEIGHT as u32;
const UI_STACK_BYTES: usize = 28 * 1024;
const EFFECT_STACK_BYTES: usize = 24 * 1024;
/// Time between two scans of the Wi-Fi list while the user is choosing a network.
const WIFI_RESCAN_MS: u64 = 10_000;
/// Time without a touch before a changed Wi-Fi list is shown.
const WIFI_LIST_QUIET_MS: u64 = 1_000;

/// Saves every Rust panic so the next boot can report it, then lets the default hook print it.
fn install_crash_record() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|location| format!("{}:{}", location.file(), location.line()))
            .unwrap_or_default();
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|text| (*text).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        let thread = std::thread::current();
        let text = format!(
            "panic in {} at {location}: {message}",
            thread.name().unwrap_or("?")
        );
        board::crash_save(&text);
        log::error!(target: "panic", "{text}");
        default_hook(info);
    }));
}

/// Reports why the panel restarted; returns a short notice after a crash.
fn report_last_reset() -> Option<String> {
    let reason = board::reset_reason();
    let crash = board::crash_take();
    let unclean = !matches!(
        reason.as_str(),
        "power-on" | "software" | "USB" | "external" | "JTAG"
    );
    if unclean {
        log::warn!(target: "app", "last reset: {reason}");
    } else {
        log::info!(target: "app", "last reset: {reason}");
    }
    if let Some(crash) = &crash {
        log::error!(target: "app", "last crash: {crash}");
    }
    njorun_app_core::logging::is_crash_reset(&reason).then(|| crash.unwrap_or(reason))
}

fn main() -> ! {
    logging::init();
    install_crash_record();
    // The ESP-IDF main task's stack can land in slow LP SRAM; run the UI in a
    // regular thread whose stack is allocated from fast L2 RAM.
    let ui_thread = std::thread::Builder::new()
        .name("ui".to_owned())
        .stack_size(UI_STACK_BYTES)
        .spawn(|| {
            ui_main();
        });
    if let Err(error) = ui_thread {
        log::error!(target: "app", "UI thread failed: {error}");
    }
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn ui_main() -> ! {
    network_apply::init();
    uplink::start();
    let settings = Settings::default();
    let mut core = AppCore::default();
    core.set_connection(ConnectionStatus::Synchronizing);
    let dashboard = core.dashboard();

    log::info!(target: "app", "ESP-IDF v6.1; default settings valid: {}; dashboard empty: {}",
        settings.is_valid(&["portrait", "landscape"]),
        dashboard.is_empty(),
    );

    let saved = store::load();
    let orientation = store::orientation()
        .as_deref()
        .and_then(Orientation::from_key)
        .unwrap_or_default();
    let mut ui = match D1001Ui::new(orientation, saved.german.unwrap_or_default()) {
        Ok(ui) => {
            log::info!(target: "app", "commissioning UI ready");
            Some(ui)
        }
        Err(error) => {
            log::error!(target: "app", "commissioning UI failed: {error}");
            None
        }
    };
    if let Some(ui) = &ui {
        usb_setup::start(ui.action_sender.clone());
    }
    let crash_notice = report_last_reset();
    logging::set_sink(store::log_sink().as_deref());
    if let Some(identity) = store::identity() {
        match njorun_management::public_key(identity.private_key()) {
            Ok(public) => log::info!(
                target: "store",
                "tablet {} public key {}",
                identity.tablet_id(),
                njorun_management::encode_key(&public)
            ),
            Err(error) => log::error!(target: "store", "tablet public key unavailable: {error}"),
        }
    }
    let mut restoring = false;
    if let Some(ui) = &mut ui {
        if let Some(theme) =
            store::theme().filter(|theme| ["light", "dark", "automatic"].contains(&theme.as_str()))
        {
            ui.theme = theme;
        }
        ui.last_daylight = store::daylight();
        if let Some(applied) = store::applied_settings() {
            log::info!(target: "app", "using the stored settings of revision {}", applied.revision);
            ui.settings = applied.settings;
        }
        ui.sync_commissioning_theme();
        log::info!(target: "app", "theme {} (last sun report: {:?}), dark: {}",
            ui.theme, ui.last_daylight, ui.dark_mode());
        ui.setup_problem = saved.problem;
        ui.crash_notice = crash_notice;
        if let (Some(wifi), Some(session)) = (saved.wifi.clone(), saved.home_assistant.clone()) {
            log::info!(target: "app", "restoring saved setup for {}", wifi.ssid);
            match ui.begin_restore(wifi, session) {
                Ok(()) => restoring = true,
                Err(error) => log::warn!(target: "app", "restore could not start: {error}"),
            }
        }
    }
    // A tablet that never had a theme chosen asks once (plan 006 N1), unless it restores a setup.
    if !restoring && store::theme().is_none() {
        if let Some(ui) = &mut ui {
            if let Err(error) = ui.show_theme_page() {
                log::warn!(target: "app", "theme page could not be shown: {error}");
            }
        }
    }
    let mut wifi_results = None;
    if !restoring {
        let (wifi_sender, receiver) = channel();
        let wifi_thread = std::thread::Builder::new()
            .name("wifi-scan".to_owned())
            .stack_size(16 * 1024)
            .spawn(move || {
                let _ = wifi_sender.send(board::scan_wifi());
            });
        if let Err(error) = wifi_thread {
            log::error!(target: "wifi", "Wi-Fi scan task failed: {error}");
        }
        if let Some(ui) = &mut ui {
            ui.wifi_scan_started();
        }
        wifi_results = Some(receiver);
    }
    loop {
        if let Some(receiver) = &wifi_results {
            match receiver.try_recv() {
                Ok(Ok(networks)) => {
                    let (free, largest) = board::internal_heap();
                    log::info!(target: "wifi", "Wi-Fi scan found {} networks, internal heap free {free} largest {largest}",
                        networks.len()
                    );
                    for network in &networks {
                        log::debug!(target: "wifi", "Wi-Fi: {:?}, RSSI {}, password required: {}",
                            network.ssid, network.rssi, network.password_required
                        );
                    }
                    if let Some(ui) = &mut ui {
                        if let Err(error) = ui.set_wifi_networks(networks) {
                            log::warn!(target: "app", "commissioning UI update failed: {error}");
                        }
                    }
                    wifi_results = None;
                }
                Ok(Err(error)) => {
                    log::warn!(target: "wifi", "Wi-Fi scan failed: {error}");
                    if let Some(ui) = &mut ui {
                        ui.wifi_scan_settled();
                    }
                    wifi_results = None;
                }
                Err(TryRecvError::Disconnected) => {
                    log::warn!(target: "wifi", "Wi-Fi scan task disconnected");
                    if let Some(ui) = &mut ui {
                        ui.wifi_scan_settled();
                    }
                    wifi_results = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(ui) = &mut ui {
            if let Err(error) = ui.poll() {
                log::warn!(target: "app", "touch poll failed: {error}");
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
