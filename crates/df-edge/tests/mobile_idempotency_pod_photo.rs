//! Post-v1.3.0 roadmap item 5 — mobile outbox idempotency + POD
//! photo upload/storage, end to end against a real edge:
//!
//! * A POD / PO-receive / count-scan / count-reconcile replayed
//!   with the same client idempotency key returns the original
//!   result and applies nothing again (one pod row, one receive
//!   in stock, one `count_adj` entry).
//! * A POD photo uploads as bytes, is stored server-side under a
//!   content-addressed name, reads back byte-identical, and a POD
//!   submitted against a tampered stored file (or a wrong hash)
//!   is refused — while a legacy device-local photo reference
//!   still closes out as before.

use base64::{Engine, engine::general_purpose::STANDARD as BASE64_STANDARD};
use chrono::Utc;
use df_db::models::{Organization, Product, Store};
use df_domain::{Currency, Money};
use df_edge::{
    AssignDeliveryRequest, CreateDeliveryRequest, CreatePoLineRequest, CreatePurchaseOrderRequest,
    Edge, EdgeConfig, MockTerminal, ReceivePoLineRequest, ReceivePurchaseOrderRequest,
    ReconcileCountRequest, SaleInput, SaleLineInput, ScanCountRequest, SetDeliveryStatusRequest,
    StartCountRequest, SubmitPodRequest, TenderInput, TenderKind, UploadPodPhotoRequest,
};
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn money(s: &str) -> Money {
    Money::from_str_amount(s, Currency::Usd).unwrap()
}

const STORE_ID: u128 = 0x1000;
const ORG_ID: u128 = 0x2000;
const PRODUCT_ID: u128 = 0x3000;

async fn test_edge() -> (Edge, std::path::PathBuf) {
    let config = EdgeConfig {
        store_id: Uuid::from_u128(STORE_ID),
        org_id: Uuid::from_u128(ORG_ID),
        db_url: "sqlite::memory:".to_string(),
        store_name: "Test Paint Co".to_string(),
        currency: Currency::Usd,
        surcharge_rules: EdgeConfig::default_surcharge_rules(Currency::Usd),
    };
    let edge = Edge::open(config).await.unwrap();
    let photo_dir = std::env::temp_dir().join(format!(
        "decor-pos-pod-photos-{}-{}",
        std::process::id(),
        Uuid::now_v7().as_simple()
    ));
    edge.set_pod_photo_dir(photo_dir.clone());
    let pool = edge.pool();
    df_db::insert_organization(
        pool,
        &Organization {
            id: Uuid::from_u128(ORG_ID),
            name: "Test Paint Co".to_string(),
            default_currency: "USD".to_string(),
            enabled_modules: serde_json::json!({}),
            settings_json: serde_json::json!({}),
            created_at: Utc::now(),
        },
    )
    .await
    .unwrap();
    df_db::insert_store(
        pool,
        &Store {
            id: Uuid::from_u128(STORE_ID),
            org_id: Uuid::from_u128(ORG_ID),
            code: "MAIN".to_string(),
            name: "Main Store".to_string(),
            country_code: "US".to_string(),
            region_code: "CA".to_string(),
            postal_code: "90210".to_string(),
            currency: "USD".to_string(),
            tax_zone_id: Uuid::now_v7(),
            timezone: "America/Los_Angeles".to_string(),
            is_warehouse: false,
        },
    )
    .await
    .unwrap();
    df_db::insert_product(
        pool,
        &Product {
            id: Uuid::from_u128(PRODUCT_ID),
            org_id: Uuid::from_u128(ORG_ID),
            sku: "BM-REGAL-1G".to_string(),
            manufacturer_code: Some("BM".to_string()),
            name: "Regal Select Interior Gallon".to_string(),
            department_id: Uuid::now_v7(),
            class_id: None,
            product_line_id: None,
            primary_vendor_id: None,
            product_type: "paint_base".to_string(),
            base_uom: "gal".to_string(),
            list_price: dec("100.0000"),
            standard_cost: dec("50.0000"),
            avg_cost: dec("50.0000"),
            min_margin_pct: None,
            sheen: Some("Eggshell".to_string()),
            paint_base_code: Some("1X".to_string()),
            container_volume_ml: Some(3785),
            eco_fee_category: Some("architectural_paint".to_string()),
            tax_class_id: Uuid::now_v7(),
            prompt_template_id: None,
            upc: None,
            category: None,
            line_code: None,
            color_name: None,
            size_code: None,
            source_metadata: None,
            is_active: true,
            map: None,
            msrp: None,
        },
    )
    .await
    .unwrap();
    (edge, photo_dir)
}

