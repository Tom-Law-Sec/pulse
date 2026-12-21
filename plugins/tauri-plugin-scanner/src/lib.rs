//! Barcode scanner: opens a full-screen camera view and returns the first code it reads:
//! EAN/UPC for food, or a QR code for hub pairing. CameraX + ZXing core on Android; no Google
//! Play Services or ML Kit.

use serde::{Deserialize, Serialize};
use tauri::{
    Manager, Runtime,
    plugin::{Builder, TauriPlugin},
};

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
#[derive(Deserialize)]
struct ScanResponse {
    code: Option<String>,
}

/// What to look for.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// EAN-13, EAN-8, UPC-A, UPC-E.
    Product,
    Qr,
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
#[derive(Serialize)]
struct ScanArgs {
    mode: Mode,
}

#[cfg(target_os = "android")]
pub struct Scanner<R: Runtime>(tauri::plugin::PluginHandle<R>);

#[cfg(not(target_os = "android"))]
pub struct Scanner<R: Runtime>(std::marker::PhantomData<fn() -> R>);

impl<R: Runtime> Scanner<R> {
    /// Blocks until the user scans a code (`Some`) or closes the camera (`None`).
    /// Call it off the main thread.
    #[cfg(target_os = "android")]
    pub fn scan(&self, mode: Mode) -> Result<Option<String>, String> {
        self.0
            .run_mobile_plugin::<ScanResponse>("scan", ScanArgs { mode })
            .map(|r| r.code)
            .map_err(|e| e.to_string())
    }

    // shortcut: no desktop backend; Pulse only ships on Android
    #[cfg(not(target_os = "android"))]
    pub fn scan(&self, _mode: Mode) -> Result<Option<String>, String> {
        Err("The camera scanner is only available on Android.".into())
    }
}

pub trait ScannerExt<R: Runtime> {
    fn scanner(&self) -> &Scanner<R>;
}

impl<R: Runtime, T: Manager<R>> ScannerExt<R> for T {
    fn scanner(&self) -> &Scanner<R> {
        self.state::<Scanner<R>>().inner()
    }
}

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("scanner")
        .setup(|app, _api| {
            #[cfg(target_os = "android")]
            let s = Scanner(_api.register_android_plugin("dev.pulse.scanner", "ScannerPlugin")?);
            #[cfg(not(target_os = "android"))]
            let s = Scanner::<R>(std::marker::PhantomData);
            app.manage(s);
            Ok(())
        })
        .build()
}
