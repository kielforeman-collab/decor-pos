//! SQLite tests for the GUI product import (`rp_db::product_import`).
//!
//! Covers: create-then-update on re-import (no duplicates), a
//! duplicate SKU inside one file, bad rows failing without failing
//! the batch, and the malformed shifted row from the real Benjamin
//! Moore price list (sheet row 1012: every cell holds `K7931X-001`).

use chrono::Utc;
use rp_db::models::{Organization, Store};
use rp_db::{
    Dialect, ImportProductRow, connect, container_fl_oz_for_size, container_volume_ml_for_size,
    get_product_by_sku, import_products, list_colorants_for_org, list_products_for_org, migrate,
};
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

async fn test_pool() -> rp_db::AnyPool {
    let pool = connect("sqlite::memory:").await.unwrap();
    migrate(&pool, Dialect::Sqlite).await.unwrap();
    pool
}

async fn test_org(pool: &rp_db::AnyPool) -> Uuid {
    let org = Organization {
        id: Uuid::now_v7(),
        name: "Test Paint Co".to_string(),
        default_currency: "USD".to_string(),
        enabled_modules: serde_json::json!({"core_pos": true}),
        settings_json: serde_json::json!({}),
        created_at: Utc::now(),
    };
    let id = org.id;
    rp_db::insert_organization(pool, &org).await.unwrap();
    id
}

fn row(sheet_row: usize, sku: &str, name: &str, net: &str, list: &str) -> ImportProductRow {
    ImportProductRow {
        row: sheet_row,
        sku: sku.to_string(),
        name: name.to_string(),
        category: "REGAL SELECT INTERIOR".to_string(),
        line: "0F403".to_string(),
        color: "01".to_string(),
        size: "001".to_string(),
        upc: "023906119027".to_string(),
        msrp: "$108.99".to_string(),
        map: "$96.99".to_string(),
        net_price: net.to_string(),
        list_price: list.to_string(),
        brand_code: "BMC".to_string(),
        source_metadata: None,
    }
}

#[tokio::test]
async fn import_creates_then_updates_on_reimport() {
    let pool = test_pool().await;
    let org_id = test_org(&pool).await;
    let rows = vec![
        row(
            2,
            "F40301-001",
            "REGAL SELECT HB SG-WHITE",
            "$57.74",
            "$58.18",
        ),
        row(
            3,
            "0229B1-004",
            "GENNEX WB CLRNT -THALO BLUE",
            "$39.34",
            "$39.64",
        ),
    ];
    let first = import_products(&pool, org_id, None, &rows).await.unwrap();
    assert_eq!(first.created, 2);
    assert_eq!(first.updated, 0);
    assert_eq!(first.failed, 0);

    // Re-import with new prices: updates, never duplicates.
    let repriced = vec![
        row(
            2,
            "F40301-001",
            "REGAL SELECT HB SG-WHITE",
            "$59.00",
            "$60.00",
        ),
        row(
            3,
            "0229B1-004",
            "GENNEX WB CLRNT -THALO BLUE",
            "$39.34",
            "$39.64",
        ),
    ];
    let second = import_products(&pool, org_id, None, &repriced)
        .await
        .unwrap();
    assert_eq!(second.created, 0);
    assert_eq!(second.updated, 2);
    assert_eq!(second.failed, 0);

    let products = list_products_for_org(&pool, org_id).await.unwrap();
    assert_eq!(products.len(), 2);
    let regal = products.iter().find(|p| p.sku == "F40301-001").unwrap();
    assert_eq!(regal.list_price, dec("60.00"));
    assert_eq!(regal.standard_cost, dec("59.00"));
    assert_eq!(regal.avg_cost, dec("59.00"));
    assert_eq!(regal.manufacturer_code.as_deref(), Some("BMC"));
    assert_eq!(regal.name, "REGAL SELECT HB SG-WHITE");
}

