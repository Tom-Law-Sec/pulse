//! An owner attachment goes through a real (temporary, loopback) phone API.
//! Only IDs cross the Wren tool boundary. Nothing uses a live hub or model.

use pulse_core::{Db, MAX_PROGRAM_FILE_BYTES};
use pulse_hub::tools::{call, on_answer};
use pulse_hub::{Hub, Store, router};
use pulse_types::{ChatFile, MAIN};
use serde_json::{Value, json};
use std::sync::Arc;

const START: &str = "2026-03-21"; // Saturday, just before UK summer time
const IMPORT: &str = "workouts.import_program";

fn plan() -> Vec<u8> {
    let mut bytes = vec![b' '; 140 * 1024]; // beyond the largest chat.read_file chunk
    let weeks: Vec<_> = (1..=2)
        .map(|w| {
            json!({
                "week":w, "sessions":[{"id":format!("w{w}"),"name":"Upper","items":[
                    {"id":"press","name":"Bench Press","sets":2,"reps":8,"rir":2},
                    {"id":"backoff","name":"Bench Press","sets":1,"reps":10}
                ]}]
            })
        })
        .collect();
    bytes.extend(
        serde_json::to_vec(&json!({
            "version":1,"id":"weekend","name":"Weekend","weekdays":[6],
            "repeat_from_week":2,"weeks":weeks
        }))
        .unwrap(),
    );
    bytes
}

struct TestHub {
    hub: Arc<Hub>,
    base: String,
    token: String,
}

