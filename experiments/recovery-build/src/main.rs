//! Size/architecture probe only. No board is flashed by build.sh.
#[cfg(not(target_os = "espidf"))]
fn main() {}
#[cfg(target_os = "espidf")]
fn main() {
    device::run();
}

#[cfg(target_os = "espidf")]
mod device {
    use esp_idf_sys::{self as sys, board};
    use njorun_recovery_probe::{
        LAYOUT, MAX_CATALOG, RELEASES, Release,
        firmware::{self, ImageCheck, Request, TrustedKeys, Verified},
    };
    use std::{
        ffi::{CStr, CString},
        sync::mpsc,
        thread,
        time::{Duration, SystemTime, UNIX_EPOCH},
    };
    enum Event {
        Status(String),
        Catalog(Vec<Release>),
        Verified(Release, Verified),
        Done,
    }
    fn check(code: i32) -> Result<(), String> {
        if code == 0 {
            Ok(())
        } else {
            Err(format!("Device error {code}"))
        }
    }

    // Direct read-only NVS access: do not use the main app's helper, which can erase
    // incompatible NVS. Recovery must leave credentials and pairing intact on errors.
    fn saved(key: &CStr, maximum: usize) -> Result<String, String> {
        unsafe {
            check(sys::nvs_flash_init())?;
            let mut handle = 0;
            check(sys::nvs_open(
                c"njorun".as_ptr(),
                sys::nvs_open_mode_t_NVS_READONLY,
                &mut handle,
            ))?;
            let mut bytes = vec![0_u8; maximum];
            let mut length = bytes.len();
            let result =
                sys::nvs_get_str(handle, key.as_ptr(), bytes.as_mut_ptr().cast(), &mut length);
            sys::nvs_close(handle);
            check(result)?;
            if length == 0 || length > maximum {
                return Err("Invalid saved Wi-Fi data".into());
            }
            bytes.truncate(length - 1);
            String::from_utf8(bytes).map_err(|_| "Invalid saved Wi-Fi data".into())
        }
    }
    fn connect() -> Result<(), String> {
        let ssid = CString::new(saved(c"wifi_ssid", 33)?).map_err(|_| "Invalid SSID")?;
        let pass = CString::new(saved(c"wifi_pass", 65).unwrap_or_default())
            .map_err(|_| "Invalid password")?;
        // The size probe uses DHCP; static addressing is an explicit prototype limitation.
        unsafe {
            check(board::njorun_d1001_wifi_connect(
                ssid.as_ptr(),
                pass.as_ptr(),
                std::ptr::null(),
            ))?;
        }
        for _ in 0..30 {
            if SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                > 1_735_689_600
            {
                return Ok(());
            }
            thread::sleep(Duration::from_secs(1));
        }
        Err("Clock not synchronized; TLS unavailable".into())
    }
    struct Http;
    impl Http {
        fn open(url: &str) -> Result<Self, String> {
            let url = CString::new(url).map_err(|_| "Invalid release URL")?;
            unsafe {
                check(board::recovery_http_open(url.as_ptr()))?;
            }
            Ok(Self)
        }
        fn read(&self, buf: &mut [u8]) -> Result<usize, String> {
            let n = unsafe { board::recovery_http_read(buf.as_mut_ptr(), buf.len()) };
            usize::try_from(n).map_err(|_| "Download interrupted".into())
        }
    }
    impl Drop for Http {
        fn drop(&mut self) {
            unsafe {
                board::recovery_http_close();
            }
        }
    }
    fn get(url: &str, max: usize) -> Result<Vec<u8>, String> {
        let http = Http::open(url)?;
        let mut bytes = Vec::new();
        let mut buf = [0; 2048];
        loop {
            let n = http.read(&mut buf)?;
            if n == 0 {
                return Ok(bytes);
            }
            if bytes.len() + n > max {
                return Err("Release metadata too large".into());
            }
            bytes.extend_from_slice(&buf[..n]);
        }
    }
    fn verify(release: &Release) -> Result<Verified, String> {
        let manifest = get(&release.manifest, firmware::MAX_MANIFEST_BYTES)?;
        let signature = get(&release.signature, firmware::MAX_SIGNATURE_BYTES)?;
        let keys = TrustedKeys::embedded().map_err(|e| e.to_string())?;
        let verified = firmware::verify_manifest(
            &manifest,
            &signature,
            &keys,
            &Request {
                board: "d1001",
                hardware_revision: "1",
                channel: None,
            },
        )
        .map_err(|e| e.to_string())?;
        if release.tag.trim_start_matches('v') != verified.version {
            return Err("Release tag differs from signed version".into());
        }
        if !release
            .assets
            .iter()
            .any(|(name, _)| name == &verified.app.name)
        {
            return Err("Signed application is missing".into());
        }
        Ok(verified)
    }
    // The write path is linked and measured, but the measurement table intentionally has
    // no main partition. Therefore no selection in this probe can erase an app.
    fn install(release: &Release, verified: &Verified) -> Result<(), String> {
        use sha2::{Digest, Sha256};
        if verified.partition_layout != LAYOUT {
            return Err("Different layout; recovery prototype cannot migrate partitions".into());
        }
        let hash = Sha256::digest(include_bytes!("../partitions.recovery.csv"));
        let expected = hash.iter().map(|v| format!("{v:02x}")).collect::<String>();
        if verified.partition_table_sha256 != expected {
            return Err("Partition table digest mismatch".into());
        }
        let slot = unsafe { sys::esp_partition_find_first(0, 0xff, c"main".as_ptr()) };
        let running = unsafe { sys::esp_ota_get_running_partition() };
        if slot.is_null() || running.is_null() || unsafe { (*slot).address == (*running).address } {
            return Err("No separate main slot; measurement image never writes flash".into());
        }
        let capacity = unsafe { (*slot).size } as u64;
        let mut image = ImageCheck::new(verified.app.size, &verified.app.sha256, capacity)
            .map_err(|e| e.to_string())?;
        let url = &release
            .assets
            .iter()
            .find(|(name, _)| name == &verified.app.name)
            .ok_or("Missing application")?
            .1;
        let http = Http::open(url)?;
        let mut handle = 0;
        unsafe {
            check(sys::esp_ota_begin(
                slot,
                verified.app.size as usize,
                &mut handle,
            ))?;
        }
        let transfer = (|| {
            let mut buf = [0; 2048];
            loop {
                let n = http.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                image.update(&buf[..n]).map_err(|e| e.to_string())?;
                unsafe {
                    check(sys::esp_ota_write(handle, buf.as_ptr().cast(), n))?;
                }
            }
            image.finish().map_err(|e| e.to_string())
        })();
        if let Err(e) = transfer {
            unsafe {
                sys::esp_ota_abort(handle);
            }
            return Err(e);
        }
        unsafe {
            check(sys::esp_ota_end(handle))?;
            check(sys::esp_ota_set_boot_partition(slot))?;
            sys::esp_restart();
        }
    }