fn cash_sale_input() -> SaleInput {
    SaleInput {
        salesperson_id: None,
        customer_id: None,
        job_id: None,
        lines: vec![SaleLineInput {
            product_id: Uuid::from_u128(PRODUCT_ID),
            sku: "BM-REGAL-1G".to_string(),
            description: "Regal Select Interior Gallon".to_string(),
            qty: dec("1"),
            uom: "gal".to_string(),
            unit_price: money("100.0000"),
            unit_cost: money("50.0000"),
        }],
        tenders: vec![TenderInput {
            kind: TenderKind::Cash,
            amount: None,
            reference: None,
        }],
        po_number: None,
        signature: None,
        job_name: None,
        price_level_id: None,
    }
}

/// A delivery out for delivery, ready for a POD.
async fn out_for_delivery(edge: &Edge) -> Uuid {
    let terminal = MockTerminal::new();
    let cashier = Uuid::from_u128(0x6000);
    edge.open_till(cashier, money("150.0000")).await.unwrap();
    let sale = edge.checkout(cash_sale_input(), &terminal).await.unwrap();
    let delivery = edge
        .create_delivery(CreateDeliveryRequest {
            transaction_id: Some(sale.transaction_id),
            customer_id: None,
            address_json: serde_json::json!({"street": "1 Main St", "city": "Vancouver"}),
            scheduled_date: None,
            priority: None,
            vehicle: None,
        })
        .await
        .unwrap();
    edge.assign_delivery(
        delivery.id,
        AssignDeliveryRequest {
            driver_id: Uuid::now_v7(),
            vehicle: None,
            actor_user_id: None,
            note: None,
        },
    )
    .await
    .unwrap();
    edge.set_delivery_status(
        delivery.id,
        SetDeliveryStatusRequest {
            status: "out_for_delivery".to_string(),
            actor_user_id: None,
            note: None,
        },
    )
    .await
    .unwrap();
    delivery.id
}

fn pod_request(photo_ref: &str, photo_sha256: &str, key: Option<String>) -> SubmitPodRequest {
    SubmitPodRequest {
        signature_b64: BASE64_STANDARD.encode(b"fake-png-signature-bytes"),
        photo_ref: Some(photo_ref.to_string()),
        photo_sha256: Some(photo_sha256.to_string()),
        received_by: "Dana Driver".to_string(),
        signed_at: None,
        actor_user_id: None,
        idempotency_key: key,
    }
}

async fn count_pod_rows(edge: &Edge) -> i64 {
    let row: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM delivery_pods")
        .fetch_one(edge.pool())
        .await
        .unwrap();
    row.0
}

