//! Opt-in, text-only provider connections. No tools, files, hub notes or fallback.
use pulse_types::{ChatEntry, ChatModel, CloudProvider};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

pub(crate) struct Cloud {
    dir: PathBuf,
    providers: RwLock<Vec<Provider>>,
    client: reqwest::Client,
}
#[derive(Clone)]
struct Provider {
    vendor: &'static str,
    model: String,
    /// "-" for a custom server that takes no key.
    key: String,
    url: String,
}
/// Any OpenAI-compatible server the owner names: a local model, OpenRouter and the like.
const CUSTOM: &str = "custom";
const PROVIDERS: [(&str, &str); 3] = [
    ("openai", "https://api.openai.com/v1/chat/completions"),
    ("claude", "https://api.anthropic.com/v1/messages"),
    (
        "gemini",
        "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions",
    ),
];

impl Provider {
    /// History and saved choices follow this id, so a custom server's address is part of it:
    /// a chat must not carry over to a different server with the same model name.
    fn id(&self) -> String {
        let mut id = format!("cloud:{}:{}", self.vendor, self.model);
        if self.vendor == CUSTOM {
            let hash = <sha2::Sha256 as sha2::Digest>::digest(self.url.as_bytes());
            id.push('@');
            id.extend(hash[..16].iter().map(|b| format!("{b:02x}")));
        }
        id
    }
    fn request(&self, client: &reqwest::Client, messages: Value) -> reqwest::RequestBuilder {
        let r = client.post(&self.url);
        let mut body = json!({"model":self.model,"messages":messages});
        if self.vendor == "claude" {
            body["max_tokens"] = json!(2048);
            r.header("x-api-key", &self.key)
                .header("anthropic-version", "2023-06-01")
                .json(&body)
        } else {
            if self.vendor == "openai" {
                body["store"] = json!(false);
                body["max_completion_tokens"] = json!(2048);
            } else {
                body["max_tokens"] = json!(2048);
            }
            match self.key.as_str() {
                "-" => r.json(&body),
                key => r.bearer_auth(key).json(&body),
            }
        }
    }
    fn answer(&self, v: &Value) -> Option<String> {
        let text = if self.vendor == "claude" {
            v["content"]
                .as_array()?
                .iter()
                .filter(|x| x["type"] == "text")
                .filter_map(|x| x["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            v["choices"][0]["message"]["content"].as_str()?.to_owned()
        };
        (!text.trim().is_empty() && text.len() <= 64000).then_some(text)
    }
}

fn messages(id: &str, history: &[ChatEntry], text: &str) -> Value {
    let mut out = Vec::new();
    let mut budget = 24000usize;
    for e in history.iter().rev().take(12) {
        if e.model.as_deref() != Some(id)
            || !e.done
            || !e.files.is_empty()
            || !e.tools.is_empty()
            || e.card.is_some()
            || e.text.len() > budget
        {
            break;
        }
        let role = match e.role.as_str() {
            "owner" => "user",
            "wren" => "assistant",
            _ => break,
        };
        budget -= e.text.len();
        out.push(json!({"role":role,"content":e.text}));
    }
    out.reverse();
    let mut out: Vec<_> = out
        .into_iter()
        .skip_while(|m| m["role"] != "user")
        .collect();
    out.push(json!({"role":"user","content":text}));
    Value::Array(out)
}
/// Fixed vendors keep their own address. A custom one must be https, or http on this machine.
fn provider(vendor: &str, model: &str, key: &str, url: &str) -> Result<Provider, String> {
    let (vendor, url) = match PROVIDERS.iter().find(|p| p.0 == vendor) {
        Some((v, u)) if url.is_empty() => (*v, (*u).to_string()),
        None if vendor == CUSTOM => (CUSTOM, custom_url(url)?),
        _ => return Err("Unknown provider".into()),
    };
    let extra: &[u8] = if vendor == CUSTOM { b"._-/:" } else { b"._-" };
    if model.is_empty()
        || model.len() > 100
        || !model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || extra.contains(&b))
        || key.is_empty()
        || key.len() > 2000
        || !key.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(format!("Invalid {vendor} model name or API key"));
    }
    Ok(Provider {
        vendor,
        model: model.into(),
        key: key.into(),
        url,
    })
}

