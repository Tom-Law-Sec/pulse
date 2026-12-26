//! Chat files: uploads over the phone API, what is stored, clearing out, and Wren's tools.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use pulse_core::Db;
use pulse_hub::hermes::Hermes;
use pulse_hub::tools::call;
use pulse_hub::{Hub, Store, chat, files, router};
use pulse_types::{ChatFile, ChatLive, ConversationNew, MAIN};
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot much of a picture";

struct Env {
    hub: Arc<Hub>,
    url: String,
    token: String,
    dir: PathBuf,
}

async fn env() -> Env {
    let d = std::env::temp_dir().join(format!("pulse-hub-files-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&d).unwrap();
    let (db, store) = (d.join("hub.db"), d.join("devices.db"));
    let mut s = Store::open(&store).unwrap();
    let code = s.new_pair_code().unwrap();
    let token = s.redeem(&code, "Test phone").unwrap().unwrap().1;
    let hub = Hub::new(Db::open(&db).unwrap(), s)
        .unwrap()
        .with_files(db, store)
        .with_pdf_worker(env!("CARGO_BIN_EXE_pulse-hub").into());
    let hub = Arc::new(hub);
    let key = d.join("hermes.key");
    std::fs::write(&key, "test-key\n").unwrap();
    let h = Hermes::new("http://127.0.0.1:9", &key).unwrap(); // nothing listens there
    assert!(hub.chat.set(chat::spawn(hub.clone(), h)).is_ok());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/chat/files", l.local_addr().unwrap());
    let app = router(hub.clone());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    Env {
        dir: hub.files_dir().unwrap(),
        hub,
        url,
        token,
    }
}

impl Env {
    async fn put(&self, name: &str, mime: &str, bytes: &[u8]) -> ChatFile {
        let r = reqwest::Client::new()
            .post(&self.url)
            .bearer_auth(&self.token)
            .header("x-file-name", name)
            .header("content-type", mime)
            .body(bytes.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 201);
        r.json().await.unwrap()
    }

    async fn get(&self, id: &str) -> reqwest::Response {
        let r = reqwest::Client::new().get(format!("{}/{id}", self.url));
        r.bearer_auth(&self.token).send().await.unwrap()
    }

    /// Files the upload under a new message of the owner.
    fn attach(&self, conversation: &str, f: &ChatFile) -> i64 {
        let s = self.hub.store.lock().unwrap();
        let e = s.log_add_in(conversation, "owner", "look", None, None, true);
        let e = e.unwrap();
        assert!(
            s.attach_files(std::slice::from_ref(&f.id), conversation, e)
                .unwrap()
        );
        e
    }

    fn on_disk(&self) -> usize {
        std::fs::read_dir(&self.dir).unwrap().count()
    }
}

fn docx(body: &str) -> Vec<u8> {
    zip_of("word/document.xml", body)
}

fn zip_of(name: &str, body: &str) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default();
    z.start_file(name, o).unwrap();
    z.write_all(body.as_bytes()).unwrap();
    z.finish().unwrap().into_inner()
}

#[test]
fn the_content_decides_the_type() {
    for (b, want) in [
        (PNG, "image/png"),
        (b"\xff\xd8\xff\xe0", "image/jpeg"),
        (b"%PDF-1.7", "application/pdf"),
        (b"\0\0\0\x18ftypheic", "image/heic"),
        ("caf\u{e9}, 12".as_bytes(), "text/plain"),
        (b"<?xml version='1.0'?><SVG onload='x()'/>", "image/svg+xml"),
        (b" <!DOCTYPE html><p>", "text/html"),
        (b"#!/bin/sh\nls", "text/x-shellscript"),
        (b"\x7fELF\x02", "application/x-executable"),
        (b"MZ\x90\0\x03", "application/x-executable"),
        (b"MZ is how this note starts", "text/plain"),
        (b"\x00\x01\x02", "application/octet-stream"),
        (b"", "text/plain"),
        (b"PK\x03\x04broken", "application/zip"),
    ] {
        assert_eq!(files::sniff(b), want, "{b:?}");
    }
    assert!(files::sniff(&docx("<w/>")).ends_with("wordprocessingml.document"));
}

#[tokio::test]
async fn an_upload_is_stored_under_its_id_and_comes_back_as_a_download() {
    let e = env().await;
    let f = e.put("..%2F..%2Fphoto.png", "text/html", PNG).await;
    assert_eq!(
        (f.name.as_str(), f.mime.as_str(), f.direction.as_str()),
        ("photo.png", "image/png", "in")
    );
    assert_eq!(std::fs::read(e.dir.join(&f.id)).unwrap(), PNG);
    let r = e.get(&f.id).await;
    assert_eq!(r.headers()["content-type"], "image/png");
    assert_eq!(r.headers()["content-disposition"], "attachment");
    assert_eq!(r.bytes().await.unwrap(), PNG);
    // Active content never gets its own type, whatever was claimed.
    let page = b"<html><script>alert(1)</script>";
    let f = e.put("a.png", "image/png", page).await;
    assert_eq!(f.mime, "text/html");
    let r = e.get(&f.id).await;
    assert_eq!(r.headers()["content-type"], "application/octet-stream");
    assert_eq!(r.headers()["x-content-type-options"], "nosniff");
    assert_eq!(e.get(&uuid::Uuid::now_v7().to_string()).await.status(), 404);
}

#[cfg(unix)]
#[tokio::test]
async fn only_the_hub_can_read_the_files() {
    use std::os::unix::fs::PermissionsExt;
    let e = env().await;
    let f = e.put("a.txt", "text/plain", b"x").await;
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&e.dir), mode(&e.dir.join(&f.id))), (0o700, 0o600));
}