#[tokio::test]
async fn import_duplicate_sku_inside_one_file_fails_second_row_only() {
    let pool = test_pool().await;
    let org_id = test_org(&pool).await;
    let rows = vec![
        row(
            2,
            "F40301-001",
            "REGAL SELECT HB SG-WHITE",
            "$57.74",
            "$58.18",
        ),
        row(
            3,
            "F40301-001",
            "REGAL SELECT HB SG-WHITE (again)",
            "$57.74",
            "$58.18",
        ),
        row(
            4,
            "0229B1-004",
            "GENNEX WB CLRNT -THALO BLUE",
            "$39.34",
            "$39.64",
        ),
    ];
    let result = import_products(&pool, org_id, None, &rows).await.unwrap();
    assert_eq!(result.created, 2);
    assert_eq!(result.failed, 1);
    assert_eq!(result.failures.len(), 1);
    assert_eq!(result.failures[0].row, 3);
    assert_eq!(result.failures[0].sku, "F40301-001");
    assert!(
        result.failures[0].reason.contains("duplicate"),
        "reason names the problem: {}",
        result.failures[0].reason
    );
    assert_eq!(list_products_for_org(&pool, org_id).await.unwrap().len(), 2);
}

#[tokio::test]
async fn import_bad_rows_do_not_fail_the_batch() {
    let pool = test_pool().await;
    let org_id = test_org(&pool).await;
    let rows = vec![
        row(
            2,
            "F40301-001",
            "REGAL SELECT HB SG-WHITE",
            "$57.74",
            "$58.18",
        ),
        row(3, "", "Missing SKU", "$1.00", "$2.00"),
        row(4, "SKU-NAMELESS", "", "$1.00", "$2.00"),
        row(5, "SKU-BADPRICE", "Bad price", "not-a-price", "$2.00"),
        row(6, "SKU-NEGATIVE", "Negative price", "$1.00", "-$2.00"),
        row(
            7,
            "0229B1-004",
            "GENNEX WB CLRNT -THALO BLUE",
            "$39.34",
            "$39.64",
        ),
    ];
    let result = import_products(&pool, org_id, None, &rows).await.unwrap();
    assert_eq!(result.created, 2);
    assert_eq!(result.updated, 0);
    assert_eq!(result.failed, 4);
    assert_eq!(
        result.failures.iter().map(|f| f.row).collect::<Vec<_>>(),
        vec![3, 4, 5, 6]
    );
    assert_eq!(list_products_for_org(&pool, org_id).await.unwrap().len(), 2);
}

#[tokio::test]
async fn import_malformed_shifted_row_is_rejected() {
    let pool = test_pool().await;
    let org_id = test_org(&pool).await;
    // Sheet row 1012 of the real price list: every cell holds the
    // same SKU-like string — a shifted row, not a product.
    let mut bad = row(1012, "K7931X-001", "K7931X-001", "K7931X-001", "K7931X-001");
    bad.category = "K7931X-001".to_string();
    bad.size = "K7931X-001".to_string();
    bad.upc = "K7931X-001".to_string();
    bad.msrp = "K7931X-001".to_string();
    bad.map = "K7931X-001".to_string();
    bad.brand_code = "K7931X-001".to_string();
    let rows = vec![
        row(
            2,
            "F40301-001",
            "REGAL SELECT HB SG-WHITE",
            "$57.74",
            "$58.18",
        ),
        bad,
    ];
    let result = import_products(&pool, org_id, None, &rows).await.unwrap();
    assert_eq!(result.created, 1);
    assert_eq!(result.failed, 1);
    assert_eq!(result.failures[0].row, 1012);
    assert_eq!(result.failures[0].sku, "K7931X-001");
    assert!(
        result.failures[0].reason.contains("price"),
        "reason names the price problem: {}",
        result.failures[0].reason
    );
    assert_eq!(list_products_for_org(&pool, org_id).await.unwrap().len(), 1);
}

fn gennex_row(
    sheet_row: usize,
    sku: &str,
    name: &str,
    size: &str,
    net: &str,
    list: &str,
) -> ImportProductRow {
    ImportProductRow {
        row: sheet_row,
        sku: sku.to_string(),
        name: name.to_string(),
        category: "COLORANT".to_string(),
        line: "00229".to_string(),
        color: "".to_string(),
        size: size.to_string(),
        upc: "".to_string(),
        msrp: "$45.00".to_string(),
        map: "$41.00".to_string(),
        net_price: net.to_string(),
        list_price: list.to_string(),
        brand_code: "BMC".to_string(),
        source_metadata: None,
    }
}