#[tokio::test]
async fn pod_photo_upload_round_trip_and_replay() {
    let (edge, photo_dir) = test_edge().await;
    let delivery_id = out_for_delivery(&edge).await;

    // Upload: bytes in, stored ref + server hash out.
    let bytes = b"\xff\xd8\xff\xe0fake-jpeg-bytes";
    let uploaded = edge
        .upload_pod_photo(
            delivery_id,
            UploadPodPhotoRequest {
                filename: "delivery.jpg".to_string(),
                content_type: "image/jpeg".to_string(),
                photo_b64: BASE64_STANDARD.encode(bytes),
            },
        )
        .await
        .unwrap();
    assert!(uploaded.photo_ref.starts_with("pod-photos/"));
    assert!(uploaded.photo_ref.ends_with(".jpg"));
    assert_eq!(uploaded.size_bytes, bytes.len());
    assert_eq!(
        uploaded.sha256_hex,
        df_delivery::sha256_hex(bytes),
        "the server hash must match the bytes sent"
    );
    // The file really landed on disk, content-addressed.
    let stored = photo_dir
        .join(delivery_id.to_string())
        .join(format!("{}.jpg", uploaded.sha256_hex));
    assert_eq!(std::fs::read(&stored).unwrap(), bytes);
    // Re-uploading the same bytes is a no-op with the same ref.
    let again = edge
        .upload_pod_photo(
            delivery_id,
            UploadPodPhotoRequest {
                filename: "renamed.jpg".to_string(),
                content_type: "image/jpeg".to_string(),
                photo_b64: BASE64_STANDARD.encode(bytes),
            },
        )
        .await
        .unwrap();
    assert_eq!(again, uploaded);

    // Read-back before any POD exists errors (nothing to read).
    assert!(edge.get_pod_photo(delivery_id).await.is_err());

    // Submit the POD against the stored photo, with an
    // idempotency key — then replay the exact same key.
    let key = Uuid::now_v7().to_string();
    let delivered = edge
        .submit_pod(
            delivery_id,
            pod_request(&uploaded.photo_ref, &uploaded.sha256_hex, Some(key.clone())),
        )
        .await
        .unwrap();
    assert_eq!(delivered.status, "delivered");
    assert_eq!(count_pod_rows(&edge).await, 1);
    let replayed = edge
        .submit_pod(
            delivery_id,
            pod_request(&uploaded.photo_ref, &uploaded.sha256_hex, Some(key)),
        )
        .await
        .unwrap();
    assert_eq!(replayed, delivered, "replay returns the original close-out");
    assert_eq!(count_pod_rows(&edge).await, 1, "no second pod row");
    assert_eq!(
        edge.get_delivery_view(delivery_id).await.unwrap().status,
        "delivered"
    );

    // Read-back now works: the stored bytes, byte-identical.
    let (content_type, back) = edge.get_pod_photo(delivery_id).await.unwrap();
    assert_eq!(content_type, "image/jpeg");
    assert_eq!(back, bytes);

    // A POD with a fresh key on the delivered delivery is still
    // refused (the idempotency replay is the only second submit
    // that succeeds).
    assert!(
        edge.submit_pod(
            delivery_id,
            pod_request(
                &uploaded.photo_ref,
                &uploaded.sha256_hex,
                Some(Uuid::now_v7().to_string()),
            ),
        )
        .await
        .is_err()
    );
    let _ = std::fs::remove_dir_all(&photo_dir);
}

#[tokio::test]
async fn pod_photo_upload_rejects_bad_input() {
    let (edge, photo_dir) = test_edge().await;
    let delivery_id = out_for_delivery(&edge).await;

    // Not an image.
    assert!(
        edge.upload_pod_photo(
            delivery_id,
            UploadPodPhotoRequest {
                filename: "notes.txt".to_string(),
                content_type: "text/plain".to_string(),
                photo_b64: BASE64_STANDARD.encode(b"hello"),
            },
        )
        .await
        .is_err()
    );
    // Not base64.
    assert!(
        edge.upload_pod_photo(
            delivery_id,
            UploadPodPhotoRequest {
                filename: "x.jpg".to_string(),
                content_type: "image/jpeg".to_string(),
                photo_b64: "!!!not-base64!!!".to_string(),
            },
        )
        .await
        .is_err()
    );
    // Empty photo.
    assert!(
        edge.upload_pod_photo(
            delivery_id,
            UploadPodPhotoRequest {
                filename: "x.jpg".to_string(),
                content_type: "image/jpeg".to_string(),
                photo_b64: String::new(),
            },
        )
        .await
        .is_err()
    );
    // Over the 5 MB cap.
    let big = vec![0u8; df_edge::MAX_POD_PHOTO_BYTES + 1];
    assert!(
        edge.upload_pod_photo(
            delivery_id,
            UploadPodPhotoRequest {
                filename: "big.jpg".to_string(),
                content_type: "image/jpeg".to_string(),
                photo_b64: BASE64_STANDARD.encode(&big),
            },
        )
        .await
        .is_err()
    );
    // Unknown delivery.
    assert!(
        edge.upload_pod_photo(
            Uuid::now_v7(),
            UploadPodPhotoRequest {
                filename: "x.jpg".to_string(),
                content_type: "image/jpeg".to_string(),
                photo_b64: BASE64_STANDARD.encode(b"bytes"),
            },
        )
        .await
        .is_err()
    );
    // Nothing landed on disk for any of the rejections.
    assert!(!photo_dir.join(delivery_id.to_string()).exists());
    let _ = std::fs::remove_dir_all(&photo_dir);
}

