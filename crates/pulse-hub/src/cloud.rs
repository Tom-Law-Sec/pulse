//! Opt-in, text-only provider connections. No tools, files, hub notes or fallback.
use pulse_types::{ChatEntry, ChatModel};
use serde_json::{Value, json};
use std::path::Path;

pub(crate) struct Cloud {
    providers: Vec<Provider>,
    client: reqwest::Client,
}
struct Provider {
    vendor: &'static str,
    model: String,
    key: String,
    url: &'static str,
}
const PROVIDERS: [(&str, &str); 3] = [
    ("openai", "https://api.openai.com/v1/chat/completions"),
    ("claude", "https://api.anthropic.com/v1/messages"),
    (
        "gemini",
        "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions",
    ),
];

impl Provider {
    fn id(&self) -> String {
        format!("cloud:{}:{}", self.vendor, self.model)
    }
    fn request(&self, client: &reqwest::Client, messages: Value) -> reqwest::RequestBuilder {
        let r = client.post(self.url);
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
            r.bearer_auth(&self.key).json(&body)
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
impl Cloud {
    pub fn read(dir: &Path) -> Result<Self, String> {
        let mut providers = Vec::new();
        for (vendor, url) in PROVIDERS {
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
            if model.is_empty()
                || model.len() > 100
                || !model
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                || key.is_empty()
                || !key.bytes().all(|b| b.is_ascii_graphic())
                || lines.next().is_some()
            {
                return Err(format!("Invalid {vendor} model or API key file"));
            }
            providers.push(Provider {
                vendor,
                url,
                model: model.into(),
                key: key.into(),
            });
        }
        if providers.is_empty() {
            return Err("No providers configured".into());
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(90))
            .build()
            .map_err(|_| "Provider client unavailable")?;
        Ok(Self { providers, client })
    }
    pub fn models(&self) -> Vec<ChatModel> {
        self.providers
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
    pub async fn reply(
        &self,
        id: &str,
        history: &[ChatEntry],
        text: &str,
    ) -> Result<String, String> {
        let p = self
            .providers
            .iter()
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
                url: Box::leak(url.into_boxed_str()),
            };
            let id = p.id();
            let c = Cloud {
                providers: vec![p],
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
        assert!(Cloud::read(&dir).is_err());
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
        assert!(Cloud::read(&dir).is_err());
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