fn custom_url(given: &str) -> Result<String, String> {
    let bad = || "Give an https:// address, or http:// for a server on the hub itself.".to_string();
    let u = reqwest::Url::parse(given.trim()).map_err(|_| bad())?;
    let local = matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if !(u.scheme() == "https" || (u.scheme() == "http" && local))
        || !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
    {
        return Err(bad());
    }
    let base = u.as_str().trim_end_matches('/');
    let full = match base.ends_with("/chat/completions") {
        true => base.to_string(),
        false => format!("{base}/chat/completions"),
    };
    // Checked on what is stored, so whatever saves also loads.
    (full.len() <= 300).then_some(full).ok_or_else(bad)
}

impl Cloud {
    pub fn read(dir: &Path) -> Result<Self, String> {
        let mut providers = Vec::new();
        for vendor in PROVIDERS.iter().map(|p| p.0).chain([CUSTOM]) {
            let path = dir.join(vendor);
            if !path
                .try_exists()
                .map_err(|_| "Cannot check provider files")?
            {
                continue;
            }
            if !path
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() < 4096)
            {
                return Err("Expected a regular provider file".into());
            }
            crate::caldav::private_file(&path)?;
            let raw = std::fs::read_to_string(path).map_err(|_| "Cannot read provider file")?;
            let mut lines = raw.lines();
            let model = lines.next().unwrap_or_default();
            let key = lines.next().unwrap_or_default();
            let url = lines.next().unwrap_or_default();
            // One bad file must not keep the hub, and so sync, from starting.
            match provider(vendor, model, key, url) {
                Ok(p) if lines.next().is_none() => providers.push(p),
                _ => eprintln!("Ignoring the invalid {vendor} provider file"),
            }
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(90))
            .build()
            .map_err(|_| "Provider client unavailable")?;
        Ok(Self {
            dir: dir.into(),
            providers: RwLock::new(providers),
            client,
        })
    }
    fn list(&self) -> Vec<Provider> {
        self.providers.read().map(|p| p.clone()).unwrap_or_default()
    }
    pub fn models(&self) -> Vec<ChatModel> {
        self.list()
            .iter()
            .map(|p| ChatModel {
                id: p.id(),
                provider: p.vendor.into(),
                name: format!("Cloud · {} · {}", p.vendor, p.model),
                default: false,
                efforts: vec![],
            })
            .collect()
    }
    /// What is connected. Keys never leave the hub.
    pub fn connected(&self) -> Vec<CloudProvider> {
        self.list()
            .into_iter()
            .map(|p| CloudProvider {
                url: if p.vendor == CUSTOM {
                    p.url
                } else {
                    String::new()
                },
                vendor: p.vendor.into(),
                model: p.model,
                key: String::new(),
            })
            .collect()
    }
    /// Connects, replaces or (with no model) removes one provider.
    pub fn set(&self, new: &CloudProvider) -> Result<(), String> {
        let vendor = PROVIDERS
            .iter()
            .map(|p| p.0)
            .chain([CUSTOM])
            .find(|v| *v == new.vendor)
            .ok_or("Unknown provider")?;
        let path = self.dir.join(vendor);
        let mut providers = self.providers.write().map_err(|_| "Providers locked")?;
        let failed = |_| "Couldn't save the provider on the hub.".to_string();
        if new.model.is_empty() {
            if path.try_exists().map_err(failed)? {
                std::fs::remove_file(&path).map_err(failed)?;
            }
            providers.retain(|p| p.vendor != vendor);
            return Ok(());
        }
        let key = match new.key.trim() {
            "" if vendor == CUSTOM => "-",
            k => k,
        };
        let p = provider(vendor, new.model.trim(), key, new.url.trim())?;
        let mut text = format!("{}\n{}\n", p.model, p.key);
        if vendor == CUSTOM {
            text += &format!("{}\n", p.url);
        }
        let temp = self.dir.join(format!(".{vendor}.new"));
        let _ = std::fs::remove_file(&temp);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        std::io::Write::write_all(&mut options.open(&temp).map_err(failed)?, text.as_bytes())
            .map_err(failed)?;
        std::fs::rename(&temp, &path).map_err(failed)?;
        providers.retain(|x| x.vendor != vendor);
        providers.push(p);
        Ok(())
    }
    pub async fn reply(
        &self,
        id: &str,
        history: &[ChatEntry],
        text: &str,
    ) -> Result<String, String> {
        let p = self
            .list()
            .into_iter()
            .find(|p| p.id() == id)
            .ok_or("Provider not configured")?;
        let mut response = p
            .request(&self.client, messages(id, history, text))
            .send()
            .await
            .map_err(|_| "Provider unreachable. Check before retrying.")?;
        if !response.status().is_success() {
            return Err(format!(
                "{} returned HTTP {}",
                p.vendor,
                response.status().as_u16()
            ));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Incomplete provider response")?
        {
            if bytes.len() + chunk.len() > 1024 * 1024 {
                return Err("Provider response too large".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        let v = serde_json::from_slice(&bytes).map_err(|_| "Invalid provider response")?;
        p.answer(&v)
            .ok_or_else(|| "Provider returned no usable text".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, routing::post};

    fn test_entry(role: &str, model: &str, text: &str) -> ChatEntry {
        ChatEntry {
            id: 1,
            role: role.into(),
            text: text.into(),
            model: Some(model.into()),
            done: true,
            card: None,
            files: vec![],
            tools: vec![],
            conversation_id: "main".into(),
            created_at: String::new(),
        }
    }
    #[test]
    fn context_stops_at_other_providers_and_system_reports() {
        let id = "cloud:claude:example";
        for forbidden in [
            test_entry("system", id, "private report"),
            test_entry("owner", "other", "different provider"),
            test_entry("wren", "local", "old reply"),
        ] {
            let history = [
                test_entry("owner", id, "before"),
                forbidden,
                test_entry("owner", id, "question"),
                test_entry("wren", id, "reply"),
            ];
            assert_eq!(
                messages(id, &history, "new"),
                json!([{"role":"user","content":"question"},{"role":"assistant","content":"reply"},{"role":"user","content":"new"}])
            );
        }
    }

    #[tokio::test]
    async fn three_provider_formats_via_local_mock() {
        for (vendor, _) in PROVIDERS {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/chat", listener.local_addr().unwrap());
            let app = Router::new().route(
                "/chat",
                post(
                    move |h: axum::http::HeaderMap, Json(v): Json<Value>| async move {
                        assert_eq!(v["model"], "sample");
                        assert_eq!(v["messages"], json!([{"role":"user","content":"hello"}]));
                        assert!(v.get("tools").is_none());
                        if vendor == "claude" {
                            assert_eq!(h["x-api-key"], "synthetic");
                            assert!(h.get("authorization").is_none());
                            Json(json!({"content":[{"type":"text","text":"ok"}]}))
                        } else {
                            assert_eq!(h["authorization"], "Bearer synthetic");
                            if vendor == "openai" {
                                assert_eq!(v["store"], false);
                            }
                            Json(json!({"choices":[{"message":{"content":"ok"}}]}))
                        }
                    },
                ),
            );
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let p = Provider {
                vendor,
                model: "sample".into(),
                key: "synthetic".into(),
                url,
            };
            let id = p.id();
            let c = Cloud {
                dir: PathBuf::new(),
                providers: RwLock::new(vec![p]),
                client: reqwest::Client::builder().no_proxy().build().unwrap(),
            };
            assert_eq!(c.reply(&id, &[], "hello").await.unwrap(), "ok");
            assert!(c.reply("other", &[], "hello").await.is_err());
            // Exercise the same conversation queue and log used by the phone, without
            // any external request. Unselected models and file sends must fail closed.
            let dir = std::env::temp_dir().join(uuid::Uuid::now_v7().to_string());
            std::fs::create_dir(&dir).unwrap();
            let key = dir.join("mock");
            std::fs::write(&key, "synthetic").unwrap();
            let mut hermes = crate::hermes::Hermes::new("http://127.0.0.1:9", &key).unwrap();
            hermes.cloud = Some(c);
            let hub = std::sync::Arc::new(
                crate::Hub::new(
                    pulse_core::Db::open_in_memory().unwrap(),
                    crate::Store::open(&dir.join("devices.db")).unwrap(),
                )
                .unwrap(),
            );
            let chat = crate::chat::spawn(hub.clone(), hermes);
            let mut request: pulse_types::SendRequest =
                serde_json::from_value(json!({"text":"hello"})).unwrap();
            assert!(chat.post(&request).await.is_err());
            request.model = Some(id.clone());
            request.file_ids.push("attachment".into());
            assert!(chat.post(&request).await.is_err());
            request.file_ids.clear();
            let mut live = chat.live.subscribe();
            chat.post(&request).await.unwrap();
            let answer = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    if let pulse_types::ChatLive::Entry(e) = live.recv().await.unwrap()
                        && e.role != "owner"
                    {
                        break e;
                    }
                }
            })
            .await
            .unwrap();
            assert_eq!(answer.role, "wren");
            assert_eq!(answer.text, "ok");
            assert_eq!(answer.model, Some(id));
            server.abort();
        }
    }

    #[test]
    fn only_known_providers_and_private_settings() {
        let dir = std::env::temp_dir().join(uuid::Uuid::now_v7().to_string());
        std::fs::create_dir(&dir).unwrap();
        assert!(Cloud::read(&dir).unwrap().models().is_empty());
        let file = dir.join("gemini");
        std::fs::write(&file, "sample\nsynthetic\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(Cloud::read(&dir).is_err());
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let models = Cloud::read(&dir).unwrap().models();
        assert_eq!(models.len(), 1);
        assert!(!models[0].default);
        std::fs::write(&file, "https://outside.invalid\nsynthetic\n").unwrap();
        assert!(Cloud::read(&dir).unwrap().models().is_empty());
        std::fs::remove_file(file).unwrap();

        // Connected from the app: saved privately, listed without the key, gone on removal.
        let cloud = Cloud::read(&dir).unwrap();
        let mut new = CloudProvider {
            vendor: "custom".into(),
            model: "meta/llama:8b".into(),
            key: String::new(),
            url: "http://127.0.0.1:11434/v1".into(),
        };
        cloud.set(&new).unwrap();
        let again = Cloud::read(&dir).unwrap().connected();
        assert_eq!(again[0].url, "http://127.0.0.1:11434/v1/chat/completions");
        assert!(again[0].key.is_empty());
        for url in [
            "http://10.0.0.5/v1",
            "https://user:pw@host.invalid/v1",
            "file:///etc",
            "https://host.invalid/v1?k=1",
        ] {
            new.url = url.into();
            assert!(cloud.set(&new).is_err(), "{url}");
        }
        let first = cloud.models()[0].id.clone();
        new.url = "https://other.invalid/v1".into();
        cloud.set(&new).unwrap();
        assert_ne!(
            cloud.models()[0].id,
            first,
            "another server is another model"
        );
        new.url = format!("https://host.invalid/{}", "a".repeat(270));
        assert!(cloud.set(&new).is_err(), "too long once completed");
        new.model = String::new();
        cloud.set(&new).unwrap();
        assert!(cloud.connected().is_empty() && !dir.join("custom").exists());
        new.vendor = "../devices.db".into();
        assert!(cloud.set(&new).is_err());
        // A fixed vendor's address can't be redirected.
        new = CloudProvider {
            vendor: "openai".into(),
            model: "sample".into(),
            key: "synthetic".into(),
            url: "https://outside.invalid".into(),
        };
        assert!(cloud.set(&new).is_err());
        std::fs::remove_dir(dir).unwrap();
    }
}