#[tokio::test]
async fn pod_submit_refuses_tampered_stored_photo() {
    let (edge, photo_dir) = test_edge().await;
    let delivery_id = out_for_delivery(&edge).await;
    let bytes = b"\x89PNG-fake-png-bytes";
    let uploaded = edge
        .upload_pod_photo(
            delivery_id,
            UploadPodPhotoRequest {
                filename: "delivery.png".to_string(),
                content_type: "image/png".to_string(),
                photo_b64: BASE64_STANDARD.encode(bytes),
            },
        )
        .await
        .unwrap();

    // Wrong claimed hash: refused, nothing written.
    assert!(
        edge.submit_pod(
            delivery_id,
            pod_request(&uploaded.photo_ref, &"00".repeat(32), None),
        )
        .await
        .is_err()
    );
    assert_eq!(count_pod_rows(&edge).await, 0);

    // Tamper with the stored file, then submit with the right
    // hash: refused — the bytes no longer match the hash.
    let stored = photo_dir
        .join(delivery_id.to_string())
        .join(format!("{}.png", uploaded.sha256_hex));
    std::fs::write(&stored, b"\x89PNG-tampered").unwrap();
    assert!(
        edge.submit_pod(
            delivery_id,
            pod_request(&uploaded.photo_ref, &uploaded.sha256_hex, None),
        )
        .await
        .is_err()
    );
    assert_eq!(count_pod_rows(&edge).await, 0);

    // Delete the stored file: refused too.
    std::fs::remove_file(&stored).unwrap();
    assert!(
        edge.submit_pod(
            delivery_id,
            pod_request(&uploaded.photo_ref, &uploaded.sha256_hex, None),
        )
        .await
        .is_err()
    );

    // A legacy device-local reference still closes out as before
    // (the gate is signature + photo, unchanged).
    let delivered = edge
        .submit_pod(
            delivery_id,
            pod_request("pod-photo/on-device.jpg", &"ab".repeat(32), None),
        )
        .await
        .unwrap();
    assert_eq!(delivered.status, "delivered");
    assert_eq!(count_pod_rows(&edge).await, 1);
    let _ = std::fs::remove_dir_all(&photo_dir);
}

#[tokio::test]
async fn po_receive_replay_posts_stock_once() {
    let (edge, photo_dir) = test_edge().await;
    let store_id = Uuid::from_u128(STORE_ID);
    let product = Uuid::from_u128(PRODUCT_ID);
    let po = edge
        .create_purchase_order(CreatePurchaseOrderRequest {
            vendor_id: "VENDOR-A".to_string(),
            store_id: Some(store_id),
            lines: vec![CreatePoLineRequest {
                product_id: product,
                qty: dec("10"),
                uom: None,
                unit_cost: None,
            }],
        })
        .await
        .unwrap();
    let key = Uuid::now_v7().to_string();
    let receive = |key: Option<String>, qty: &str| ReceivePurchaseOrderRequest {
        lines: vec![ReceivePoLineRequest {
            line_id: None,
            product_id: product,
            qty: dec(qty),
        }],
        idempotency_key: key,
    };
    let first = edge
        .receive_purchase_order(po.id, receive(Some(key.clone()), "4"))
        .await
        .unwrap();
    assert_eq!(first.status, "partially_received");
    assert_eq!(first.lines[0].received_qty, dec("4"));
    let replayed = edge
        .receive_purchase_order(po.id, receive(Some(key), "4"))
        .await
        .unwrap();
    assert_eq!(replayed, first, "replay returns the original view");
    let balances = edge.inventory_balances(store_id).await.unwrap();
    let on_hand = balances
        .iter()
        .find(|balance| balance.product_id == product)
        .map(|balance| balance.on_hand)
        .unwrap_or(dec("0"));
    assert_eq!(on_hand, dec("4"), "stock posted exactly once");
    // A fresh key receives the remaining 6 normally.
    let done = edge
        .receive_purchase_order(po.id, receive(Some(Uuid::now_v7().to_string()), "6"))
        .await
        .unwrap();
    assert_eq!(done.status, "received");
    assert_eq!(done.lines[0].received_qty, dec("10"));
    let _ = std::fs::remove_dir_all(&photo_dir);
}