impl TestHub {
    async fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("pulse-programme-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&dir).unwrap();
        let (db, path) = (dir.join("hub.db"), dir.join("devices.db"));
        let mut store = Store::open(&path).unwrap();
        let code = store.new_pair_code().unwrap();
        let token = store.redeem(&code, "test phone").unwrap().unwrap().1;
        let hub = Arc::new(
            Hub::new(Db::open(&db).unwrap(), store)
                .unwrap()
                .with_files(db, path),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let app = router(hub.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { hub, base, token }
    }

    async fn upload(&self, bytes: Vec<u8>) -> String {
        let response = reqwest::Client::new()
            .post(format!("{}/chat/files", self.base))
            .bearer_auth(&self.token)
            .header("x-file-name", "programme.json")
            .header("content-type", "application/json")
            .body(bytes)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 201);
        response.json::<ChatFile>().await.unwrap().id
    }

    fn attach(&self, id: &str) {
        let store = self.hub.store.lock().unwrap();
        let entry = store
            .log_add_in(MAIN, "owner", "Plan this", None, None, true)
            .unwrap();
        assert!(store.attach_files(&[id.to_owned()], MAIN, entry).unwrap());
    }

    fn mode(&self, mode: &str) {
        self.hub
            .store
            .lock()
            .unwrap()
            .set_kv("wren.access.v1", mode)
            .unwrap();
    }

    fn preview(&self, file: &str) -> Value {
        call(
            &self.hub,
            IMPORT,
            &json!({"file_id":file,"start_date":START}),
        )
        .unwrap()
    }

    fn sessions(&self, day: &str) -> Value {
        call(&self.hub, "workouts.sessions", &json!({"date":day})).unwrap()["data"].clone()
    }

    async fn answer(&self, proposal: &Value, action: &str) {
        let mid = proposal["message_id"].as_i64().unwrap();
        let response = reqwest::Client::new()
            .post(format!("{}/messages/{mid}/answer", self.base))
            .bearer_auth(&self.token)
            .json(&json!({"action":action}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 204);
    }
}

#[tokio::test]
async fn import_reads_raw_bytes_and_only_a_paired_answer_can_save() {
    let t = TestHub::new().await;
    let file = t.upload(plan()).await;
    t.attach(&file);
    t.mode("review");
    let r = t.preview(&file);
    assert_eq!(r["status"], "preview");
    assert_eq!(r["preview"]["sessions"][1]["date"], "2026-03-28");
    assert_eq!(r["preview"]["matches"][0]["name"], "Bench Press");
    assert!(
        t.hub
            .store
            .lock()
            .unwrap()
            .message_history(1)
            .unwrap()
            .is_empty()
    );
    assert!(
        call(
            &t.hub,
            IMPORT,
            &json!({"file_id":file,"start_date":START,"confirm":true})
        )
        .is_err()
    );
    for mode in ["ask", "automatic", "full"] {
        t.mode(mode);
        let pending = t.preview(&file);
        assert_eq!(pending["status"], "waiting_for_user");
        assert_eq!(pending["message_id"], t.preview(&file)["message_id"]);
        let history = t.hub.store.lock().unwrap().message_history(1).unwrap();
        let body = history[0]["body"].as_str().unwrap();
        assert!(body.contains("2026-03-28") && body.contains("Bench Press"));
        assert_eq!(t.sessions(START), json!([]));
        t.answer(&pending, "not_yet").await;
        t.answer(&pending, "done").await; // declined confirmation cannot be replayed
        assert_eq!(t.sessions(START), json!([]));
    }
    let restricted = t.preview(&file);
    t.mode("review");
    t.answer(&restricted, "done").await;
    assert_eq!(t.sessions(START), json!([]));
    t.mode("full");
    let pending = t.preview(&file);
    let anonymous = reqwest::Client::new()
        .post(format!(
            "{}/messages/{}/answer",
            t.base, pending["message_id"]
        ))
        .json(&json!({"action":"done"}))
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), 401);
    assert_eq!(t.sessions(START), json!([]));
    t.answer(&pending, "done").await;
    t.answer(&pending, "done").await;
    assert_eq!(t.sessions(START).as_array().unwrap().len(), 1);
    let h = &t.hub;
    let status = call(h, "workouts.programmes", &json!({"date":"2026-03-24"})).unwrap();
    assert_eq!(status["data"][0]["position"]["week"], 1);
    assert_eq!(status["data"][0]["next"]["local_date"], "2026-03-28");
    assert_eq!(
        call(h, "today_overview", &json!({"date":START})).unwrap()["data"]["programmes"][0]["name"],
        "Weekend"
    );
    let updated = t.preview(&file);
    assert_eq!(updated["preview"]["existing"], true);
    t.answer(&updated, "done").await;
    assert_eq!(t.sessions(START).as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn twenty_week_preview_shows_all_eighty_dates_within_phone_card_limit() {
    let t = TestHub::new().await;
    let weeks: Vec<_> = (1..=20).map(|w| {
        let sessions: Vec<_> = (1..=4).map(|day| json!({
            "id":format!("w{w}d{day}"),"name":format!("Day {day}"),
            "items":[{"id":"carry","name":format!("Farmer’s carry {w} {day}"),"sets":2,"duration_s":40}]
        })).collect();
        json!({"week":w,"sessions":sessions})
    }).collect();
    let bytes = serde_json::to_vec(&json!({
        "version":1,"id":"repeat","name":"Weekends","weekdays":[6,7,1,2],"repeat_from_week":17,"weeks":weeks
    })).unwrap();
    let file = t.upload(bytes).await;
    t.attach(&file);
    let preview = t.preview(&file);
    assert_eq!(preview["preview"]["sessions"].as_array().unwrap().len(), 80);
    assert_eq!(preview["preview"]["repeat_from_week"], 17);
    let m = t.hub.store.lock().unwrap().message_history(1).unwrap();
    let body = m[0]["body"].as_str().unwrap();
    assert!(body.len() <= 4000 && body.contains("17–20"));
    for session in preview["preview"]["sessions"].as_array().unwrap() {
        assert!(body.contains(session["date"].as_str().unwrap()));
    }
    t.answer(&preview, "done").await;
    for week in [16, 17, 20, 21, 24, 25] {
        let date = START.parse::<chrono::NaiveDate>().unwrap() + chrono::Duration::weeks(week - 1);
        let sessions = t.sessions(&date.to_string());
        let template = if week <= 20 {
            week
        } else {
            17 + (week - 17) % 4
        };
        assert_eq!(sessions[0]["programme"]["week"], week);
        assert_eq!(sessions[0]["programme"]["template_week"], template);
    }
}

#[tokio::test]
#[ignore = "opt-in owner programme, temporary hub and paired test client"]
async fn local_fixture_attachment_through_confirmation_and_phone_sync() {
    let t = TestHub::new().await;
    let bytes = std::fs::read(std::env::var_os("PULSE_TEST_PROGRAMME").unwrap()).unwrap();
    let file = t.upload(bytes).await;
    t.attach(&file);
    let preview = t.preview(&file);
    assert_eq!(preview["status"], "waiting_for_user");
    assert_eq!(preview["preview"]["session_count"], 80);
    assert!(t.sessions(START).as_array().unwrap().is_empty());
    t.answer(&preview, "done").await;
    let mut phone = Db::open_in_memory().unwrap();
    let mut cursor = 0;
    loop {
        let batch = t
            .hub
            .db
            .lock()
            .unwrap()
            .sync_changes(cursor, "phone", 100)
            .unwrap();
        phone.sync_apply(&batch.rows, "hub", 0).unwrap();
        cursor = batch.upto;
        if !batch.more {
            break;
        }
    }
    let saved = phone.programs().unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].days.len(), 80);
    let count = saved[0].days.iter().map(|d| d.items.len()).sum::<usize>();
    let first = START.parse::<chrono::NaiveDate>().unwrap();
    for session in preview["preview"]["sessions"].as_array().unwrap() {
        let date = session["date"].as_str().unwrap().parse().unwrap();
        let s = phone.sessions_on(date).unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].day_name, session["name"]);
    }
    let loop_a = phone
        .sessions_on(first + chrono::Duration::weeks(24))
        .unwrap();
    let pos = loop_a[0].programme.unwrap();
    assert_eq!((pos.week, pos.template_week, pos.cycle), (25, 17, 3));
    println!(
        "Wren attachment, confirmation and paged phone sync preserved 80 sessions and {count} items"
    );
}