async fn test_store(pool: &rp_db::AnyPool, org_id: Uuid) -> Uuid {
    let store = Store {
        id: Uuid::now_v7(),
        org_id,
        code: "MAIN".to_string(),
        name: "Main Store".to_string(),
        country_code: "CA".to_string(),
        region_code: "BC".to_string(),
        postal_code: "V7N 1A1".to_string(),
        currency: "CAD".to_string(),
        tax_zone_id: Uuid::now_v7(),
        timezone: "America/Vancouver".to_string(),
        is_warehouse: false,
    };
    let id = store.id;
    rp_db::insert_store(pool, &store).await.unwrap();
    id
}

#[tokio::test]
async fn import_gennex_rows_store_msrp_map_volume_and_colorant() {
    let pool = test_pool().await;
    let org_id = test_org(&pool).await;
    let store_id = test_store(&pool, org_id).await;
    // Real Benjamin Moore price-book values (10005510, July 17 2026):
    // S1 is black; quart NET $39.34 / List $39.64, gallon $157.41 / $158.60.
    let quart = gennex_row(
        2,
        "0229S1-004",
        "GENNEX WB CLRNT -BLACK",
        "004",
        "$39.34",
        "$39.64",
    );
    let result = import_products(&pool, org_id, Some(store_id), &[quart])
        .await
        .unwrap();
    assert_eq!(result.created, 1);
    assert_eq!(result.failed, 0);

    let product = get_product_by_sku(&pool, org_id, "0229S1-004")
        .await
        .unwrap();
    assert_eq!(product.msrp, Some(dec("45.00")));
    assert_eq!(product.map, Some(dec("41.00")));
    assert_eq!(product.container_volume_ml, Some(946));

    // One colorant row for code S1: NET $39.34 / 32 fl oz per quart.
    let colorants = list_colorants_for_org(&pool, org_id).await.unwrap();
    assert_eq!(colorants.len(), 1);
    assert_eq!(colorants[0].system_name, "Gennex");
    assert_eq!(colorants[0].code, "S1");
    assert_eq!(colorants[0].name, "GENNEX WB CLRNT -BLACK");
    assert_eq!(colorants[0].cost_per_fl_oz, dec("1.229375"));
    assert_eq!(colorants[0].shots_per_fl_oz, 32);

    // Re-importing the gallon of the same colorant updates the one
    // colorant row (cost per fl oz from the gallon: $157.41 / 128)
    // instead of creating a second S1.
    let gallon = gennex_row(
        3,
        "0229S1-001",
        "GENNEX WB CLRNT -BLACK",
        "001",
        "$157.41",
        "$158.60",
    );
    let result = import_products(&pool, org_id, Some(store_id), &[gallon])
        .await
        .unwrap();
    assert_eq!(result.created, 1);
    let product = get_product_by_sku(&pool, org_id, "0229S1-001")
        .await
        .unwrap();
    assert_eq!(product.container_volume_ml, Some(3785));
    let colorants = list_colorants_for_org(&pool, org_id).await.unwrap();
    assert_eq!(colorants.len(), 1);
    assert_eq!(colorants[0].cost_per_fl_oz, dec("1.229765625"));

    // A colorant from another line (00233, same COLORANT category)
    // imports as a product but gets no Gennex colorant row: the
    // category spans three colorant systems in the real book.
    let other = ImportProductRow {
        row: 4,
        sku: "023301-004".to_string(),
        name: "COLORANT -WHITE".to_string(),
        category: "COLORANT BM PREM".to_string(),
        line: "00233".to_string(),
        color: "01".to_string(),
        size: "004".to_string(),
        upc: "".to_string(),
        msrp: "$45.00".to_string(),
        map: "$41.00".to_string(),
        net_price: "$39.34".to_string(),
        list_price: "$39.64".to_string(),
        brand_code: "BMC".to_string(),
        source_metadata: None,
    };
    let result = import_products(&pool, org_id, Some(store_id), &[other])
        .await
        .unwrap();
    assert_eq!(result.created, 1);
    let colorants = list_colorants_for_org(&pool, org_id).await.unwrap();
    assert_eq!(colorants.len(), 1);
    assert_eq!(colorants[0].code, "S1");
}