#[tokio::test]
async fn count_scan_and_reconcile_replays_apply_once() {
    let (edge, photo_dir) = test_edge().await;
    let store_id = Uuid::from_u128(STORE_ID);
    let product = Uuid::from_u128(PRODUCT_ID);
    // On-hand is 10 after a full PO receive (no key — a plain
    // live receive, not part of the replay test).
    let po = edge
        .create_purchase_order(CreatePurchaseOrderRequest {
            vendor_id: "VENDOR-A".to_string(),
            store_id: Some(store_id),
            lines: vec![CreatePoLineRequest {
                product_id: product,
                qty: dec("10"),
                uom: None,
                unit_cost: None,
            }],
        })
        .await
        .unwrap();
    edge.receive_purchase_order(
        po.id,
        ReceivePurchaseOrderRequest {
            lines: vec![ReceivePoLineRequest {
                line_id: None,
                product_id: product,
                qty: dec("10"),
            }],
            idempotency_key: None,
        },
    )
    .await
    .unwrap();

    let count = edge
        .start_count(StartCountRequest {
            store_id: Some(store_id),
            name: None,
            category: None,
            line_code: None,
            vendor_id: None,
        })
        .await
        .unwrap();
    // Scan 8 of 10, twice with the same key: one line, same view.
    let scan_key = Uuid::now_v7().to_string();
    let scan = |key: Option<String>| ScanCountRequest {
        product_id: product,
        counted_qty: dec("8"),
        idempotency_key: key,
        increment: false,
        reason: None,
    };
    let first = edge
        .scan_count(count.id, scan(Some(scan_key.clone())))
        .await
        .unwrap();
    assert_eq!(first.lines.len(), 1);
    assert_eq!(first.lines[0].counted_qty, dec("8"));
    let replayed = edge
        .scan_count(count.id, scan(Some(scan_key)))
        .await
        .unwrap();
    assert_eq!(replayed, first);

    // Reconcile twice with the same key: one -2 adjustment, one
    // `count_adj` ledger entry, on-hand 8.
    let reconcile_key = Uuid::now_v7().to_string();
    let reconcile = |key: Option<String>| ReconcileCountRequest {
        idempotency_key: key,
    };
    let report = edge
        .reconcile_count(count.id, reconcile(Some(reconcile_key.clone())))
        .await
        .unwrap();
    assert_eq!(report.adjustments.len(), 1);
    assert_eq!(report.adjustments[0].adjustment, dec("-2"));
    let replayed_report = edge
        .reconcile_count(count.id, reconcile(Some(reconcile_key)))
        .await
        .unwrap();
    assert_eq!(
        replayed_report, report,
        "replay returns the original report"
    );
    let balances = edge.inventory_balances(store_id).await.unwrap();
    let on_hand = balances
        .iter()
        .find(|balance| balance.product_id == product)
        .map(|balance| balance.on_hand)
        .unwrap_or(dec("0"));
    assert_eq!(on_hand, dec("8"), "the -2 adjustment posted exactly once");
    let ledger: Vec<(String,)> =
        sqlx::query_as("SELECT reason_type FROM inventory_ledger WHERE reason_type = 'count_adj'")
            .fetch_all(edge.pool())
            .await
            .unwrap();
    assert_eq!(ledger.len(), 1);
    let _ = std::fs::remove_dir_all(&photo_dir);
}
