//! `cargo run -p licences` writes `crates/pulse-ui/licences.json`; `-- --check` fails if it is
//! out of date (run by `scripts/check.sh`).
//!
//! Only crates that ship: normal (not dev or build) dependencies of `pulse-app` for the Android
//! targets and of `pulse-ui` for wasm32, minus this workspace's own crates.

use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

const OUT: &str = "crates/pulse-ui/licences.json";

/// Android libraries from Pulse's own plugins, which `cargo metadata` can't see.
/// Keep in step with `plugins/*/android/build.gradle.kts`.
/// shortcut: the scanner's Gradle deps only, not Tauri's own AndroidX ones; list those once the audit tool reads Gradle.
const ANDROID: [(&str, &str, &str); 3] = [
    ("androidx.camera (CameraX)", "1.4.2", "Apache-2.0"),
    ("androidx.work:work-runtime-ktx", "2.10.1", "Apache-2.0"),
    ("com.google.zxing:core", "3.5.3", "Apache-2.0"),
];

/// Bundled assets and design work that aren't code dependencies.
const ASSETS: [(&str, &str, &str); 3] = [
    ("Geist (font, vercel/geist-font)", "1.10.0", "OFL-1.1"),
    ("Geist Mono (font, vercel/geist-font)", "1.10.0", "OFL-1.1"),
    (
        "unslop by Damir Sokolovsky (@heydamir), UI method",
        "896748a",
        "CC-BY-4.0",
    ),
];

#[derive(Serialize, PartialEq, Eq, PartialOrd, Ord)]
struct Entry {
    name: String,
    version: String,
    license: String,
}

fn metadata(target: &str) -> Result<Value, String> {
    let out = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args([
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--filter-platform",
            target,
        ])
        .output()
        .map_err(|e| format!("cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())
}

/// Package ids reachable from `root` through normal dependencies only.
fn shipped(meta: &Value, root: &str, into: &mut BTreeMap<String, Entry>) -> Result<(), String> {
    let pkgs: BTreeMap<&str, &Value> = meta["packages"]
        .as_array()
        .ok_or("no packages")?
        .iter()
        .filter_map(|p| Some((p["id"].as_str()?, p)))
        .collect();
    let members: BTreeSet<&str> = meta["workspace_members"]
        .as_array()
        .ok_or("no members")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let nodes: BTreeMap<&str, &Value> = meta["resolve"]["nodes"]
        .as_array()
        .ok_or("no resolve graph")?
        .iter()
        .filter_map(|n| Some((n["id"].as_str()?, n)))
        .collect();
    let start = pkgs
        .iter()
        .find(|(_, p)| p["name"] == root)
        .map(|(id, _)| *id)
        .ok_or(format!("{root} not found"))?;
    let (mut seen, mut stack) = (BTreeSet::new(), vec![start]);
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        if !members.contains(id) {
            let p = pkgs[id];
            let e = Entry {
                name: p["name"].as_str().unwrap_or_default().into(),
                version: p["version"].as_str().unwrap_or_default().into(),
                license: p["license"].as_str().unwrap_or("see crate").into(),
            };
            into.insert(format!("{} {}", e.name, e.version), e);
        }
        for dep in nodes[id]["deps"].as_array().into_iter().flatten() {
            let normal = dep["dep_kinds"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|k| k["kind"].is_null());
            if let (true, Some(d)) = (normal, dep["pkg"].as_str()) {
                stack.push(d);
            }
        }
    }
    Ok(())
}

fn main() {
    let check = std::env::args().any(|a| a == "--check");
    let run = || -> Result<String, String> {
        let mut all = BTreeMap::new();
        for t in ["x86_64-linux-android", "aarch64-linux-android"] {
            shipped(&metadata(t)?, "pulse-app", &mut all)?;
        }
        shipped(&metadata("wasm32-unknown-unknown")?, "pulse-ui", &mut all)?;
        for (name, version, license) in ANDROID {
            let e = Entry {
                name: name.into(),
                version: version.into(),
                license: license.into(),
            };
            all.insert(format!("android:{name}"), e);
        }
        for (name, version, license) in ASSETS {
            let e = Entry {
                name: name.into(),
                version: version.into(),
                license: license.into(),
            };
            all.insert(format!("asset:{name}"), e);
        }
        let list: Vec<Entry> = all.into_values().collect();
        Ok(serde_json::to_string_pretty(&list).map_err(|e| e.to_string())? + "\n")
    };
    let json = run().unwrap_or_else(|e| {
        eprintln!("licences: {e}");
        std::process::exit(1)
    });
    if check {
        let cur = std::fs::read_to_string(OUT)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        if cur != json {
            eprintln!("{OUT} is out of date: run `cargo run -p licences`");
            std::process::exit(1);
        }
        println!("{OUT} is up to date");
    } else {
        std::fs::write(OUT, &json).expect("write licences.json");
        println!("wrote {OUT}");
    }
}
