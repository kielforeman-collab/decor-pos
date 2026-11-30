//! Remote HQ conflict client (post-v1.3.0, roadmap item 4):
//! [`RemoteHq::list_conflicts`] / [`RemoteHq::resolve_conflict`]
//! against a hand-rolled stub HQ (df-sync has no axum
//! dev-dependency, so the stub is a raw tokio TCP listener, like
//! the existing pull test — it routes on the request method).

use chrono::Utc;
use df_sync::{RemoteHq, SyncConflictRow};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

/// Minimal HTTP/1.1 stub: GET answers with `list_body`, POST with
/// `resolve_body` (or `resolve_status` when set — a 404 resolve
/// means "already resolved / not found"). Reads one request
/// (headers only — the POST JSON body is not needed to answer),
/// writes `Connection: close` + the body, and closes.
async fn run_stub_server(
    list_body: String,
    resolve_body: String,
    resolve_status: u16,
) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let list_body = list_body.clone();
            let resolve_body = resolve_body.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                let mut request = Vec::new();
                loop {
                    match socket.read(&mut buf).await {
                        Ok(0) => return,
                        Ok(n) => {
                            request.extend_from_slice(&buf[..n]);
                            if request.windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                        Err(_) => return,
                    }
                }
                let is_post = request.starts_with(b"POST");
                let (status_line, body) = if is_post {
                    (
                        format!(
                            "HTTP/1.1 {resolve_status} {}",
                            if resolve_status == 200 {
                                "OK"
                            } else {
                                "Not Found"
                            }
                        ),
                        resolve_body,
                    )
                } else {
                    ("HTTP/1.1 200 OK".to_string(), list_body)
                };
                let response = format!(
                    "{status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.flush().await;
            });
        }
    });
    addr
}

fn conflict_row(entry_id: Uuid) -> SyncConflictRow {
    SyncConflictRow {
        entry_id,
        store_id: Uuid::now_v7(),
        aggregate_type: "customer".to_string(),
        aggregate_id: Uuid::now_v7(),
        reason: "reference superseded by newer customer version".to_string(),
        payload: json!({"company_name": "Acme A-Side"}),
        created_at: Utc::now(),
        resolved_at: None,
        resolution_note: None,
    }
}

#[tokio::test]
async fn remote_hq_conflicts_list_and_resolve() {
    let entry_id = Uuid::now_v7();
    let list_body = serde_json::to_string(&vec![conflict_row(entry_id)]).unwrap();
    let resolve_body = json!({"entry_id": entry_id, "resolved": true}).to_string();
    let addr = run_stub_server(list_body, resolve_body, 200).await;
    let remote = RemoteHq::new(format!("http://{addr}"), "dfs_test-token".to_string());

    let conflicts = remote.list_conflicts(false).await.unwrap();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].entry_id, entry_id);
    assert_eq!(conflicts[0].aggregate_type, "customer");
    assert!(conflicts[0].resolved_at.is_none());

    let resolved = remote
        .resolve_conflict(entry_id, "Kept B-side; A-side reverted by pull.")
        .await
        .unwrap();
    assert!(resolved);
}

#[tokio::test]
async fn remote_hq_conflict_resolve_rejects_blank_note_and_maps_404_to_false() {
    let entry_id = Uuid::now_v7();
    let list_body = serde_json::to_string(&vec![conflict_row(entry_id)]).unwrap();
    // A 404 resolve body is never parsed — the client maps 404 to
    // Ok(false) before reading JSON.
    let addr = run_stub_server(list_body, String::new(), 404).await;
    let remote = RemoteHq::new(format!("http://{addr}"), "dfs_test-token".to_string());

    // Blank note is a client-side error, no request is sent.
    assert!(remote.resolve_conflict(entry_id, "   ").await.is_err());
    // 404 from HQ = already resolved / not found.
    assert!(!remote.resolve_conflict(entry_id, "note").await.unwrap());
}