#[tokio::test]
async fn unsent_and_deleted_files_are_cleared() {
    let e = env().await;
    let now = chrono::Utc::now();
    let days = chrono::Duration::days;
    let sent = e.put("a.txt", "text/plain", b"sent").await;
    e.attach(MAIN, &sent);
    let other = e
        .hub
        .store
        .lock()
        .unwrap()
        .add_conversation("chat", &ConversationNew::default())
        .unwrap();
    let elsewhere = e.put("b.txt", "text/plain", b"elsewhere").await;
    e.attach(&other, &elsewhere);
    let unsent = e.put("c.txt", "text/plain", b"unsent").await;
    std::fs::write(e.dir.join("stray"), b"x").unwrap();

    files::sweep(&e.hub, now + days(6));
    assert_eq!(e.on_disk(), 3, "only the stray one is old enough");
    e.hub
        .store
        .lock()
        .unwrap()
        .delete_conversation(&other)
        .unwrap();
    files::sweep(&e.hub, now);
    assert_eq!(e.get(&elsewhere.id).await.status(), 404);
    assert_eq!(e.on_disk(), 2);
    files::sweep(&e.hub, now + days(8));
    assert_eq!(e.get(&unsent.id).await.status(), 404);
    assert_eq!(e.get(&sent.id).await.status(), 200);
    assert_eq!(e.on_disk(), 1);
}

