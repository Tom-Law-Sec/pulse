//! Extract a PDF's text layer in a bounded child of the hub. Attachment bytes
//! travel through pipes. There are no uploaded paths, temporary files or network calls.
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const OUTPUT_LIMIT: usize = 4 << 20;
const UNREADABLE: &str = "This PDF can't be read. It may be damaged or password-protected.";
const MISSING: &str = "This PDF can't be read because the hub's reader is unavailable.";

fn decode(bytes: &[u8]) -> Result<String, i32> {
    if bytes.len() > super::MAX_FILE || !bytes.starts_with(b"%PDF-") {
        return Err(2);
    }
    let pdf = lopdf::Document::load_mem(bytes).map_err(|_| 2)?;
    if pdf.is_encrypted() {
        return Err(2);
    }
    let pages = pdf.get_pages();
    if pages.len() > 512 {
        return Err(4);
    }
    if pages.is_empty() {
        return Err(2);
    }
    let mut text = String::new();
    let mut readable = false;
    for page in pages.keys() {
        use std::fmt::Write as _;
        let content = pdf
            .extract_text_with_limit(&[*page], 8 << 20)
            .map_err(|_| 2)?;
        readable |= !content.trim().is_empty();
        writeln!(&mut text, "[Page {page}]\n{}", content.trim()).map_err(|_| 2)?;
        if text.len() > OUTPUT_LIMIT {
            return Err(4);
        }
    }
    if !readable {
        return Err(3);
    }
    Ok(text)
}

/// Internal worker entry point. Run before opening any database or starting Tokio.
pub fn pdf_worker() -> i32 {
    let mut bytes = Vec::new();
    if std::io::stdin()
        .take(super::MAX_FILE as u64 + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return 2;
    }
    let text = match decode(&bytes) {
        Ok(text) => text,
        Err(code) => return code,
    };
    if std::io::stdout().write_all(text.as_bytes()).is_err() {
        return 2;
    }
    0
}

fn worker(binary: &Path) -> Command {
    #[cfg(target_os = "linux")]
    if Path::new("/usr/bin/prlimit").exists() {
        let mut cmd = Command::new("/usr/bin/prlimit");
        cmd.args(["--as=536870912", "--cpu=10", "--"]).arg(binary);
        return cmd;
    }
    Command::new(binary)
}

pub(super) fn extract(binary: Option<&Path>, bytes: &[u8]) -> Result<String, String> {
    if bytes.len() < 10 || !bytes.starts_with(b"%PDF-") || bytes.len() > super::MAX_FILE {
        return Err(UNREADABLE.into());
    }
    static READER: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = READER
        .try_lock()
        .map_err(|_| "Another PDF is being read. Try again shortly.")?;
    let mut command = worker(binary.ok_or(MISSING)?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .env_clear()
        .arg("--pdf-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| MISSING)?;
    let mut input = child.stdin.take().ok_or(UNREADABLE)?;
    let output = child.stdout.take().ok_or(UNREADABLE)?;
    let data = std::thread::scope(|scope| -> Result<Vec<u8>, String> {
        // Drain concurrently, even on a large file. Terminate our own worker if
        // decoding stalls or stdout exceeds the bounded reader.
        let writer = scope.spawn(move || input.write_all(bytes));
        let reader = scope.spawn(move || {
            let mut data = Vec::new();
            output
                .take(OUTPUT_LIMIT as u64 + 1)
                .read_to_end(&mut data)?;
            Ok::<_, std::io::Error>(data)
        });
        let start = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) if start.elapsed() < Duration::from_secs(12) => {
                    std::thread::sleep(Duration::from_millis(12))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("PDF text extraction timed out. Try a smaller document.".into());
                }
            }
        };
        let data = reader
            .join()
            .map_err(|_| UNREADABLE)?
            .map_err(|_| UNREADABLE)?;
        if data.len() > OUTPUT_LIMIT {
            return Err("PDF text exceeds 4 MiB. Send fewer pages.".into());
        }
        writer
            .join()
            .map_err(|_| UNREADABLE)?
            .map_err(|_| UNREADABLE)?;
        if status.code() == Some(3) {
            return Err(
                "This PDF has no readable text layer. Use OCR or attach images of the pages."
                    .into(),
            );
        }
        if status.code() == Some(4) {
            return Err("PDF too large. Send fewer pages.".into());
        }
        if !status.success() {
            return Err(UNREADABLE.into());
        }
        Ok(data)
    })?;
    String::from_utf8(data).map_err(|_| UNREADABLE.into())
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires a private PDF fixture"]
    fn local_fixture_pdf() {
        let data = std::fs::read(std::env::var_os("PULSE_TEST_PDF").expect("PDF fixture")).unwrap();
        let text = super::decode(&data).unwrap();
        assert_eq!(text.matches("[Page ").count(), 26);
        for expected in [
            "[Page 6]",
            "Week 01",
            "Week 16",
            "Loop A",
            "Loop D",
            "Farmer carry",
            "Include the final recovery",
            "[Page 26]",
        ] {
            assert!(text.contains(expected), "missing {expected}");
        }
        println!(
            "26 PDF pages extracted from original attachment bytes ({} bytes of text)",
            text.len()
        );
    }
}
