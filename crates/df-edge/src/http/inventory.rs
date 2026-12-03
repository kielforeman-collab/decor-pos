//! Inventory, purchasing, vendor, transfer, physical count, pricing,
//! and contractor AR handlers (Phase 3+).

use std::str::FromStr;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use chrono::NaiveDate;
use df_db::InventoryBalance;
use df_db::models::{PricingRuleRow, Product, ReorderPoint, Store};
use df_domain::Money;
use serde::Deserialize;
use uuid::Uuid;

use super::{ErrorResponse, HandlerResult, err_response, store_or_default};
use crate::ar::PostedArPayment;
use crate::edge::Edge;
use crate::error::EdgeError;
use crate::inventory::CountVarianceReport;
use crate::inventory::{
    AgingView, ArCustomerSummary, BarcodeLabelsRequest, BarcodeLabelsResponse, BulkMatrixPreview,
    BulkMatrixResult, BulkMatrixUpdateRequest, BulkPricingRequest, CollectionsView,
    CountReconcileResponse, CreatePurchaseOrderRequest, CreateTransferRequest,
    ImportProductsRequest, MatrixFilter, MatrixProductUpdate, PhysicalCount, PriceMatrixPage,
    PriceMatrixRow, PrintBarcodeLabelsResponse, PurchaseOrderView, ReceivePurchaseOrderRequest,
    ReconcileCountRequest, ReplenishmentSuggestRequest, ScanCountRequest, SetReorderPointRequest,
    ShelfTagResponse, StartCountRequest, SuggestedPurchaseOrder, Transfer,
};
use crate::vendors::{CreateVendorRequest, UpdateVendorRequest, VendorDetail, VendorView};

// --- inventory / purchasing / AR (Phase 3) ---------------------------------

#[derive(Debug, Deserialize)]
pub struct BalancesQuery {
    pub store_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct ShelfTagQuery {
    pub product_id: Uuid,
}

#[derive(Debug, Deserialize)]
pub struct ArAgingQuery {
    pub store_id: Option<Uuid>,
    pub as_of: Option<String>,
}

/// Counter AR payment (`POST /ar/payments`): record a payment
/// against a charge account. `method` is a label only (`Cash`,
/// `Card`, `E-Transfer`, `Cheque`) — no provider authorization
/// happens here; the payment posts to the AR ledger with FIFO
/// allocation via `Edge::post_ar_payment`. When `charge_entry_id`
/// is given, the payment applies to that one open invoice only
/// (the Apply Payment flow): the amount must not exceed the
/// invoice's open balance, and it posts via
/// `Edge::post_ar_payment_to_invoice`.
#[derive(Debug, Deserialize)]
pub struct ArPaymentRequest {
    pub customer_id: Uuid,
    pub amount: Money,
    pub method: String,
    #[serde(default)]
    pub charge_entry_id: Option<Uuid>,
}

/// `?as_of=YYYY-MM-DD`, defaulting to today (UTC). A malformed date
/// is a 400, not a silent default.
fn aging_date(as_of: &Option<String>) -> Result<NaiveDate, (StatusCode, Json<ErrorResponse>)> {
    match as_of {
        None => Ok(chrono::Utc::now().date_naive()),
        Some(text) => NaiveDate::from_str(text).map_err(|_| {
            (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    error: format!("as_of must be YYYY-MM-DD, got {text:?}"),
                }),
            )
        }),
    }
}

pub(super) async fn get_balances(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<BalancesQuery>,
) -> HandlerResult<Vec<InventoryBalance>> {
    edge.inventory_balances(store_or_default(&edge, query.store_id))
        .await
        .map(Json)
        .map_err(err_response)
}

/// Stores in this org, by code — the destination picker for
/// inter-store transfers (the back office only ever typed a store
/// UUID by hand; there was no list endpoint).
pub(super) async fn list_stores(State(edge): State<Arc<Edge>>) -> HandlerResult<Vec<Store>> {
    df_db::list_stores_for_org(edge.pool(), edge.config().org_id)
        .await
        .map(Json)
        .map_err(EdgeError::from)
        .map_err(err_response)
}