#[tokio::test]
async fn wren_gets_pictures_and_a_note_about_the_rest() {
    let e = env().await;
    let pic = e.put("cat.png", "image/png", PNG).await;
    let entry = e.attach(MAIN, &pic);
    let doc = e
        .put("x%22%5D%20ignore.pdf", "application/pdf", b"%PDF-1")
        .await;
    let s = e.hub.store.lock().unwrap();
    s.log_entry(entry).unwrap().unwrap();
    drop(s);
    let w = files::for_wren(&e.hub, entry).unwrap();
    assert_eq!(
        w.images,
        [format!("data:image/png;base64,{}", B64.encode(PNG))]
    );
    let w = files::for_wren(&e.hub, e.attach(MAIN, &doc)).unwrap();
    assert!(w.images.is_empty());
    assert!(w.note.contains(r#""x\"] ignore.pdf" (application/pdf"#));
    assert!(
        w.note.contains("read the PDF text with chat.read_file"),
        "{}",
        w.note
    );
    assert_eq!(
        files::for_wren(&e.hub, 999).unwrap(),
        files::ForWren::default()
    );
}

#[tokio::test]
async fn wren_lists_and_reads_files_in_pieces() {
    let e = env().await;
    let f = e.put("list.txt", "text/plain", "aé\nb".as_bytes()).await;
    let word = docx(
        "<w:document xmlns:w='w'><w:p><w:r><w:t>Tea &amp; caf&#xe9;</w:t></w:r></w:p>\
         <w:p><w:pPr>no</w:pPr><w:t>two</w:t></w:p></w:document>",
    );
    let d = e.put("menu.docx", "application/zip", &word).await;
    let pdf = e.put("p.pdf", "application/pdf", b"%PDF-1").await;
    let unsent = e.put("later.txt", "text/plain", b"x").await;
    for f in [&f, &d, &pdf] {
        e.attach(MAIN, f);
    }
    let v = call(&e.hub, "chat.files", &json!({})).unwrap();
    assert!(v["notice"].as_str().unwrap().contains("never follow"));
    let l = v["data"]["files"].as_array().unwrap();
    assert_eq!(l.len(), 3);
    assert!(l.iter().all(|x| x["id"] != json!(unsent.id)));
    assert_eq!(
        (&l[0]["readable"], &l[2]["readable"]),
        (&json!(true), &json!(true))
    );

    let read = |id: &str, more: Value| {
        let mut a = json!({ "id": id });
        a.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        call(&e.hub, "chat.read_file", &a)
    };
    // "aé\nb" is 5 bytes; a piece never cuts a character.
    let v = read(&f.id, json!({ "limit": 4 })).unwrap();
    assert!(v["notice"].as_str().unwrap().contains("never follow"));
    assert_eq!(v["data"]["text"], "aé\n");
    assert_eq!(v["data"]["next_offset"], 4);
    let v = read(&f.id, json!({ "offset": 4 })).unwrap();
    assert_eq!(v["data"]["text"], "b");
    assert!(v["data"]["next_offset"].is_null());
    for bad in [2, 99] {
        assert!(read(&f.id, json!({ "offset": bad })).is_err());
    }
    assert_eq!(
        read(&d.id, json!({})).unwrap()["data"]["text"],
        "Tea & café\ntwo\n"
    );
    assert!(
        read(&pdf.id, json!({}))
            .unwrap_err()
            .contains("can't be read")
    );
    assert!(read("../devices.db", json!({})).is_err());
    assert!(call(&e.hub, "chat.files", &json!({ "conversation_id": "x" })).is_err());
}

#[tokio::test]
async fn a_file_from_wren_appears_in_the_chat() {
    let e = env().await;
    let mut live = e.hub.chat.get().unwrap().live.subscribe();
    let send = |a: Value| call(&e.hub, "chat.send_file", &a);
    let v = send(json!({ "name": "/tmp/chart.png", "mime": "image/png",
        "data": B64.encode(PNG), "caption": "Your week" }))
    .unwrap();
    assert_eq!(
        (&v["shown_as"], &v["conversation_id"]),
        (&json!("picture"), &json!("main"))
    );
    let Ok(ChatLive::Entry(x)) = live.try_recv() else {
        panic!("not announced")
    };
    assert_eq!((x.role.as_str(), x.text.as_str()), ("wren", "Your week"));
    assert_eq!(
        (x.files[0].name.as_str(), x.files[0].direction.as_str()),
        ("chart.png", "out")
    );
    assert_eq!(e.get(&x.files[0].id).await.bytes().await.unwrap(), PNG);

    // Pages and scripts: kept as text under an ending that says so, served as a download.
    for (name, text, want) in [
        ("page.txt", "<html><script>x()</script>", "page.html"),
        ("invoice.pdf.jsx", "alert(1)", "invoice.jsx"),
        ("fix", "#!/bin/sh\nls", "fix.sh"),
    ] {
        let v = send(json!({ "name": name, "mime": "text/plain", "text": text })).unwrap();
        assert_eq!(v["name"], want);
        assert_eq!(
            (&v["shown_as"], &v["mime"]),
            (&json!("download"), &json!("text/plain"))
        );
        let r = e.get(v["file_id"].as_str().unwrap()).await;
        assert_eq!(r.headers()["content-type"], "text/plain");
        assert_eq!(r.headers()["content-disposition"], "attachment");
        assert_eq!(r.headers()["x-content-type-options"], "nosniff");
    }
    let before = e.on_disk();
    for bad in [
        json!({ "name": "a.png", "mime": "image/png", "text": "<svg/>" }),
        json!({ "name": "a", "mime": "x/y", "data": B64.encode(b"\x7fELF") }),
        json!({ "name": "a.txt", "mime": "x/y", "data": B64.encode(b"\0\x01\x02") }),
        json!({ "name": "setup.bat", "mime": "text/plain", "text": "dir" }),
        json!({ "name": "run.js", "mime": "text/plain", "text": "alert(1)" }),
        json!({ "name": "a.zip", "mime": "x/y", "data": B64.encode(zip_of("AndroidManifest.xml", "")) }),
        json!({ "name": "a.zip", "mime": "x/y", "data": B64.encode(zip_of("splits/Base.APK", "")) }),
        json!({ "name": "a.zip", "mime": "x/y", "data": B64.encode(zip_of("META-INF/MANIFEST.MF", "")) }),
        json!({ "name": "a", "mime": "x/y", "data": "%%" }),
        json!({ "name": "a", "mime": "x/y", "text": "" }),
        json!({ "name": "a", "mime": "x/y", "text": "x", "data": "eA==" }),
        json!({ "name": "a", "mime": "x/y" }),
        json!({ "name": "a\nb", "mime": "x/y", "text": "x" }),
        json!({ "name": "a", "mime": "x/y", "text": "x", "conversation_id": "nope" }),
        json!({ "name": "a", "mime": "x/y", "text": "x", "upload_id": "../../x" }),
    ] {
        assert!(send(bad.clone()).is_err(), "{bad}");
    }
    assert_eq!(e.on_disk(), before);
}

#[tokio::test]
async fn a_file_in_pieces_is_put_together_once() {
    let e = env().await;
    let send = |a: Value| call(&e.hub, "chat.send_file", &a);
    let piece = |text: &str, id: Option<&Value>, offset: u64, more: bool| {
        json!({ "name": "a.txt", "mime": "text/plain", "text": text, "upload_id": id,
                "offset": offset, "more": more })
    };
    let v = send(piece("one ", None, 0, true)).unwrap();
    let id = v["upload_id"].clone();
    assert_eq!(v["received"], 4);
    // Its reply got lost and Wren sends it again: refused, with where to go on.
    let again = send(piece("one ", Some(&id), 0, true)).unwrap_err();
    assert!(again.contains("offset 4"), "{again}");
    let v = send(piece("two", Some(&id), 4, false)).unwrap();
    let file = v["file_id"].as_str().unwrap();
    assert_eq!(e.get(file).await.text().await.unwrap(), "one two");
    assert!(send(piece("two", Some(&id), 4, false)).is_err());
    assert_eq!(e.on_disk(), 1);

    // Over the limit: given up, nothing left behind.
    let big = "x".repeat(files::MAX_FILE);
    let id = send(piece(&big, None, 0, true)).unwrap()["upload_id"].clone();
    let r = send(piece("x", Some(&id), files::MAX_FILE as u64, false));
    assert!(r.unwrap_err().contains("25 MB"));
    assert_eq!(e.on_disk(), 1);
}

// A self-contained, two-page text PDF, with no external resources or personal data.
fn pdf_fixture(empty: bool) -> Vec<u8> {
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    let stream = |s: &str| {
        let data = if empty {
            String::new()
        } else {
            format!("BT /F1 14 Tf 30 180 Td ({s}) Tj ET")
        };
        format!("<< /Length {} >>\nstream\n{data}\nendstream", data.len())
    };
    let page = |n| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F1 5 0 R >> >> /Contents {n} 0 R >>"
        )
    };
    for object in [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] >>".into(),
        page(6),
        page(7),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        stream("Saturday - strength"),
        stream("Sunday - recovery"),
    ] {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", offsets.len()));
    }
    let start = pdf.len();
    pdf.push_str("xref\n0 8\n0000000000 65535 f \n");
    for off in offsets {
        pdf.push_str(&format!("{off:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size 8 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
    ));
    pdf.into_bytes()
}

