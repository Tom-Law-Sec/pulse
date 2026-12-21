//! Typed bridge to Tauri commands. The only place the UI talks to Rust.

use serde::{Serialize, de::DeserializeOwned};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    // Requires `app.withGlobalTauri: true` in tauri.conf.json.
    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "core"], js_name = invoke, catch)]
    async fn invoke_raw(cmd: &str, args: JsValue) -> Result<JsValue, JsValue>;
}

/// Call a command with serde args; errors come back as user-facing strings.
pub async fn call<A: Serialize, T: DeserializeOwned>(cmd: &str, args: &A) -> Result<T, String> {
    let args = serde_wasm_bindgen::to_value(args).map_err(|e| e.to_string())?;
    let v = invoke_raw(cmd, args).await.map_err(|e| {
        e.as_string()
            .unwrap_or_else(|| "The app couldn't complete that action.".into())
    })?;
    serde_wasm_bindgen::from_value(v).map_err(|e| e.to_string())
}

/// Commands without arguments.
pub async fn call0<T: DeserializeOwned>(cmd: &str) -> Result<T, String> {
    call(cmd, &()).await
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "core"], js_name = Channel)]
    type JsChannel;
    #[wasm_bindgen(constructor, js_namespace = ["window", "__TAURI__", "core"], js_class = "Channel")]
    fn new() -> JsChannel;
    #[wasm_bindgen(method, setter)]
    fn set_onmessage(this: &JsChannel, f: &js_sys::Function);
}

/// Keeps a stream's message handler alive; drop it once the stream is done.
pub struct Stream(#[allow(dead_code)] Closure<dyn FnMut(JsValue)>);

/// Call a command that streams events back through a Tauri channel passed as `on_event`.
pub async fn stream<A: Serialize, E: DeserializeOwned + 'static>(
    cmd: &str,
    args: &A,
    mut on_event: impl FnMut(E) + 'static,
) -> Result<Stream, String> {
    let ch = JsChannel::new();
    let cb = Closure::<dyn FnMut(JsValue)>::new(move |v: JsValue| {
        if let Ok(e) = serde_wasm_bindgen::from_value(v) {
            on_event(e);
        }
    });
    ch.set_onmessage(cb.as_ref().unchecked_ref());
    // A plain object (not a JS Map), so the channel can be added as a property.
    let args = args
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .map_err(|e| e.to_string())?;
    js_sys::Reflect::set(&args, &"on_event".into(), &ch).map_err(|_| "bad args".to_string())?;
    invoke_raw(cmd, args).await.map_err(|e| {
        e.as_string()
            .unwrap_or_else(|| "The app couldn't complete that action.".into())
    })?;
    Ok(Stream(cb))
}