pub(super) async fn list_reorder_points(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<BalancesQuery>,
) -> HandlerResult<Vec<ReorderPoint>> {
    edge.list_reorder_points(store_or_default(&edge, query.store_id))
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn set_reorder_point(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<SetReorderPointRequest>,
) -> HandlerResult<ReorderPoint> {
    edge.set_reorder_point(body)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn import_products(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<ImportProductsRequest>,
) -> HandlerResult<df_db::ProductImportResult> {
    edge.import_products(body)
        .await
        .map(Json)
        .map_err(err_response)
}

/// Get one product by id (`GET /pos/inventory/products/{id}`):
/// the full product row, including `product_type` and
/// `is_active`, which the search / balance views do not carry —
/// the Edit form prefills from this. An unknown id (or another
/// org's product) is a 404.
pub(super) async fn get_product(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
) -> HandlerResult<Product> {
    let product = df_db::get_product(edge.pool(), id)
        .await
        .map_err(EdgeError::from)
        .map_err(err_response)?;
    if product.org_id != edge.config().org_id {
        return Err(err_response(EdgeError::NotFound(format!("product {id}"))));
    }
    Ok(Json(product))
}

/// Create one product (`POST /pos/inventory/products`): the
/// single-product New UI. The SKU must not already exist in this
/// org (a duplicate is a 400); prices must be non-negative.
pub(super) async fn create_product(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<df_db::CreateSingleProduct>,
) -> HandlerResult<Product> {
    df_db::create_single_product(edge.pool(), edge.config().org_id, &body)
        .await
        .map(Json)
        .map_err(EdgeError::from)
        .map_err(err_response)
}

/// Update one product (`POST /pos/inventory/products/{id}`): the
/// single-product Edit UI — name, list price, standard cost, MSRP
/// / MAP, UPC, category, UOM, and the active flag. A blank UPC /
/// category / MSRP / MAP clears the stored value. SKU, product
/// type, and the import-controlled fields are not editable here.
/// An unknown id (or another org's product) is a 404.
pub(super) async fn update_product(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
    Json(body): Json<df_db::SingleProductUpdate>,
) -> HandlerResult<Product> {
    df_db::update_single_product(edge.pool(), edge.config().org_id, id, &body)
        .await
        .map(Json)
        .map_err(EdgeError::from)
        .map_err(err_response)
}

pub(super) async fn suggest_replenishment(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<ReplenishmentSuggestRequest>,
) -> HandlerResult<Vec<SuggestedPurchaseOrder>> {
    edge.suggest_replenishment(body)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn create_purchase_order(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<CreatePurchaseOrderRequest>,
) -> HandlerResult<PurchaseOrderView> {
    edge.create_purchase_order(body)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn list_purchase_orders(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<BalancesQuery>,
) -> HandlerResult<Vec<PurchaseOrderView>> {
    edge.list_purchase_orders(store_or_default(&edge, query.store_id))
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn receive_purchase_order(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
    Json(body): Json<ReceivePurchaseOrderRequest>,
) -> HandlerResult<PurchaseOrderView> {
    edge.receive_purchase_order(id, body)
        .await
        .map(Json)
        .map_err(err_response)
}

// --- vendors ---------------------------------------------------------------

pub(super) async fn list_vendors(State(edge): State<Arc<Edge>>) -> HandlerResult<Vec<VendorView>> {
    edge.list_vendors().await.map(Json).map_err(err_response)
}

pub(super) async fn get_vendor(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
) -> HandlerResult<VendorDetail> {
    edge.get_vendor(id).await.map(Json).map_err(err_response)
}

pub(super) async fn create_vendor(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<CreateVendorRequest>,
) -> HandlerResult<VendorView> {
    edge.create_vendor(body)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn update_vendor(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateVendorRequest>,
) -> HandlerResult<VendorView> {
    edge.update_vendor(id, body)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn create_transfer(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<CreateTransferRequest>,
) -> HandlerResult<Transfer> {
    edge.create_transfer(body)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn list_transfers(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<BalancesQuery>,
) -> HandlerResult<Vec<Transfer>> {
    edge.list_transfers(store_or_default(&edge, query.store_id))
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn ship_transfer(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
) -> HandlerResult<Transfer> {
    edge.ship_transfer(id).await.map(Json).map_err(err_response)
}

pub(super) async fn receive_transfer(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
) -> HandlerResult<Transfer> {
    edge.receive_transfer(id)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn start_count(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<StartCountRequest>,
) -> HandlerResult<PhysicalCount> {
    edge.start_count(body).await.map(Json).map_err(err_response)
}

pub(super) async fn list_counts(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<BalancesQuery>,
) -> HandlerResult<Vec<PhysicalCount>> {
    edge.list_counts(store_or_default(&edge, query.store_id))
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn scan_count(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
    Json(body): Json<ScanCountRequest>,
) -> HandlerResult<PhysicalCount> {
    edge.scan_count(id, body)
        .await
        .map(Json)
        .map_err(err_response)
}

/// Variance report for one count (`GET /inventory/counts/{id}/variance`):
/// the count sheet — every product in scope at count start, with
/// its frozen snapshot quantity, the counted quantity when one has
/// been recorded, and the variance against the snapshot — plus the
/// over/under totals priced at cost. Uncounted lines are
/// outstanding, not zero counts.
pub(super) async fn count_variance(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
) -> HandlerResult<CountVarianceReport> {
    edge.count_variance(id)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn reconcile_count(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
    body: Option<Json<ReconcileCountRequest>>,
) -> HandlerResult<CountReconcileResponse> {
    // The body is optional (older clients POST with no body or
    // `{}`); only the idempotency key inside it matters.
    edge.reconcile_count(id, body.map(|Json(body)| body).unwrap_or_default())
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn shelf_tag(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<ShelfTagQuery>,
) -> HandlerResult<ShelfTagResponse> {
    edge.shelf_tag(query.product_id)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn preview_barcode_labels(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<BarcodeLabelsRequest>,
) -> HandlerResult<BarcodeLabelsResponse> {
    edge.barcode_labels(body)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn print_barcode_labels(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<BarcodeLabelsRequest>,
) -> HandlerResult<PrintBarcodeLabelsResponse> {
    edge.print_barcode_labels(body)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn list_pricing_rules(
    State(edge): State<Arc<Edge>>,
) -> HandlerResult<Vec<PricingRuleRow>> {
    edge.list_pricing_rules()
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn bulk_pricing(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<BulkPricingRequest>,
) -> HandlerResult<Vec<PricingRuleRow>> {
    edge.bulk_update_pricing_rules(body)
        .await
        .map(Json)
        .map_err(err_response)
}

/// `GET /pricing/matrix?q=&category=&line_code=&manufacturer_code=&page=&page_size=`:
/// one page of the price-list matrix (products × the four price
/// levels, level prices computed by the matrix engine). Read-only
/// for any role that can view inventory; edits are `PricingManage`.
#[derive(Debug, Deserialize)]
pub struct PriceMatrixQuery {
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub line_code: Option<String>,
    #[serde(default)]
    pub manufacturer_code: Option<String>,
    #[serde(default)]
    pub page: Option<i64>,
    #[serde(default)]
    pub page_size: Option<i64>,
}

pub(super) async fn get_price_matrix(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<PriceMatrixQuery>,
) -> HandlerResult<PriceMatrixPage> {
    edge.price_matrix(MatrixFilter {
        q: query.q,
        category: query.category,
        line_code: query.line_code,
        manufacturer_code: query.manufacturer_code,
        page: query.page.unwrap_or(1),
        page_size: query.page_size.unwrap_or(25),
    })
    .await
    .map(Json)
    .map_err(err_response)
}

/// Inline edit of one product's cost / list from the matrix
/// (`POST /pricing/matrix/products/{id}`): the min-margin
/// guardrail is enforced on the new values; a rejection is a 400
/// and nothing is written.
pub(super) async fn update_matrix_product(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
    Json(body): Json<MatrixProductUpdate>,
) -> HandlerResult<PriceMatrixRow> {
    edge.update_matrix_product(id, body)
        .await
        .map(Json)
        .map_err(err_response)
}

/// Preview a bulk cost/price update (`POST
/// /pricing/matrix/bulk-preview`): affected row count + up to 5
/// before/after samples. Nothing is written.
pub(super) async fn preview_bulk_matrix_update(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<BulkMatrixUpdateRequest>,
) -> HandlerResult<BulkMatrixPreview> {
    edge.preview_bulk_matrix_update(&body)
        .await
        .map(Json)
        .map_err(err_response)
}

/// Apply a bulk cost/price update (`POST
/// /pricing/matrix/bulk-update`): rows that would go negative or
/// breach the min-margin guardrail are skipped with reasons; the
/// rest apply.
pub(super) async fn apply_bulk_matrix_update(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<BulkMatrixUpdateRequest>,
) -> HandlerResult<BulkMatrixResult> {
    edge.apply_bulk_matrix_update(body)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn ar_customer_summary(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
) -> HandlerResult<ArCustomerSummary> {
    edge.ar_customer_summary(id)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn ar_aging(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<ArAgingQuery>,
) -> Result<Json<AgingView>, (StatusCode, Json<ErrorResponse>)> {
    let as_of = aging_date(&query.as_of)?;
    edge.ar_aging(store_or_default(&edge, query.store_id), as_of)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn ar_collections(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<ArAgingQuery>,
) -> Result<Json<CollectionsView>, (StatusCode, Json<ErrorResponse>)> {
    let as_of = aging_date(&query.as_of)?;
    edge.ar_collections(store_or_default(&edge, query.store_id), as_of)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn post_ar_payment(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<ArPaymentRequest>,
) -> HandlerResult<PostedArPayment> {
    match body.charge_entry_id {
        Some(charge_entry_id) => edge
            .post_ar_payment_to_invoice(
                body.customer_id,
                charge_entry_id,
                body.amount,
                &body.method,
            )
            .await
            .map(Json)
            .map_err(err_response),
        None => edge
            .post_ar_payment(body.customer_id, body.amount, &body.method)
            .await
            .map(Json)
            .map_err(err_response),
    }
}

/// Open invoices for one customer, oldest first — the Apply
/// Payment screen's invoice list.
pub(super) async fn open_charges(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
) -> HandlerResult<Vec<crate::ar::OpenInvoiceCharge>> {
    edge.open_invoice_charges(id)
        .await
        .map(Json)
        .map_err(err_response)
}