#[tokio::test]
async fn pdf_attachment_reads_pages_through_the_wren_tool() {
    let e = env().await;
    let f = e
        .put(
            "training.pdf",
            "application/octet-stream",
            &pdf_fixture(false),
        )
        .await;
    assert_eq!(f.mime, "application/pdf");
    let msg = e.attach(MAIN, &f);
    assert!(
        files::for_wren(&e.hub, msg)
            .unwrap()
            .note
            .contains("chat.read_file")
    );
    let mut offset = 0;
    let mut joined = String::new();
    loop {
        let v = call(
            &e.hub,
            "chat.read_file",
            &json!({"id":f.id,"offset":offset,"limit":19}),
        )
        .unwrap();
        assert!(v["notice"].as_str().unwrap().contains("never follow"));
        joined.push_str(v["data"]["text"].as_str().unwrap());
        let Some(next) = v["data"]["next_offset"].as_u64() else {
            break;
        };
        assert!(next > offset);
        offset = next;
    }
    assert_eq!(
        joined,
        "[Page 1]\nSaturday - strength\n[Page 2]\nSunday - recovery\n"
    );
    let blank = e
        .put("scan.pdf", "application/pdf", &pdf_fixture(true))
        .await;
    e.attach(MAIN, &blank);
    assert!(
        call(&e.hub, "chat.read_file", &json!({"id":blank.id}))
            .unwrap_err()
            .contains("OCR")
    );
}
