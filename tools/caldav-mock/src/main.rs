//! `cargo run -p caldav-mock -- [port]`: a demo server for the emulator (reach it at
//! `http://10.0.2.2:<port>/dav/` from a debug build). User `demo`, password `demo-app-password`.
//! Test data only; nothing here is real.

fn main() {
    let port = std::env::args().nth(1).unwrap_or_else(|| "5232".into());
    let srv =
        caldav_mock::MockServer::start(&format!("127.0.0.1:{port}"), "demo", "demo-app-password");
    {
        let mut s = srv.state.lock().expect("state");
        let cal = caldav_mock::CAL;
        let ev = |uid: &str, body: &str| {
            format!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//mock//EN\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20261201T080000Z\r\nLAST-MODIFIED:20261201T080000Z\r\n{body}END:VEVENT\r\nEND:VCALENDAR\r\n"
            )
        };
        s.put(&format!("{cal}dentist.ics"), &ev("dentist", "DTSTART;TZID=Europe/London:20261214T153000\r\nDTEND;TZID=Europe/London:20261214T161500\r\nSUMMARY:Dentist\r\nLOCATION:High St Clinic\r\n"));
        s.put(&format!("{cal}standup.ics"), &ev("standup", "DTSTART;TZID=Europe/London:20261207T090000\r\nDTEND;TZID=Europe/London:20261207T091500\r\nRRULE:FREQ=WEEKLY;BYDAY=MO,WE,FR\r\nSUMMARY:Team standup\r\n"));
        s.put(&format!("{cal}xmas.ics"), &ev("xmas", "DTSTART;VALUE=DATE:20261224\r\nDTEND;VALUE=DATE:20261227\r\nSUMMARY:Christmas break\r\n"));
        s.put(
            &format!("{cal}call.ics"),
            &ev(
                "call",
                "DTSTART:20261215T180000Z\r\nDTEND:20261215T183000Z\r\nSUMMARY:Call with Sam\r\n",
            ),
        );
    }
    println!(
        "mock CalDAV at http://127.0.0.1:{port}/dav/ (emulator: http://10.0.2.2:{port}/dav/), user demo"
    );
    loop {
        std::thread::park();
    }
}
