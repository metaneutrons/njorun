//! Tiny RGB565 renderer shared by firmware and host visual qualification.
use crate::Release;
const WIDTH: usize = 800;
const FONT: &[u8] = include_bytes!("../assets/font.bin");
const LOGO: &[u8] = include_bytes!("../assets/logo.rgb565");
pub struct Canvas<'a> {
    pub pixels: &'a mut [u16],
}
impl Canvas<'_> {
    pub fn rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: u16) {
        for row in y..(y + h).min(1280) {
            for col in x..(x + w).min(WIDTH) {
                self.pixels[row * WIDTH + col] = color;
            }
        }
    }
    pub fn text(&mut self, x: usize, y: usize, text: &str, scale: usize) {
        for (i, c) in text.bytes().take(56 / scale.max(1)).enumerate() {
            let c = if (32..127).contains(&c) { c } else { b'?' };
            for row in 0..22 {
                for col in 0..12 {
                    if FONT[(c - 32) as usize * 264 + row * 12 + col] != 0 {
                        self.rect(
                            x + (i * 12 + col) * scale,
                            y + row * scale,
                            scale,
                            scale,
                            0xefbf,
                        );
                    }
                }
            }
        }
    }
    pub fn show(&mut self, status: &str, releases: &[Release], confirm: bool) {
        self.pixels.fill(0x08e4);
        for y in 0..96 {
            for x in 0..96 {
                let i = (y * 96 + x) * 2;
                self.pixels[(32 + y) * WIDTH + 32 + x] = u16::from_le_bytes([LOGO[i], LOGO[i + 1]]);
            }
        }
        self.text(156, 42, "NJORUN RECOVERY", 2);
        self.text(156, 94, "MEASUREMENT PROTOTYPE", 1);
        for (i, line) in status.lines().take(4).enumerate() {
            self.text(32, 160 + i * 28, line, 1);
        }
        self.text(
            32,
            296,
            if confirm {
                "TAP AGAIN TO CONFIRM INSTALL"
            } else {
                "SELECT A GITHUB RELEASE"
            },
            1,
        );
        for (i, r) in releases.iter().take(6).enumerate() {
            self.rect(24, 350 + i * 120, 752, 100, 0x1988);
            self.text(48, 380 + i * 120, &r.tag, 2);
        }
        self.rect(24, 1090, 752, 96, 0x1988);
        self.text(48, 1120, "RETRY / RELOAD", 2);
        self.text(32, 1220, "Wi-Fi from main system; no HA required", 1);
    }
}
