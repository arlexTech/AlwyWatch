// SPDX-License-Identifier: AGPL-3.0-or-later
//! The screen's backlight, for the player's slide up or down on the left half of the picture
//! (touch screens, as in VLC and the Android app).
//!
//! Linux: read from /sys/class/backlight, set through logind's `SetBrightness` on the caller's
//! session (no root and no udev rule: logind lets the session's own user change it). Windows:
//! WMI's `WmiMonitorBrightness` through PowerShell (a built-in panel only; there is no plain
//! Win32 call for it). Without a backlight (a desktop monitor, or nothing answers), the player
//! dims the picture itself instead.
//!
//! Changes are applied by one worker thread that only keeps the latest level, so a fast slide
//! never queues up calls. The level from before the first change is put back when the player
//! closes, as Android does with its window brightness.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};

struct Backlight {
    tx: Mutex<Sender<f32>>,
    /// The level now (0..1), as last read or set; None: unknown or no backlight.
    level: Mutex<Option<f32>>,
    /// The level before the player changed it, put back when it closes.
    before: Mutex<Option<f32>>,
}

fn shared() -> &'static Backlight {
    static B: OnceLock<Backlight> = OnceLock::new();
    B.get_or_init(|| {
        let (tx, rx) = channel();
        let b = Backlight {
            tx: Mutex::new(tx),
            level: Mutex::new(None),
            before: Mutex::new(None),
        };
        let _ = std::thread::Builder::new()
            .name("backlight".into())
            .spawn(move || worker(rx));
        b
    })
}

/// Looks the backlight up ahead (Windows asks PowerShell, which takes a moment), so the first
/// slide has it.
pub fn warm() {
    let _ = shared().tx.lock().map(|t| t.send(-1.0));
}

/// The level now (0..1), or None when there is no backlight to set (the player dims instead).
pub fn current() -> Option<f32> {
    *shared().level.lock().ok()?
}

/// Sets the level (0..1); the first change of a player session remembers the one before.
pub fn set(level: f32) {
    let b = shared();
    let level = level.clamp(0.0, 1.0);
    if let (Ok(mut before), Ok(mut now)) = (b.before.lock(), b.level.lock()) {
        if before.is_none() {
            *before = *now;
        }
        *now = Some(level);
    }
    let _ = b.tx.lock().map(|t| t.send(level));
}

/// The player closed: the level from before its first change comes back.
pub fn restore() {
    let b = shared();
    let Some(before) = b.before.lock().ok().and_then(|mut x| x.take()) else {
        return;
    };
    if let Ok(mut now) = b.level.lock() {
        *now = Some(before);
    }
    let _ = b.tx.lock().map(|t| t.send(before));
}

/// Applies the latest level asked (negative: only read it).
fn worker(rx: Receiver<f32>) {
    let mut dev = imp::Device::find();
    while let Ok(mut level) = rx.recv() {
        // A slide sends many: only the last one matters.
        while let Ok(l) = rx.try_recv() {
            level = if l < 0.0 && level >= 0.0 { level } else { l };
        }
        let Some(d) = dev.as_mut() else {
            continue;
        };
        if level < 0.0 {
            let read = d.read();
            if let Ok(mut now) = shared().level.lock()
                && now.is_none()
            {
                *now = read;
            }
        } else if let Err(e) = d.write(level) {
            eprintln!("[backlight] {e}");
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::path::{Path, PathBuf};
    use zbus::blocking::Connection;

    pub struct Device {
        name: String,
        dir: PathBuf,
        max: u32,
        bus: Option<Connection>,
    }

    fn number(p: &Path) -> Option<u32> {
        std::fs::read_to_string(p).ok()?.trim().parse().ok()
    }

    impl Device {
        /// The panel's backlight: firmware first, then platform, then raw (the kernel's own
        /// advice for picking among several).
        pub fn find() -> Option<Self> {
            let mut best: Option<(u8, PathBuf)> = None;
            for e in std::fs::read_dir("/sys/class/backlight").ok()?.flatten() {
                let dir = e.path();
                let kind = std::fs::read_to_string(dir.join("type")).unwrap_or_default();
                let rank = match kind.trim() {
                    "firmware" => 0,
                    "platform" => 1,
                    _ => 2,
                };
                if best.as_ref().is_none_or(|(r, _)| rank < *r) {
                    best = Some((rank, dir));
                }
            }
            let dir = best?.1;
            let max = number(&dir.join("max_brightness")).filter(|m| *m > 0)?;
            let name = dir.file_name()?.to_string_lossy().into_owned();
            Some(Self {
                name,
                dir,
                max,
                bus: None,
            })
        }

        pub fn read(&self) -> Option<f32> {
            Some(number(&self.dir.join("brightness"))? as f32 / self.max as f32)
        }

        pub fn write(&mut self, level: f32) -> Result<(), String> {
            if self.bus.is_none() {
                self.bus = Some(Connection::system().map_err(|e| e.to_string())?);
            }
            let bus = self.bus.as_ref().ok_or("no system bus")?;
            // Never quite off: a black panel would leave nothing to slide back with.
            let value = ((level * self.max as f32).round() as u32).max(1);
            bus.call_method(
                Some("org.freedesktop.login1"),
                "/org/freedesktop/login1/session/auto",
                Some("org.freedesktop.login1.Session"),
                "SetBrightness",
                &("backlight", self.name.as_str(), value),
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    /// No console window flashing up for each call.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    pub struct Device;

    fn powershell(script: &str) -> Option<String> {
        let out = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    impl Device {
        pub fn find() -> Option<Self> {
            Some(Self)
        }

        pub fn read(&self) -> Option<f32> {
            let s = powershell(
                "(Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightness -ErrorAction Stop | Select-Object -First 1).CurrentBrightness",
            )?;
            Some(s.parse::<f32>().ok()? / 100.0)
        }

        pub fn write(&mut self, level: f32) -> Result<(), String> {
            let value = ((level * 100.0).round() as u32).max(1);
            powershell(&format!(
                "Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightnessMethods -ErrorAction Stop | Invoke-CimMethod -MethodName WmiSetBrightness -Arguments @{{Timeout=0;Brightness={value}}} | Out-Null"
            ))
            .map(|_| ())
            .ok_or_else(|| "WmiSetBrightness failed".to_owned())
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod imp {
    pub struct Device;
    impl Device {
        pub fn find() -> Option<Self> {
            None
        }
        pub fn read(&self) -> Option<f32> {
            None
        }
        pub fn write(&mut self, _: f32) -> Result<(), String> {
            Ok(())
        }
    }
}