#[test]
fn size_codes_map_to_container_volumes() {
    // Numeric BM size codes from the real price book.
    assert_eq!(container_volume_ml_for_size("001"), Some(3785));
    assert_eq!(container_volume_ml_for_size("004"), Some(946));
    assert_eq!(container_volume_ml_for_size("005"), Some(18927));
    assert_eq!(container_volume_ml_for_size("006"), Some(237));
    // Word forms, as a browser import might send them.
    assert_eq!(container_volume_ml_for_size("GAL"), Some(3785));
    assert_eq!(container_volume_ml_for_size("gallon"), Some(3785));
    assert_eq!(container_volume_ml_for_size("QT"), Some(946));
    assert_eq!(container_volume_ml_for_size("quart"), Some(946));
    assert_eq!(container_volume_ml_for_size("PAIL"), Some(18927));
    assert_eq!(container_volume_ml_for_size("5-GAL"), Some(18927));
    assert_eq!(container_volume_ml_for_size("SAMPLE"), Some(237));
    // Kits, eaches, packaging and malformed values carry no volume.
    assert_eq!(container_volume_ml_for_size("014"), None);
    assert_eq!(container_volume_ml_for_size("000"), None);
    assert_eq!(container_volume_ml_for_size(""), None);
    assert_eq!(container_volume_ml_for_size("K7931X-001"), None);
    // Fluid ounces follow the same size: quart 32, gallon 128.
    assert_eq!(container_fl_oz_for_size("004"), Some(dec("32")));
    assert_eq!(container_fl_oz_for_size("001"), Some(dec("128")));
    assert_eq!(container_fl_oz_for_size("005"), Some(dec("640")));
    assert_eq!(container_fl_oz_for_size("006"), Some(dec("8")));
    assert_eq!(container_fl_oz_for_size("014"), None);
}

#[tokio::test]
async fn import_sundry_rows_get_each_uom_and_sundry_type() {
    let pool = test_pool().await;
    let org_id = test_org(&pool).await;
    // A Bennett sundries row: size is a brush dimension, not a
    // paint volume, so the product sells by the each. List price
    // here is the frontend's derived value (dealer cost $6.38 ×
    // the 2.4× sundries markup = $15.31); the backend just stores
    // what it is sent.
    let brush = ImportProductRow {
        row: 2,
        sku: "PN 9999 38".to_string(),
        name: "Precision Edging Chinex Brush".to_string(),
        category: "Paint Brushes".to_string(),
        line: "Chinex Professional".to_string(),
        color: String::new(),
        size: "1-1/2\" (38mm)".to_string(),
        upc: "772783115430".to_string(),
        msrp: String::new(),
        map: String::new(),
        net_price: "$6.38".to_string(),
        list_price: "$15.31".to_string(),
        brand_code: String::new(),
        source_metadata: None,
    };
    let paint = row(
        3,
        "F40301-001",
        "REGAL SELECT HB SG-WHITE",
        "$57.74",
        "$58.18",
    );
    let result = import_products(&pool, org_id, None, &[brush, paint])
        .await
        .unwrap();
    assert_eq!(result.created, 2);
    assert_eq!(result.failed, 0);

    let brush_product = get_product_by_sku(&pool, org_id, "PN 9999 38")
        .await
        .unwrap();
    assert_eq!(brush_product.product_type, "sundry");
    assert_eq!(brush_product.base_uom, "ea");
    assert_eq!(brush_product.container_volume_ml, None);
    assert_eq!(brush_product.list_price, dec("15.31"));
    assert_eq!(brush_product.standard_cost, dec("6.38"));
    assert_eq!(brush_product.upc.as_deref(), Some("772783115430"));

    let paint_product = get_product_by_sku(&pool, org_id, "F40301-001")
        .await
        .unwrap();
    assert_eq!(paint_product.product_type, "paint_base");
    assert_eq!(paint_product.base_uom, "gal");
    assert_eq!(paint_product.container_volume_ml, Some(3785));
}

