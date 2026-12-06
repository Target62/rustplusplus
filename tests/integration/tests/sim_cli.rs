//! Drives the real `telemetry-sim` binary against an in-process HTTP server backed by the
//! reference ingest model, proving the CLI's print/post paths and header wiring end to end.

use csl_integration_tests::reference::ReferenceIngest;
use csl_integration_tests::sim::{DEFAULT_SECRET, DEFAULT_SERVER_ID, Scenario};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

type HttpRequest = (String, Vec<(String, String)>, Vec<u8>);

fn read_request(stream: &TcpStream) -> Option<HttpRequest> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line).ok()?;
    if request_line.is_empty() {
        return None;
    }
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let line = line.trim_end().to_string();
        if line.is_empty() {
            break;
        }
        let (k, v) = line.split_once(':')?;
        headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
    }
    let len: usize = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).ok()?;
    Some((request_line, headers, body))
}

fn serve(listener: TcpListener, model: Arc<Mutex<ReferenceIngest>>) {
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { break };
        let Some((line, headers, body)) = read_request(&stream) else {
            continue;
        };
        let header = |name: &str| {
            headers
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        let (status, payload) = if line.starts_with("POST /v1/telemetry/batch ") {
            let now = i64::try_from(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs(),
            )
            .unwrap();
            model.lock().unwrap().handle(
                now,
                &header("x-csl-server"),
                &header("x-csl-timestamp"),
                &header("x-csl-signature"),
                &body,
            )
        } else {
            (404, "{}".to_string())
        };
        let resp = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        let _ = stream.write_all(resp.as_bytes());
    }
}

fn start_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let model = Arc::new(Mutex::new(ReferenceIngest::new(
        DEFAULT_SERVER_ID,
        DEFAULT_SECRET.as_bytes(),
    )));
    std::thread::spawn(move || serve(listener, model));
    format!("http://{addr}")
}

fn sim() -> Command {
    Command::new(env!("CARGO_BIN_EXE_telemetry-sim"))
}

#[test]
fn post_every_scenario_to_a_reference_backend_meets_expectations() {
    for s in Scenario::ALL {
        // fresh model per scenario: scenarios share server id and would otherwise collide on seq
        let url = start_server();
        let out = sim()
            .args(["post", s.name(), "--url", &url])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{} failed:\n{text}\n{}",
            s.name(),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains("0 mismatch"), "{}: {text}", s.name());
    }
}

#[test]
fn post_detects_a_backend_that_accepts_forged_requests() {
    // Wrong secret on the sim side: the reference backend answers 401 to *every* request, so the
    // scenarios that expect acceptance must be reported as mismatches (non-zero exit).
    let url = start_server();
    let out = sim()
        .args([
            "post",
            "clutch",
            "--url",
            &url,
            "--secret",
            "not-the-secret",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("FAIL"));
}

#[test]
fn print_emits_json_lines_with_exact_signed_body_and_truth() {
    let out = sim()
        .args(["print", "clutch", "--now", "1796515200", "--truth"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines.len() >= 2);
    let first: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(first["path"], "/v1/telemetry/batch");
    let body = first["body_raw"].as_str().unwrap();
    let sig = first["headers"]["X-CSL-Signature"].as_str().unwrap();
    let ts = first["headers"]["X-CSL-Timestamp"].as_str().unwrap();
    assert_eq!(
        csl_telemetry::signing::verify(
            DEFAULT_SECRET.as_bytes(),
            ts,
            body.as_bytes(),
            sig,
            1_796_515_200
        ),
        Ok(())
    );
    let truth: serde_json::Value = serde_json::from_str(lines.last().unwrap()).unwrap();
    assert!(
        truth
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["type"] == "clutch")
    );
}

#[test]
fn unknown_scenario_and_bad_chunk_fail_cleanly() {
    assert!(
        !sim()
            .args(["print", "nope"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        !sim()
            .args(["print", "clutch", "--chunk", "501"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let list = sim().arg("list").output().unwrap();
    assert!(String::from_utf8_lossy(&list.stdout).contains("team-wipe"));
}
