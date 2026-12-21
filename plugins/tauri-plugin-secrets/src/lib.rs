//! Android Keystore-backed secrets. Rust-only API: nothing here is callable from the webview.

use serde::{Deserialize, Serialize};
use tauri::{
    Manager, Runtime,
    plugin::{Builder, TauriPlugin},
};

#[derive(Serialize)]
struct KeyArgs<'a> {
    key: &'a str,
}

#[derive(Serialize)]
struct SetArgs<'a> {
    key: &'a str,
    value: &'a str,
}

#[derive(Deserialize)]
struct GetResponse {
    value: Option<String>,
}

#[cfg(target_os = "android")]
pub struct Secrets<R: Runtime>(tauri::plugin::PluginHandle<R>);

#[cfg(not(target_os = "android"))]
pub struct Secrets<R: Runtime>(std::marker::PhantomData<fn() -> R>);

pub type Result<T> = std::result::Result<T, String>;

impl<R: Runtime> Secrets<R> {
    pub fn set(&self, key: &str, value: &str) -> Result<()> {
        self.call::<serde::de::IgnoredAny>("set", SetArgs { key, value })
            .map(|_| ())
    }

    pub fn get(&self, key: &str) -> Result<Option<String>> {
        self.call::<GetResponse>("get", KeyArgs { key })
            .map(|r| r.value)
    }

    pub fn delete(&self, key: &str) -> Result<()> {
        self.call::<serde::de::IgnoredAny>("delete", KeyArgs { key })
            .map(|_| ())
    }

    #[cfg(target_os = "android")]
    fn call<T: serde::de::DeserializeOwned>(&self, cmd: &str, args: impl Serialize) -> Result<T> {
        self.0
            .run_mobile_plugin(cmd, args)
            .map_err(|e| e.to_string())
    }

    // shortcut: no desktop backend; Pulse only ships on Android in v1
    #[cfg(not(target_os = "android"))]
    fn call<T: serde::de::DeserializeOwned>(&self, _cmd: &str, _args: impl Serialize) -> Result<T> {
        Err("secure storage is only available on Android".into())
    }
}

pub trait SecretsExt<R: Runtime> {
    fn secrets(&self) -> &Secrets<R>;
}

impl<R: Runtime, T: Manager<R>> SecretsExt<R> for T {
    fn secrets(&self) -> &Secrets<R> {
        self.state::<Secrets<R>>().inner()
    }
}

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("secrets")
        .setup(|app, _api| {
            #[cfg(target_os = "android")]
            let s = Secrets(_api.register_android_plugin("dev.pulse.secrets", "SecretsPlugin")?);
            #[cfg(not(target_os = "android"))]
            let s = Secrets::<R>(std::marker::PhantomData);
            app.manage(s);
            Ok(())
        })
        .build()
}