#[tokio::test]
async fn import_preserves_upc_catalog_fields_and_full_source_metadata() {
    let pool = test_pool().await;
    let org_id = test_org(&pool).await;
    let store_id = test_store(&pool, org_id).await;

    let mut full_row = row(
        2,
        "F40301-001",
        "REGAL SELECT HB SG-WHITE",
        "$57.74",
        "$58.18",
    );
    full_row.source_metadata = Some(serde_json::json!({
        "SKU": "F40301-001",
        "Product Name": "REGAL SELECT HB SG-WHITE",
        "French Description": "REGAL SELECT INT SEMI-LUSTRE BLANC",
        "Category": "REGAL SELECT INTERIOR",
        "French Category Name": "REGAL SELECT INTERIEUR",
        "Line": "0F403",
        "Color": "01",
        "Size": "001",
        "Product UPC": "023906119027",
        "Brand Discount Y/N": "Y",
        "Brand Discount": "5%",
        "Attention: Net Price Change": "YES",
        "Attention: New Catalog SKU": "NO"
    }));

    let res = import_products(&pool, org_id, Some(store_id), &[full_row])
        .await
        .unwrap();
    assert_eq!(res.created, 1);
    assert_eq!(res.failed, 0);

    let product = get_product_by_sku(&pool, org_id, "F40301-001")
        .await
        .unwrap();
    assert_eq!(product.upc.as_deref(), Some("023906119027"));
    assert_eq!(product.category.as_deref(), Some("REGAL SELECT INTERIOR"));
    assert_eq!(product.line_code.as_deref(), Some("0F403"));
    assert_eq!(product.color_name.as_deref(), Some("01"));
    assert_eq!(product.size_code.as_deref(), Some("001"));
    assert_eq!(
        product
            .source_metadata
            .as_ref()
            .and_then(|m| m.get("French Description"))
            .and_then(|v| v.as_str()),
        Some("REGAL SELECT INT SEMI-LUSTRE BLANC")
    );
    assert_eq!(
        product
            .source_metadata
            .as_ref()
            .and_then(|m| m.get("Brand Discount"))
            .and_then(|v| v.as_str()),
        Some("5%")
    );

    // Barcode lookup resolves by Product UPC (via product_barcodes / products.upc)
    // and falls back to SKU.
    let by_upc = rp_db::get_product_by_barcode(&pool, org_id, "023906119027")
        .await
        .unwrap();
    assert_eq!(by_upc.id, product.id);
    let by_sku = rp_db::get_product_by_barcode(&pool, org_id, "F40301-001")
        .await
        .unwrap();
    assert_eq!(by_sku.id, product.id);

    // Inventory balances surface UPC, catalog fields, and source_metadata.
    let balances = rp_db::inventory_balances(&pool, org_id, store_id)
        .await
        .unwrap();
    assert_eq!(balances.len(), 1);
    assert_eq!(balances[0].upc.as_deref(), Some("023906119027"));
    assert_eq!(
        balances[0].category.as_deref(),
        Some("REGAL SELECT INTERIOR")
    );
    assert_eq!(balances[0].line_code.as_deref(), Some("0F403"));
    assert_eq!(balances[0].color_name.as_deref(), Some("01"));
    assert_eq!(balances[0].size_code.as_deref(), Some("001"));
    assert_eq!(balances[0].container_volume_ml, Some(3785));
    assert_eq!(
        balances[0]
            .source_metadata
            .as_ref()
            .and_then(|m| m.get("French Category Name"))
            .and_then(|v| v.as_str()),
        Some("REGAL SELECT INTERIEUR")
    );

    // Partial re-import without UPC/metadata keeps existing values via COALESCE.
    let partial_reimport = ImportProductRow {
        row: 2,
        sku: "F40301-001".to_string(),
        name: "REGAL SELECT HB SG-WHITE".to_string(),
        category: String::new(),
        line: String::new(),
        color: String::new(),
        size: String::new(),
        upc: String::new(),
        msrp: String::new(),
        map: String::new(),
        net_price: "$59.00".to_string(),
        list_price: "$60.00".to_string(),
        brand_code: "BMC".to_string(),
        source_metadata: None,
    };
    let res2 = import_products(&pool, org_id, Some(store_id), &[partial_reimport])
        .await
        .unwrap();
    assert_eq!(res2.updated, 1);
    let after = get_product_by_sku(&pool, org_id, "F40301-001")
        .await
        .unwrap();
    assert_eq!(after.list_price, dec("60.00"));
    assert_eq!(after.upc.as_deref(), Some("023906119027"));
    assert_eq!(after.category.as_deref(), Some("REGAL SELECT INTERIOR"));
    assert!(after.source_metadata.is_some());
}

