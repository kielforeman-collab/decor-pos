//! HTTP tests for the HQ sync-conflict proxy endpoints
//! (post-v1.3.0, roadmap item 4): `GET /pos/sync/conflicts` and
//! `POST /pos/sync/conflicts/{id}/resolve` forward to the
//! configured remote HQ; with no remote HQ configured they answer
//! 503, and the RBAC matrix matches dead-letter triage
//! (Manager/Admin only).

use axum::Router;
use axum::body::Body;
use axum::extract::Path;
use axum::http::{Method, Request, StatusCode};
use axum::response::Json;
use axum::routing::{get, post};
use rp_auth_http::test_support::seed_test_users;
use rp_domain::Currency;
use rp_edge::{Edge, EdgeConfig};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

const STORE_ID: u128 = 0xA100;
const ORG_ID: u128 = 0xA200;
const CONFLICT_ID: u128 = 0xA300;

fn edge_config() -> EdgeConfig {
    EdgeConfig {
        store_id: Uuid::from_u128(STORE_ID),
        org_id: Uuid::from_u128(ORG_ID),
        db_url: "sqlite::memory:".to_string(),
        store_name: "Conflicts Test Store".to_string(),
        currency: Currency::Usd,
        surcharge_rules: EdgeConfig::default_surcharge_rules(Currency::Usd),
    }
}

/// Stub HQ: serves the two rp-api conflict endpoints with canned
/// answers (one open conflict row; resolve always succeeds).
async fn run_stub_hq() -> String {
    async fn list_conflicts() -> Json<Value> {
        Json(json!([{
            "entry_id": Uuid::from_u128(CONFLICT_ID),
            "store_id": Uuid::from_u128(STORE_ID),
            "aggregate_type": "customer",
            "aggregate_id": Uuid::now_v7(),
            "reason": "reference superseded by newer customer version",
            "payload": {"company_name": "Acme A-Side"},
            "created_at": "2026-11-30T00:00:00Z",
            "resolved_at": null,
            "resolution_note": null,
        }]))
    }
    async fn resolve_conflict(Path(id): Path<Uuid>) -> Json<Value> {
        Json(json!({"entry_id": id, "resolved": true}))
    }
    let app = Router::new()
        .route("/api/v1/sync/conflicts", get(list_conflicts))
        .route(
            "/api/v1/sync/conflicts/{id}/resolve",
            post(resolve_conflict),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

async fn req(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = token {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    let body = match body {
        Some(v) => {
            builder = builder.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let res = app
        .clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

#[tokio::test]
async fn hq_conflicts_proxy_lists_and_resolves_with_rbac() {
    let edge = Edge::open(edge_config()).await.unwrap();
    edge.ensure_configured_store(None, None).await.unwrap();
    edge.set_remote_hq(run_stub_hq().await, "rss_test-token");
    let users = seed_test_users(edge.pool(), Uuid::from_u128(ORG_ID)).await;
    let app = rp_edge::http::router(edge);

    // Anon -> 401, Cashier -> 403 (same gate as dead-letters).
    let (status, _) = req(&app, Method::GET, "/pos/sync/conflicts", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = req(
        &app,
        Method::GET,
        "/pos/sync/conflicts",
        Some(&users.cashier.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Manager lists the HQ conflict row through the proxy.
    let (status, body) = req(
        &app,
        Method::GET,
        "/pos/sync/conflicts",
        Some(&users.manager.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "list conflicts: {body}");
    assert_eq!(body.as_array().map(|a| a.len()), Some(1));
    assert_eq!(
        body[0]["entry_id"].as_str(),
        Some(Uuid::from_u128(CONFLICT_ID).to_string().as_str())
    );
    assert_eq!(body[0]["aggregate_type"], "customer");
    assert_eq!(body[0]["resolved_at"], Value::Null);

    // Manager resolves it with an operator note.
    let (status, body) = req(
        &app,
        Method::POST,
        &format!(
            "/pos/sync/conflicts/{}/resolve",
            Uuid::from_u128(CONFLICT_ID)
        ),
        Some(&users.manager.token),
        Some(json!({"resolution_note": "Kept B-side rename."})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "resolve conflict: {body}");
    assert_eq!(body["updated"], true);

    // A blank note is a 400.
    let (status, _) = req(
        &app,
        Method::POST,
        &format!(
            "/pos/sync/conflicts/{}/resolve",
            Uuid::from_u128(CONFLICT_ID)
        ),
        Some(&users.manager.token),
        Some(json!({"resolution_note": "   "})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn hq_conflicts_without_remote_hq_is_503() {
    let edge = Edge::open(edge_config()).await.unwrap();
    edge.ensure_configured_store(None, None).await.unwrap();
    let users = seed_test_users(edge.pool(), Uuid::from_u128(ORG_ID)).await;
    let app = rp_edge::http::router(edge);

    let (status, _) = req(
        &app,
        Method::GET,
        "/pos/sync/conflicts",
        Some(&users.manager.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _) = req(
        &app,
        Method::POST,
        &format!(
            "/pos/sync/conflicts/{}/resolve",
            Uuid::from_u128(CONFLICT_ID)
        ),
        Some(&users.manager.token),
        Some(json!({"resolution_note": "x"})),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}
