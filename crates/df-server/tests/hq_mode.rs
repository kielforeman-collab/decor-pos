//! `df-server hq` smoke test: the mode starts against an in-memory
//! SQLite database, migrates it, and answers `/health`; an admin
//! route without a token is 401 (the Phase 7 gate applies on HQ
//! exactly as on `df-api`).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn spawn_hq(port: u16) -> Child {
    let exe = env!("CARGO_BIN_EXE_df-server");
    Command::new(exe)
        .args([
            "hq",
            "--db",
            "sqlite::memory:",
            "--org-id",
            "00000000-0000-7000-8000-000000002000",
            "--listen",
            &format!("127.0.0.1:{port}"),
        ])
        .spawn()
        .expect("spawn df-server hq")
}

fn get(port: u16, path: &str) -> Option<String> {
    let mut stream = TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}").parse().unwrap(),
        Duration::from_millis(500),
    )
    .ok()?;
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let mut buf = String::new();
    stream.read_to_string(&mut buf).ok()?;
    Some(buf)
}

fn post(port: u16, path: &str, body: &str) -> Option<String> {
    let mut stream = TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}").parse().unwrap(),
        Duration::from_millis(500),
    )
    .ok()?;
    stream
        .write_all(
            format!(
                "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut buf = String::new();
    stream.read_to_string(&mut buf).ok()?;
    Some(buf)
}

fn get_authed(port: u16, path: &str, token: &str) -> Option<String> {
    let mut stream = TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}").parse().unwrap(),
        Duration::from_millis(500),
    )
    .ok()?;
    stream
        .write_all(
            format!(
                "GET {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let mut buf = String::new();
    stream.read_to_string(&mut buf).ok()?;
    Some(buf)
}

/// Pull the `dfp_...` session token out of a raw HTTP response
/// body (`"token":"dfp_..."`).
fn extract_token(response: &str) -> String {
    let marker = "\"token\":\"";
    let start = response
        .find(marker)
        .map(|i| i + marker.len())
        .expect("response carries a session token");
    let end = response[start..]
        .find('"')
        .map(|i| start + i)
        .expect("token is quoted");
    response[start..end].to_string()
}

fn wait_for_health(port: u16, child: &mut Child) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Some(response) = get(port, "/health")
            && response.contains("200")
        {
            return response;
        }
        if let Ok(Some(status)) = child.try_wait() {
            panic!("df-server hq exited early with {status}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("hq did not answer /health in 15s");
}

#[test]
fn hq_mode_starts_migrates_and_gates_admin_routes() {
    let port = free_port();
    let mut child = spawn_hq(port);
    let health = wait_for_health(port, &mut child);
    assert!(health.contains(r#""version":"1.5.0""#), "{health}");
    // Admin routes are gated: no token is a 401, not a 503 (the
    // pool is configured) and not a 200 (the gate is live).
    let balances = get(port, "/api/v1/inventory/balances").expect("hq answers");
    assert!(balances.contains("401"), "{balances}");
    // The OpenAPI document stays public.
    let openapi = get(port, "/api-docs/openapi.json").expect("hq answers");
    assert!(openapi.contains("200"), "{openapi}");
    child.kill().expect("kill hq");
    let _ = child.wait();
}

/// A spawned `df-server hq` that is killed on drop, so a failed
/// assertion mid-test cannot leave an orphan server behind holding
/// the test runner's pipes open.
struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn hq_setup_page_first_run_flow() {
    let port = free_port();
    let mut child = KillOnDrop(spawn_hq(port));
    let _health = wait_for_health(port, &mut child.0);

    // The setup page is public HTML: the form + the status check
    // it runs on load, served as text/html.
    let page = get(port, "/setup").expect("hq answers /setup");
    assert!(page.contains("200"), "{page}");
    assert!(page.contains("text/html"), "{page}");
    assert!(page.contains("Head office setup"), "{page}");
    assert!(page.contains("setup-form"), "{page}");
    assert!(page.contains("/api/v1/auth/setup-status"), "{page}");

    // Fresh database: setup is still needed.
    let status = get(port, "/api/v1/auth/setup-status").expect("hq answers");
    assert!(status.contains(r#""needs_setup":true"#), "{status}");

    // Create the first admin through the same endpoint the page
    // posts to; the 201 carries a session token.
    let created = post(
        port,
        "/api/v1/auth/setup",
        r#"{"email":"admin@example.invalid","display_name":"Admin","password":"correct horse battery staple"}"#,
    )
    .expect("hq answers setup");
    assert!(created.contains("201"), "{created}");
    let token = extract_token(&created);
    assert!(token.starts_with("dfp_"), "{token}");

    // Setup is done now: status flips, and a second setup is a
    // 409 that creates nothing.
    let status = get(port, "/api/v1/auth/setup-status").expect("hq answers");
    assert!(status.contains(r#""needs_setup":false"#), "{status}");
    let again = post(
        port,
        "/api/v1/auth/setup",
        r#"{"email":"second@example.invalid","password":"correct horse battery staple"}"#,
    )
    .expect("hq answers setup");
    assert!(again.contains("409"), "{again}");

    // The new admin's token opens a gated route: login works.
    // (`inventory/balances` needs a store id in the query — any
    // UUID does; the fresh HQ simply has no balances for it yet.)
    let balances = get_authed(
        port,
        "/api/v1/inventory/balances?store_id=00000000-0000-7000-8000-000000002001",
        &token,
    )
    .expect("hq answers");
    assert!(balances.contains("200"), "{balances}");
}