// --- post-v1.2.9 roadmap #2: re-import type/UOM refresh + single product ---

/// A re-import row for an existing SKU with a blank Size column
/// (like the partial re-import above): no volume, no UPC, no
/// metadata — only name + prices.
fn sizeless_reimport_row(sku: &str, net: &str, list: &str) -> ImportProductRow {
    ImportProductRow {
        row: 2,
        sku: sku.to_string(),
        name: "REGAL SELECT HB SG-WHITE".to_string(),
        category: String::new(),
        line: String::new(),
        color: String::new(),
        size: String::new(),
        upc: String::new(),
        msrp: String::new(),
        map: String::new(),
        net_price: net.to_string(),
        list_price: list.to_string(),
        brand_code: "BMC".to_string(),
        source_metadata: None,
    }
}

#[tokio::test]
async fn reimport_without_refresh_flag_keeps_type_and_uom() {
    let pool = test_pool().await;
    let org_id = test_org(&pool).await;
    // Size "001" (gallon) → paint_base / gal, volume 3785.
    let created = import_products(
        &pool,
        org_id,
        None,
        &[row(
            2,
            "F40301-001",
            "REGAL SELECT HB SG-WHITE",
            "$57.74",
            "$58.18",
        )],
    )
    .await
    .unwrap();
    assert_eq!(created.created, 1);
    // Re-import with no size: default options must NOT reclassify.
    let res = import_products(
        &pool,
        org_id,
        None,
        &[sizeless_reimport_row("F40301-001", "$59.00", "$60.00")],
    )
    .await
    .unwrap();
    assert_eq!(res.updated, 1);
    let after = get_product_by_sku(&pool, org_id, "F40301-001")
        .await
        .unwrap();
    assert_eq!(after.list_price, dec("60.00"));
    assert_eq!(after.product_type, "paint_base");
    assert_eq!(after.base_uom, "gal");
    assert_eq!(after.container_volume_ml, Some(3785));
}

#[tokio::test]
async fn reimport_with_refresh_flag_reclassifies_from_size() {
    let pool = test_pool().await;
    let org_id = test_org(&pool).await;
    import_products(
        &pool,
        org_id,
        None,
        &[row(
            2,
            "F40301-001",
            "REGAL SELECT HB SG-WHITE",
            "$57.74",
            "$58.18",
        )],
    )
    .await
    .unwrap();
    let refresh = rp_db::ImportOptions {
        refresh_type_uom: true,
    };
    // Blank size + refresh → sundry / ea, volume cleared.
    let res = rp_db::import_products_with_options(
        &pool,
        org_id,
        None,
        &[sizeless_reimport_row("F40301-001", "$59.00", "$60.00")],
        &refresh,
    )
    .await
    .unwrap();
    assert_eq!(res.updated, 1);
    let after = get_product_by_sku(&pool, org_id, "F40301-001")
        .await
        .unwrap();
    assert_eq!(after.product_type, "sundry");
    assert_eq!(after.base_uom, "ea");
    assert_eq!(after.container_volume_ml, None);
    // Gallon size + refresh → back to paint_base / gal, volume 3785.
    let res = rp_db::import_products_with_options(
        &pool,
        org_id,
        None,
        &[row(
            2,
            "F40301-001",
            "REGAL SELECT HB SG-WHITE",
            "$59.00",
            "$60.00",
        )],
        &refresh,
    )
    .await
    .unwrap();
    assert_eq!(res.updated, 1);
    let after = get_product_by_sku(&pool, org_id, "F40301-001")
        .await
        .unwrap();
    assert_eq!(after.product_type, "paint_base");
    assert_eq!(after.base_uom, "gal");
    assert_eq!(after.container_volume_ml, Some(3785));
}

fn new_product_req(sku: &str) -> rp_db::CreateSingleProduct {
    rp_db::CreateSingleProduct {
        sku: sku.to_string(),
        name: "Handy Brush 2in".to_string(),
        list_price: dec("12.99"),
        standard_cost: dec("5.40"),
        msrp: None,
        map: None,
        manufacturer_code: None,
        upc: Some("012345678905".to_string()),
        category: Some("BRUSHES".to_string()),
        product_type: None,
        base_uom: None,
        is_active: true,
    }
}