#[tokio::test]
async fn reject_unsent_invalid_oversized_changed_or_missing_attachment() {
    let t = TestHub::new().await;
    let request =
        |id: &str, day: &str| call(&t.hub, IMPORT, &json!({"file_id":id,"start_date":day}));
    assert!(request("../programme.json", START).is_err());
    let id = t.upload(plan()).await;
    assert!(request(&id, START).is_err());
    t.attach(&id);
    assert!(request(&id, "2026-03-22").is_err());
    for bytes in [b"{}".to_vec(), vec![b' '; MAX_PROGRAM_FILE_BYTES + 1]] {
        let invalid = t.upload(bytes).await;
        t.attach(&invalid);
        assert!(request(&invalid, START).is_err());
    }
    assert!(
        t.hub
            .store
            .lock()
            .unwrap()
            .message_history(1)
            .unwrap()
            .is_empty()
    );
    let proposal = t.preview(&id);
    let path = t.hub.files_dir().unwrap().join(id);
    let mut bytes = plan();
    bytes[0] = b'\n'; // valid, same length, even the same JSON value
    std::fs::write(&path, bytes).unwrap();
    assert!(on_answer(&t.hub, proposal["message_id"].as_i64().unwrap(), "done").is_err());
    assert_eq!(t.sessions(START), json!([]));
    let file = t.upload(plan()).await;
    t.attach(&file);
    let proposal = t.preview(&file);
    std::fs::remove_file(t.hub.files_dir().unwrap().join(file)).unwrap();
    t.answer(&proposal, "done").await;
    assert_eq!(t.sessions(START), json!([]));
    assert_eq!(
        t.hub
            .db
            .lock()
            .unwrap()
            .agent_action(proposal["action_id"].as_str().unwrap())
            .unwrap()
            .status,
        "failed"
    );
}

#[tokio::test]
async fn moved_occurrences_and_repeated_items_stay_distinct() {
    let t = TestHub::new().await;
    let file = t.upload(plan()).await;
    t.attach(&file);
    t.answer(&t.preview(&file), "done").await;
    let h = &t.hub;
    let original = "2026-03-28";
    let next = "2026-04-04";
    let s = t.sessions(original)[0].clone();
    let mut occurrence = json!({"date":original,"schedule_id":s["schedule_id"], "day_id":s["day_id"], "original_date":original});
    call(h, "workouts.skip_session", &occurrence).unwrap();
    assert!(call(h, "workouts.start", &occurrence).is_err());
    assert_eq!(t.sessions(next)[0]["programme"]["week"], 3);
    call(h, "workouts.unskip_session", &occurrence).unwrap();
    occurrence["to"] = json!(next);
    call(h, "workouts.move_session", &occurrence).unwrap();
    assert_eq!(t.sessions(original), json!([]));
    assert_eq!(t.sessions(next).as_array().unwrap().len(), 2);
    assert!(
        call(
            h,
            "workouts.start",
            &json!({"date":next,"day_id":s["day_id"]})
        )
        .is_err()
    );
    occurrence["date"] = json!(next);
    let workout = call(h, "workouts.start", &occurrence).unwrap()["result"].clone();
    assert!(workout.is_string());
    assert_eq!(
        call(h, "workouts.start", &occurrence).unwrap()["result"],
        workout
    );
    let detail =
        || call(h, "workouts.get", &json!({"id":workout})).unwrap()["data"]["exercises"].clone();
    let ex = detail();
    assert_ne!(ex[0]["item_id"], ex[1]["item_id"]);
    assert_eq!(ex[0]["exercise_id"], ex[1]["exercise_id"]);
    let mut args = json!({"workout_id":workout,"exercise_id":ex[1]["exercise_id"]});
    assert!(call(h, "workouts.add_set", &args).is_err());
    args["item_id"] = ex[1]["item_id"].clone();
    call(h, "workouts.add_set", &args).unwrap();
    assert_eq!(detail()[0]["sets"].as_array().unwrap().len(), 2);
    assert_eq!(detail()[1]["sets"].as_array().unwrap().len(), 2);
    call(
        h,
        "workouts.record_result",
        &json!({"workout_id":workout,"item_id":ex[0]["item_id"],"result":"2 RIR"}),
    )
    .unwrap();
    assert_eq!(detail()[0]["result"], "2 RIR");
    assert!(detail()[1]["result"].is_null());
    call(h, "workouts.remove_exercise", &args).unwrap();
    assert_eq!(detail()[0]["item_id"], ex[0]["item_id"]);
    assert_eq!(detail().as_array().unwrap().len(), 1);
}