    struct Screen {
        pixels: &'static mut [u16],
    }
    impl Screen {
        fn new() -> Result<Self, String> {
            let mut ptr = std::ptr::null_mut();
            let mut count = 0;
            unsafe {
                check(board::njorun_d1001_display_init(&mut ptr, &mut count))?;
                check(board::njorun_d1001_touch_init())?;
            }
            if count != 800 * 1280 || ptr.is_null() {
                return Err("Unexpected framebuffer".into());
            }
            Ok(Self {
                pixels: unsafe { std::slice::from_raw_parts_mut(ptr, count) },
            })
        }
        fn show(&mut self, status: &str, releases: &[Release], confirm: bool) {
            njorun_recovery_probe::display::Canvas {
                pixels: self.pixels,
            }
            .show(status, releases, confirm);
            unsafe {
                let _ = board::njorun_d1001_display_sync();
                let _ = board::njorun_d1001_backlight_set(65);
            }
        }
    }

    fn spawn(tx: mpsc::Sender<Event>, work: impl FnOnce() + Send + 'static) {
        if thread::Builder::new()
            .name("recovery-network".into())
            .stack_size(24 * 1024)
            .spawn(work)
            .is_err()
        {
            let _ = tx.send(Event::Status("Could not start network worker".into()));
        }
    }
    fn load(tx: mpsc::Sender<Event>) {
        spawn(tx.clone(), move || {
            let result = (|| {
                connect()?;
                let bytes = get(RELEASES, MAX_CATALOG)?;
                let releases = njorun_recovery_probe::catalog(&bytes)?;
                tx.send(Event::Catalog(releases))
                    .map_err(|_| "UI ended".to_string())
            })();
            if let Err(e) = result {
                let _ = tx.send(Event::Status(e));
            }
        });
    }
    pub fn run() {
        sys::link_patches();
        let mut screen = match Screen::new() {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Recovery: {e}");
                loop {
                    thread::sleep(Duration::from_secs(1));
                }
            }
        };
        let (tx, rx) = mpsc::channel();
        let mut releases = Vec::new();
        let mut selected: Option<(Release, Verified)> = None;
        let mut status = "Connecting using saved Wi-Fi...".to_owned();
        let mut busy = true;
        let mut pressed = false;
        screen.show(&status, &releases, false);
        load(tx.clone());
        loop {
            while let Ok(event) = rx.try_recv() {
                match event {
                    Event::Status(s) => {
                        status = s;
                        busy = false;
                        selected = None;
                    }
                    Event::Catalog(r) => {
                        releases = r;
                        status = if releases.is_empty() {
                            "No signed-release candidates found".into()
                        } else {
                            "Select a version to verify its signature".into()
                        };
                        busy = false;
                        selected = None;
                    }
                    Event::Verified(r, v) => {
                        status = format!(
                            "Signature valid: {}\nLayout: {}\nConfirm only with a compatible main slot",
                            v.version, v.partition_layout
                        );
                        selected = Some((r, v));
                        busy = false;
                    }
                    Event::Done => {
                        status = "Installation finished".into();
                        busy = false;
                    }
                }
                screen.show(&status, &releases, selected.is_some());
            }
            let mut point = board::njorun_d1001_touch_point_t::default();
            if unsafe { board::njorun_d1001_touch_read(&mut point) } == 0 {
                if point.pressed && !pressed && !busy {
                    let y = point.y as usize;
                    if (1090..1186).contains(&y) {
                        busy = true;
                        status = "Connecting / refreshing releases...".into();
                        selected = None;
                        load(tx.clone());
                    } else if (350..1070).contains(&y) {
                        let index = (y - 350) / 120;
                        if let Some(release) = releases.get(index).cloned() {
                            busy = true;
                            let tx = tx.clone();
                            if selected.as_ref().is_some_and(|(r, _)| r.tag == release.tag) {
                                let (r, v) = selected.take().unwrap();
                                status = "Verifying image / installing...".into();
                                spawn(tx.clone(), move || {
                                    let event = match install(&r, &v) {
                                        Ok(()) => Event::Done,
                                        Err(e) => Event::Status(e),
                                    };
                                    let _ = tx.send(event);
                                });
                            } else {
                                selected = None;
                                status = "Downloading and checking signed manifest...".into();
                                spawn(tx.clone(), move || {
                                    let event = match verify(&release) {
                                        Ok(v) => Event::Verified(release, v),
                                        Err(e) => Event::Status(e),
                                    };
                                    let _ = tx.send(event);
                                });
                            }
                        }
                    }
                    screen.show(&status, &releases, selected.is_some());
                }
                pressed = point.pressed;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}