#[tokio::test]
async fn create_single_product_applies_defaults_and_rejects_duplicates() {
    let pool = test_pool().await;
    let org_id = test_org(&pool).await;
    let created = rp_db::create_single_product(&pool, org_id, &new_product_req("BR-200"))
        .await
        .unwrap();
    assert_eq!(created.sku, "BR-200");
    // No product_type / base_uom given → sundry / ea, active.
    assert_eq!(created.product_type, "sundry");
    assert_eq!(created.base_uom, "ea");
    assert!(created.is_active);
    assert_eq!(created.avg_cost, dec("5.40"));
    assert_eq!(created.upc.as_deref(), Some("012345678905"));
    assert_eq!(created.category.as_deref(), Some("BRUSHES"));
    // The UPC resolves through the barcode table.
    let by_barcode = rp_db::get_product_by_barcode(&pool, org_id, "012345678905")
        .await
        .unwrap();
    assert_eq!(by_barcode.id, created.id);
    // Same SKU again → error, not a second row.
    let dup = rp_db::create_single_product(&pool, org_id, &new_product_req("BR-200")).await;
    assert!(dup.is_err());
    assert_eq!(
        rp_db::list_products_for_org(&pool, org_id)
            .await
            .unwrap()
            .len(),
        1
    );
    // Empty SKU / negative price → error.
    let mut bad = new_product_req("");
    assert!(
        rp_db::create_single_product(&pool, org_id, &bad)
            .await
            .is_err()
    );
    bad = new_product_req("BR-201");
    bad.list_price = dec("-1.00");
    assert!(
        rp_db::create_single_product(&pool, org_id, &bad)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn update_single_product_edits_fields_and_clears_blanks() {
    let pool = test_pool().await;
    let org_id = test_org(&pool).await;
    let mut req = new_product_req("BR-200");
    req.msrp = Some(dec("14.99"));
    let created = rp_db::create_single_product(&pool, org_id, &req)
        .await
        .unwrap();
    let updated = rp_db::update_single_product(
        &pool,
        org_id,
        created.id,
        &rp_db::SingleProductUpdate {
            name: "Handy Brush 2in — pro".to_string(),
            list_price: dec("13.99"),
            standard_cost: dec("5.80"),
            msrp: None, // blank clears the stored MSRP
            map: Some(dec("11.99")),
            upc: Some("098765432109".to_string()),
            category: Some(String::new()), // blank clears the category
            base_uom: "ea".to_string(),
            is_active: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(updated.name, "Handy Brush 2in — pro");
    assert_eq!(updated.list_price, dec("13.99"));
    assert_eq!(updated.standard_cost, dec("5.80"));
    assert_eq!(updated.avg_cost, dec("5.80"));
    assert_eq!(updated.msrp, None);
    assert_eq!(updated.map, Some(dec("11.99")));
    assert_eq!(updated.upc.as_deref(), Some("098765432109"));
    assert_eq!(updated.category, None);
    assert!(!updated.is_active);
    // SKU and product type are untouched by the edit.
    assert_eq!(updated.sku, "BR-200");
    assert_eq!(updated.product_type, "sundry");
    // Unknown id → NotFound; another org's product → NotFound.
    let other_org = test_org(&pool).await;
    assert!(
        rp_db::update_single_product(
            &pool,
            other_org,
            created.id,
            &rp_db::SingleProductUpdate {
                name: "Nope".to_string(),
                list_price: dec("1.00"),
                standard_cost: dec("1.00"),
                msrp: None,
                map: None,
                upc: None,
                category: None,
                base_uom: "ea".to_string(),
                is_active: true,
            },
        )
        .await
        .is_err()
    );
    assert!(
        rp_db::update_single_product(
            &pool,
            org_id,
            Uuid::now_v7(),
            &rp_db::SingleProductUpdate {
                name: "Nope".to_string(),
                list_price: dec("1.00"),
                standard_cost: dec("1.00"),
                msrp: None,
                map: None,
                upc: None,
                category: None,
                base_uom: "ea".to_string(),
                is_active: true,
            },
        )
        .await
        .is_err()
    );
}
