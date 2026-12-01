//! `pos-desktop` backend — the counter POS brain (Phase 1, v0.2).
//!
//! A [`PosApp`] owns one in-process [`df_edge::Edge`] (local SQLite,
//! offline checkout), a [`df_hw::MockPrinter`] that captures receipt
//! bytes, and two payment providers — [`df_payments::MockTerminal`]
//! and [`df_payments::StandaloneTerminal`] — switchable at the
//! counter. The React frontend talks to it in exactly one of two
//! ways:
//!
//! * **Native Tauri app** (`tauri-shell` feature): the frontend
//!   calls the `#[tauri::command]`s below via `@tauri-apps/api`.
//!   The commands are thin wrappers over the plain methods on
//!   [`PosApp`], with the same JSON shapes as the edge HTTP API.
//! * **Dev path** (no Tauri shell): the frontend talks HTTP to a
//!   `df-server edge` process instead (see
//!   `apps/pos-desktop/README.md`); this crate is then just a plain
//!   library, and the binary prints the dev-path instructions.
//!
//! Money is `rust_decimal::Decimal` throughout — never floats. No
//! card data is handled here: providers return references/tokens
//! only, never PAN/CVV.

use std::str::FromStr;
use std::sync::{Arc, Mutex};

use df_domain::Money;
use df_edge::{
    AgingView, ArCustomerSummary, CollectionsView, ColorantView, CompletedSale,
    CreatePoLineRequest, CreatePurchaseOrderRequest, CreateTintFormulaRequest,
    CreateTransferRequest, CreateVendorRequest, DashboardAggregate, Edge, EdgeConfig,
    ImportProductsRequest, InvoiceMatchReport, InvoiceView, KpiDashboard, OpenInvoiceCharge,
    PoAcknowledgmentRow, PostedArPayment, PricePreview, ProductSearchResult, PurchaseOrderView,
    ReceivePoLineRequest, ReceivePurchaseOrderRequest, ReplenishmentSuggestRequest,
    ReturnLineInput, SaleInput, SendPoResponse, SetReorderPointRequest, SuggestedPurchaseOrder,
    TenderInput, TransactionView, Transfer, TransferLineView, UpdateVendorRequest, VendorDetail,
    VendorView, ZReport,
};
use df_hw::{BarcodeEntry, MockPrinter, parse_scanner_input};
use df_payments::{MockTerminal, PaymentProvider, StandaloneTerminal};
use df_sync::{ApplyReport, SyncState};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

/// OS-keychain session persistence (post-v1.3.0 roadmap item 3).
pub mod keychain;

#[derive(Debug, Error)]
pub enum PosError {
    #[error("edge error: {0}")]
    Edge(#[from] df_edge::EdgeError),
    #[error("hardware error: {0}")]
    Hw(#[from] df_hw::HwError),
    #[error("unknown payment provider: {0}")]
    UnknownProvider(String),
    #[error("embedded loopback HTTP server error: {0}")]
    Loopback(String),
}

/// Provider names the counter can switch between.
pub const PROVIDER_MOCK: &str = "mock";
pub const PROVIDER_STANDALONE: &str = "standalone";

/// Exact browser origins the Tauri 2 desktop WebView (Linux/macOS
/// WebKit, Windows WebView2) and Vite dev server use when calling the
/// embedded loopback `df-edge` HTTP server. Wildcards are never used.
pub const DESKTOP_LOOPBACK_ORIGINS: &[&str] = &[
    "tauri://localhost",
    "http://tauri.localhost",
    "https://tauri.localhost",
    "http://localhost:1420",
    "http://127.0.0.1:1420",
];

/// The counter POS application: one edge + printer + providers +
/// optional embedded loopback HTTP server (serving the full RBAC-gated
/// `df-edge` API on `127.0.0.1:<ephemeral>` for native Tauri parity).
pub struct PosApp {
    edge: Arc<Edge>,
    printer: Arc<MockPrinter>,
    mock: Arc<MockTerminal>,
    standalone: Arc<StandaloneTerminal>,
    provider_name: Mutex<String>,
    /// In-process HQ sink for `sync_now` (used when `DF_HQ_URL` /
    /// `DF_HQ_TOKEN` are not configured).
    hq: Arc<df_sync::MemoryHq>,
    /// Base URL (`http://127.0.0.1:<port>`) once
    /// [`PosApp::start_loopback_server`] has bound.
    loopback_url: Mutex<Option<String>>,
}

/// `?as_of=YYYY-MM-DD`, defaulting to today (UTC). A malformed
/// date is an error, not a silent default — same rule as the HTTP
/// `aging_date` helper in `df-edge`.
fn aging_date_or_today(as_of: Option<String>) -> Result<chrono::NaiveDate, PosError> {
    match as_of {
        None => Ok(chrono::Utc::now().date_naive()),
        Some(text) => chrono::NaiveDate::from_str(&text).map_err(|_| {
            PosError::Edge(df_edge::EdgeError::InvalidInput(format!(
                "as_of must be YYYY-MM-DD, got {text:?}"
            )))
        }),
    }
}

impl PosApp {
    /// Open the edge on `config`, attach a capturing mock printer
    /// and install the mock terminal as the default provider.
    pub async fn open(config: EdgeConfig) -> Result<Self, PosError> {
        if let Ok(db_path) = df_edge::backup::db_path_for_url(&config.db_url) {
            match df_edge::backup::apply_pending_restore(&db_path, config.org_id).await {
                Ok(Some(restored)) => eprintln!(
                    "pos-desktop: restored database from backup {restored} (restart applied)"
                ),
                Ok(None) => {}
                Err(err) => eprintln!(
                    "pos-desktop: WARNING: staged restore failed ({err}) — starting with the live database"
                ),
            }
        }
        let edge = Edge::open(config).await?;
        // First boot seeds the org + store rows (a no-op when they
        // already exist), so the native app prices tax from the
        // configured jurisdiction instead of 0 — same as `df-server
        // edge`. `DF_COUNTRY` / `DF_REGION` carry the jurisdiction
        // (`CA` / `BC` for this store); absent means a blank seed.
        let country = std::env::var("DF_COUNTRY").ok();
        let region = std::env::var("DF_REGION").ok();
        edge.ensure_configured_store(country.as_deref(), region.as_deref())
            .await?;
        let printer = Arc::new(MockPrinter::new());
        edge.set_printer(printer.clone());
        let mock = Arc::new(MockTerminal::new());
        let standalone = Arc::new(StandaloneTerminal::new());
        edge.set_payment_provider(mock.clone());
        let mut provider_name = PROVIDER_MOCK.to_string();
        if df_db::get_hardware_settings(edge.pool(), edge.config().store_id)
            .await
            .ok()
            .flatten()
            .is_some()
        {
            match edge.apply_hardware_settings().await {
                Ok(applied) => {
                    provider_name = applied.terminal_provider;
                    if applied.receipt_printer.is_none() {
                        edge.set_printer(printer.clone());
                    }
                }
                Err(err) => eprintln!(
                    "pos-desktop: WARNING: saved hardware settings failed ({err}) — keeping default mock devices"
                ),
            }
        }
        let hq = Arc::new(df_sync::MemoryHq::new());
        edge.set_hq(hq.clone());
        Ok(Self {
            edge: Arc::new(edge),
            printer,
            mock,
            standalone,
            provider_name: Mutex::new(provider_name),
            hq,
            loopback_url: Mutex::new(None),
        })
    }

    /// Start the embedded loopback `df-edge` HTTP server bound strictly
    /// to `127.0.0.1:0` (ephemeral OS-assigned port, never exposed on
    /// the LAN). Idempotent: calling twice returns the existing URL.
    ///
    /// Serves the full RBAC-gated `df-edge` API (all 14 desktop
    /// sections including back-office, Sync dead-letter triage, and
    /// Admin store/user/service-token screens) sharing the exact same
    /// `Arc<Edge>` instance as the hardware/provider commands.
    pub async fn start_loopback_server(&self) -> Result<String, PosError> {
        if let Some(existing) = self.loopback_url() {
            return Ok(existing);
        }
        let mut hardening = df_auth_http::HttpHardeningConfig::from_env();
        for origin in DESKTOP_LOOPBACK_ORIGINS {
            if !hardening.cors_origins.iter().any(|o| o == origin) {
                hardening.cors_origins.push((*origin).to_string());
            }
        }
        hardening.validate().map_err(PosError::Loopback)?;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| PosError::Loopback(format!("bind 127.0.0.1:0 failed: {e}")))?;
        let addr = listener
            .local_addr()
            .map_err(|e| PosError::Loopback(format!("local_addr failed: {e}")))?;
        let router = df_edge::http::router_from_arc(Arc::clone(&self.edge), hardening);
        tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await;
        });

        let url = format!("http://127.0.0.1:{}", addr.port());
        *self.loopback_url.lock().expect("loopback url lock") = Some(url.clone());
        Ok(url)
    }

    /// Base URL (`http://127.0.0.1:<port>`) of the embedded loopback
    /// edge HTTP server, once [`PosApp::start_loopback_server`] has run.
    pub fn loopback_url(&self) -> Option<String> {
        self.loopback_url.lock().expect("loopback url lock").clone()
    }

    pub fn edge(&self) -> &Edge {
        &self.edge
    }

    pub fn store_name(&self) -> &str {
        &self.edge.config().store_name
    }

    pub fn provider_name(&self) -> String {
        self.provider_name.lock().expect("provider lock").clone()
    }

    /// Switch the payment provider (`"mock"` or `"standalone"`).
    /// Stripe Terminal is not selectable in Phase 1: its live calls
    /// are not implemented yet (see `df-payments`).
    pub fn set_provider(&self, name: &str) -> Result<(), PosError> {
        match name {
            PROVIDER_MOCK => self.edge.set_payment_provider(self.mock.clone()),
            PROVIDER_STANDALONE => self.edge.set_payment_provider(self.standalone.clone()),
            other => return Err(PosError::UnknownProvider(other.to_string())),
        }
        *self.provider_name.lock().expect("provider lock") = name.to_string();
        Ok(())
    }

    fn provider(&self) -> Arc<dyn PaymentProvider> {
        match self.provider_name().as_str() {
            PROVIDER_STANDALONE => self.standalone.clone(),
            _ => self.mock.clone(),
        }
    }

    /// Totals for a cart without persisting anything.
    pub async fn price_preview(&self, input: &SaleInput) -> Result<PricePreview, PosError> {
        Ok(self.edge.price_preview(input).await?)
    }

    /// Complete a sale offline against the selected provider.
    pub async fn checkout(&self, input: SaleInput) -> Result<CompletedSale, PosError> {
        let provider = self.provider();
        Ok(self.edge.checkout(input, provider.as_ref()).await?)
    }

    pub async fn open_till(
        &self,
        cashier_id: Uuid,
        opening_float: Money,
    ) -> Result<df_db::models::TillSession, PosError> {
        Ok(self.edge.open_till(cashier_id, opening_float).await?)
    }

    pub async fn close_till(
        &self,
        till_id: Uuid,
        counted_cash: Money,
    ) -> Result<ZReport, PosError> {
        Ok(self.edge.close_till(till_id, counted_cash).await?)
    }

    pub async fn park_hold(&self, input: SaleInput) -> Result<Uuid, PosError> {
        Ok(self.edge.park_hold(input).await?)
    }

    pub async fn list_holds(&self) -> Vec<Uuid> {
        self.edge.list_holds().await
    }

    pub async fn resume_hold(&self, hold_id: Uuid) -> Result<SaleInput, PosError> {
        Ok(self.edge.resume_hold(hold_id).await?)
    }

    pub async fn record_quote(&self, input: SaleInput) -> Result<Uuid, PosError> {
        Ok(self.edge.record_quote(input).await?)
    }

    pub async fn record_layaway(
        &self,
        input: SaleInput,
        deposit: TenderInput,
    ) -> Result<Uuid, PosError> {
        let provider = self.provider();
        Ok(self
            .edge
            .record_layaway(input, deposit, provider.as_ref())
            .await?)
    }

    pub async fn record_return(
        &self,
        original_tx_id: Uuid,
        lines: Vec<ReturnLineInput>,
    ) -> Result<CompletedSale, PosError> {
        Ok(self.edge.record_return(original_tx_id, lines).await?)
    }

    pub async fn void_transaction(&self, id: Uuid) -> Result<df_db::models::Transaction, PosError> {
        Ok(self.edge.void_transaction(id).await?)
    }

    // --- Counter-UI port: products, pricing, customers, invoices,
    // tint (same JSON shapes as the edge HTTP API — see
    // `crates/df-edge/src/http.rs`; the frontend's `api.ts`
    // mappers handle both paths). ---

    /// Counter product search: exact `sku` / `barcode`, or a
    /// substring over sku/name for `q` (cap 50).
    pub async fn search_products(
        &self,
        q: Option<String>,
        sku: Option<String>,
        barcode: Option<String>,
        limit: Option<usize>,
    ) -> Result<Vec<ProductSearchResult>, PosError> {
        Ok(self
            .edge
            .search_products(q.as_deref(), sku.as_deref(), barcode.as_deref(), limit)
            .await?)
    }

    /// The seeded price levels for this org.
    pub async fn list_price_levels(&self) -> Result<Vec<df_db::models::PriceLevel>, PosError> {
        Ok(self.edge.list_price_levels().await?)
    }

    /// Counter customer search: substring over account number,
    /// company/first/last name and email.
    pub async fn search_customers(
        &self,
        q: Option<String>,
    ) -> Result<Vec<df_db::models::Customer>, PosError> {
        Ok(self.edge.search_customers(q.as_deref()).await?)
    }

    /// One customer's AR position (ledger balance + credit
    /// controls + entry count).
    pub async fn customer_summary(&self, id: Uuid) -> Result<ArCustomerSummary, PosError> {
        Ok(self.edge.ar_customer_summary(id).await?)
    }

    /// A customer's transactions, newest first, each with lines
    /// (SKUs resolved) and payments.
    pub async fn customer_transactions(
        &self,
        id: Uuid,
        limit: Option<usize>,
    ) -> Result<Vec<TransactionView>, PosError> {
        Ok(self.edge.customer_transactions(id, limit).await?)
    }

    /// One transaction with its lines (SKUs resolved) and payments.
    pub async fn transaction_view(&self, id: Uuid) -> Result<TransactionView, PosError> {
        Ok(self.edge.transaction_view(id).await?)
    }

    /// The letter-size invoice render data for one transaction.
    pub async fn invoice(&self, id: Uuid) -> Result<InvoiceView, PosError> {
        Ok(self.edge.invoice(id).await?)
    }

    /// Tint color catalog search, scoped to one manufacturer.
    pub async fn search_tint_colors(
        &self,
        manufacturer: &str,
        query: &str,
    ) -> Result<Vec<df_db::models::ColorCatalogEntry>, PosError> {
        Ok(self.edge.search_colors(manufacturer, query).await?)
    }

    /// Org colorant catalog for the formula builder (formula tracking only).
    pub async fn tint_colorants(&self) -> Result<Vec<ColorantView>, PosError> {
        Ok(self.edge.list_colorants().await?)
    }

    /// Stored tint formulas: by customer colour history
    /// (`customer_id`, optionally one job and/or a color
    /// substring) or by color name/code across the org.
    pub async fn search_tint_formulas(
        &self,
        query: Option<String>,
        customer_id: Option<Uuid>,
        job_id: Option<Uuid>,
    ) -> Result<Vec<df_db::models::TintFormula>, PosError> {
        Ok(self
            .edge
            .search_tint_formulas(query.as_deref(), customer_id, job_id)
            .await?)
    }

    /// Create a tint formula (formula tracking only — no machine
    /// code anywhere in this path).
    pub async fn create_tint_formula(
        &self,
        request: CreateTintFormulaRequest,
    ) -> Result<df_db::models::TintFormula, PosError> {
        Ok(self.edge.create_tint_formula(request).await?)
    }

    // --- Orders / Transfers / Accounts screens: the same Edge
    // methods the back office calls over HTTP, wrapped so the
    // Tauri commands below (and the tests) can use them directly. ---

    /// Stores in this org, by code — the destination picker for
    /// inter-store transfers.
    pub async fn list_stores(&self) -> Result<Vec<df_db::models::Store>, PosError> {
        df_db::list_stores_for_org(self.edge.pool(), self.edge.config().org_id)
            .await
            .map_err(|e| PosError::Edge(e.into()))
    }

    /// Stock positions for every product at a store.
    pub async fn inventory_balances(
        &self,
        store_id: Uuid,
    ) -> Result<Vec<df_db::InventoryBalance>, PosError> {
        Ok(self.edge.inventory_balances(store_id).await?)
    }

    /// Replenishment suggestions for a store (nothing is ordered
    /// until a PO is created from one).
    pub async fn suggest_replenishment(
        &self,
        store_id: Option<Uuid>,
        days: Option<i64>,
        lead_time_days: Option<i64>,
    ) -> Result<Vec<SuggestedPurchaseOrder>, PosError> {
        Ok(self
            .edge
            .suggest_replenishment(ReplenishmentSuggestRequest {
                store_id,
                days,
                lead_time_days,
            })
            .await?)
    }

    /// Purchase orders for a store, newest first.
    pub async fn list_purchase_orders(
        &self,
        store_id: Uuid,
    ) -> Result<Vec<PurchaseOrderView>, PosError> {
        Ok(self.edge.list_purchase_orders(store_id).await?)
    }

    /// Create a draft PO from explicit lines.
    pub async fn create_purchase_order(
        &self,
        vendor_id: String,
        store_id: Option<Uuid>,
        lines: Vec<CreatePoLineRequest>,
    ) -> Result<PurchaseOrderView, PosError> {
        Ok(self
            .edge
            .create_purchase_order(CreatePurchaseOrderRequest {
                vendor_id,
                store_id,
                lines,
            })
            .await?)
    }

    /// Receive against a PO (per-line quantities). The desktop
    /// app calls the edge in-process with no outbox replay, so
    /// there is no idempotency key to carry (HTTP/mobile clients
    /// send one; see `ReceivePurchaseOrderRequest`).
    pub async fn receive_purchase_order(
        &self,
        id: Uuid,
        lines: Vec<ReceivePoLineRequest>,
    ) -> Result<PurchaseOrderView, PosError> {
        Ok(self
            .edge
            .receive_purchase_order(
                id,
                ReceivePurchaseOrderRequest {
                    lines,
                    idempotency_key: None,
                },
            )
            .await?)
    }

    // --- Vendors / Dashboards screens: the same Edge methods the
    // back office calls over HTTP, wrapped so the Tauri commands
    // below (and the tests) can use them directly. ---

    /// Vendors for this org, with PO counts.
    pub async fn list_vendors(&self) -> Result<Vec<VendorView>, PosError> {
        Ok(self.edge.list_vendors().await?)
    }

    /// One vendor + its POs, newest first.
    pub async fn get_vendor(&self, id: Uuid) -> Result<VendorDetail, PosError> {
        Ok(self.edge.get_vendor(id).await?)
    }

    /// Create a vendor. `name` is the PO key.
    pub async fn create_vendor(
        &self,
        name: String,
        display_name: Option<String>,
        contact_name: Option<String>,
        email: Option<String>,
        phone: Option<String>,
        edi_enabled: Option<bool>,
    ) -> Result<VendorView, PosError> {
        Ok(self
            .edge
            .create_vendor(CreateVendorRequest {
                name,
                display_name,
                contact_name,
                email,
                phone,
                edi_enabled,
            })
            .await?)
    }

    /// Partial update of a vendor (`None` = leave the stored value
    /// alone). `name` is never editable — it is the PO key.
    pub async fn update_vendor(
        &self,
        id: Uuid,
        display_name: Option<String>,
        contact_name: Option<String>,
        email: Option<String>,
        phone: Option<String>,
        edi_enabled: Option<bool>,
    ) -> Result<VendorView, PosError> {
        Ok(self
            .edge
            .update_vendor(
                id,
                UpdateVendorRequest {
                    display_name,
                    contact_name,
                    email,
                    phone,
                    edi_enabled,
                },
            )
            .await?)
    }

    /// Dashboard aggregate for a store and date range.
    pub async fn get_dashboard(
        &self,
        store_id: Uuid,
        start: chrono::NaiveDate,
        end: chrono::NaiveDate,
    ) -> Result<DashboardAggregate, PosError> {
        Ok(self.edge.dashboard_aggregate(store_id, start, end).await?)
    }

    /// KPI dashboard for a store and date range, AR aging as of
    /// `as_of`.
    pub async fn get_kpi_dashboard(
        &self,
        store_id: Uuid,
        start: chrono::NaiveDate,
        end: chrono::NaiveDate,
        as_of: chrono::NaiveDate,
    ) -> Result<KpiDashboard, PosError> {
        Ok(self.edge.kpi_dashboard(store_id, start, end, as_of).await?)
    }

    /// GUI product import: upsert parsed spreadsheet rows by SKU.
    /// Same response shape as `POST /pos/inventory/import`.
    pub async fn import_products(
        &self,
        store_id: Option<Uuid>,
        rows: Vec<df_db::ImportProductRow>,
    ) -> Result<df_db::ProductImportResult, PosError> {
        Ok(self
            .edge
            .import_products(ImportProductsRequest {
                store_id,
                rows,
                refresh_type_uom: false,
            })
            .await?)
    }

    /// All reorder points at a store.
    pub async fn list_reorder_points(
        &self,
        store_id: Uuid,
    ) -> Result<Vec<df_db::models::ReorderPoint>, PosError> {
        Ok(self.edge.list_reorder_points(store_id).await?)
    }

    /// Set (or replace) the min/max reorder point for a product.
    pub async fn set_reorder_point(
        &self,
        store_id: Uuid,
        product_id: Uuid,
        min_qty: Decimal,
        max_qty: Decimal,
        reorder_qty: Decimal,
    ) -> Result<df_db::models::ReorderPoint, PosError> {
        Ok(self
            .edge
            .set_reorder_point(SetReorderPointRequest {
                product_id,
                store_id: Some(store_id),
                min_qty,
                max_qty,
                reorder_qty,
            })
            .await?)
    }

    /// Transport audit trail for a vendor. Returned as plain JSON
    /// values — `TransportRecord` lives in `df-edi`, which this
    /// crate does not depend on (same treatment as
    /// `list_edi_documents`).
    pub async fn list_transport_records(
        &self,
        vendor_id: &str,
    ) -> Result<Vec<serde_json::Value>, PosError> {
        let records = self.edge.list_transport_records(vendor_id).await?;
        records
            .iter()
            .map(|record| {
                serde_json::to_value(record)
                    .map_err(|e| PosError::Edge(df_edge::EdgeError::InvalidInput(e.to_string())))
            })
            .collect()
    }

    /// Transfers out of or into a store, newest first.
    pub async fn list_transfers(&self, store_id: Uuid) -> Result<Vec<Transfer>, PosError> {
        Ok(self.edge.list_transfers(store_id).await?)
    }

    /// Draft a transfer. Nothing moves until it is shipped.
    pub async fn create_transfer(
        &self,
        from_store_id: Uuid,
        to_store_id: Uuid,
        lines: Vec<TransferLineView>,
    ) -> Result<Transfer, PosError> {
        Ok(self
            .edge
            .create_transfer(CreateTransferRequest {
                from_store_id,
                to_store_id,
                lines,
            })
            .await?)
    }

    /// Ship a draft transfer (stock leaves the source store).
    pub async fn ship_transfer(&self, id: Uuid) -> Result<Transfer, PosError> {
        Ok(self.edge.ship_transfer(id).await?)
    }

    /// Receive a shipped transfer (stock lands at the destination).
    pub async fn receive_transfer(&self, id: Uuid) -> Result<Transfer, PosError> {
        Ok(self.edge.receive_transfer(id).await?)
    }

    /// AR aging for a store (buckets current / 31–60 / 61–90 /
    /// 91–120 / 120+).
    pub async fn ar_aging(
        &self,
        store_id: Uuid,
        as_of: Option<String>,
    ) -> Result<AgingView, PosError> {
        Ok(self
            .edge
            .ar_aging(store_id, aging_date_or_today(as_of)?)
            .await?)
    }

    /// Collections workspace for a store (accounts with a balance).
    pub async fn ar_collections(
        &self,
        store_id: Uuid,
        as_of: Option<String>,
    ) -> Result<CollectionsView, PosError> {
        Ok(self
            .edge
            .ar_collections(store_id, aging_date_or_today(as_of)?)
            .await?)
    }

    /// Take a payment on a charge account (FIFO allocation).
    /// `method` is a label only — no provider authorization here.
    /// When `charge_entry_id` is given, the payment applies to
    /// that one open invoice only (the Apply Payment flow).
    pub async fn post_ar_payment(
        &self,
        customer_id: Uuid,
        amount: Money,
        method: String,
        charge_entry_id: Option<Uuid>,
    ) -> Result<PostedArPayment, PosError> {
        match charge_entry_id {
            Some(charge_entry_id) => Ok(self
                .edge
                .post_ar_payment_to_invoice(customer_id, charge_entry_id, amount, &method)
                .await?),
            None => Ok(self
                .edge
                .post_ar_payment(customer_id, amount, &method)
                .await?),
        }
    }

    /// Open invoices for one customer, oldest first — the Apply
    /// Payment screen's invoice list.
    pub async fn open_charges(
        &self,
        customer_id: Uuid,
    ) -> Result<Vec<OpenInvoiceCharge>, PosError> {
        Ok(self.edge.open_invoice_charges(customer_id).await?)
    }

    /// Set (or clear, with `None`) a customer's price level.
    pub async fn set_customer_price_level(
        &self,
        id: Uuid,
        price_level_id: Option<Uuid>,
    ) -> Result<df_db::models::Customer, PosError> {
        Ok(self
            .edge
            .set_customer_price_level(id, price_level_id)
            .await?)
    }

    /// Send a draft PO as X12 850 (stages the file; without an
    /// out-dir nothing is written anywhere).
    pub async fn send_purchase_order(
        &self,
        id: Uuid,
        out_dir: Option<String>,
    ) -> Result<SendPoResponse, PosError> {
        Ok(self.edge.send_purchase_order(id, out_dir).await?)
    }

    /// EDI documents linked to a PO (sent 850s, received 856/810/
    /// 855/832). Returned as plain JSON values — `EdiDocument`
    /// lives in `df-edi`, which this crate does not depend on.
    pub async fn list_edi_documents(
        &self,
        po_id: Uuid,
    ) -> Result<Vec<serde_json::Value>, PosError> {
        let docs = self.edge.list_edi_documents(po_id).await?;
        docs.iter()
            .map(|d| {
                serde_json::to_value(d)
                    .map_err(|e| PosError::Edge(df_edge::EdgeError::InvalidInput(e.to_string())))
            })
            .collect()
    }

    /// 855 acknowledgments for a PO.
    pub async fn list_po_acknowledgments(
        &self,
        po_id: Uuid,
    ) -> Result<Vec<PoAcknowledgmentRow>, PosError> {
        Ok(self.edge.list_po_acknowledgments(po_id).await?)
    }

    /// 3-way match for a PO (ordered vs shipped vs billed).
    pub async fn three_way_match(&self, po_id: Uuid) -> Result<InvoiceMatchReport, PosError> {
        Ok(self.edge.three_way_match(po_id).await?)
    }

    /// Drain the outbox into the in-process HQ sink.
    pub async fn sync_now(&self) -> Result<ApplyReport, PosError> {
        Ok(self.edge.sync_now(self.hq.as_ref()).await?)
    }

    pub async fn sync_state(&self) -> Result<SyncState, PosError> {
        Ok(self.edge.sync_state().await?)
    }

    pub async fn pending_outbox_count(&self) -> Result<u64, PosError> {
        Ok(self.edge.pending_outbox_count().await?)
    }

    /// Parse scanner input against a catalog (real `df-hw` logic:
    /// trims CR/LF framing, applies an optional `qty*barcode`
    /// prefix, applies the catalog quantity multiplier).
    pub fn scan_barcode(
        &self,
        input: &str,
        catalog: &[ScanCatalogEntry],
    ) -> Result<ScanResult, PosError> {
        let entries: Vec<BarcodeEntry> = catalog
            .iter()
            .map(|entry| BarcodeEntry {
                barcode: entry.barcode.clone(),
                uom_code: entry.uom_code.clone(),
                qty_multiplier: entry.qty_multiplier.parse().unwrap_or(Decimal::ONE),
            })
            .collect();
        let scan = parse_scanner_input(input, &entries)?;
        Ok(ScanResult {
            barcode: scan.barcode,
            qty: scan.qty.to_string(),
            uom_code: scan.uom_code,
        })
    }

    /// Text of every receipt captured by the mock printer so far
    /// (the receipt preview in the UI).
    pub fn last_receipt_text(&self) -> String {
        self.printer.captured_text()
    }

    /// How many receipts the mock printer has captured.
    pub fn receipt_count(&self) -> usize {
        self.printer.captured().len()
    }
}

/// One catalog row for [`PosApp::scan_barcode`] (JSON in/out).
/// `qty_multiplier` is a decimal string (e.g. `"12"` for a case).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanCatalogEntry {
    pub barcode: String,
    pub uom_code: String,
    pub qty_multiplier: String,
}

/// Result of [`PosApp::scan_barcode`] (JSON out). `qty` is a decimal
/// string in base units.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanResult {
    pub barcode: String,
    pub qty: String,
    pub uom_code: String,
}

#[cfg(feature = "tauri-shell")]
fn cmd_err(err: PosError) -> String {
    err.to_string()
}

// --- Tauri commands (only with the `tauri-shell` feature). -----------

#[cfg(feature = "tauri-shell")]
mod commands {
    use super::*;
    use tauri::State;

    #[tauri::command]
    pub async fn get_status(app: State<'_, PosApp>) -> Result<serde_json::Value, String> {
        Ok(serde_json::json!({
            "store_id": app.edge().config().store_id,
            "store_name": app.store_name(),
            "currency": app.edge().currency().code(),
            "provider": app.provider_name(),
            "pending_outbox": app.pending_outbox_count().await.map_err(cmd_err)?,
            "receipts_printed": app.receipt_count(),
        }))
    }

    #[tauri::command]
    pub async fn set_provider(app: State<'_, PosApp>, name: String) -> Result<String, String> {
        app.set_provider(&name).map_err(cmd_err)?;
        Ok(app.provider_name())
    }

    #[tauri::command]
    pub async fn price_preview(
        app: State<'_, PosApp>,
        input: SaleInput,
    ) -> Result<PricePreview, String> {
        app.price_preview(&input).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn checkout(
        app: State<'_, PosApp>,
        input: SaleInput,
    ) -> Result<CompletedSale, String> {
        app.checkout(input).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn open_till(
        app: State<'_, PosApp>,
        cashier_id: Uuid,
        opening_float: Money,
    ) -> Result<df_db::models::TillSession, String> {
        app.open_till(cashier_id, opening_float)
            .await
            .map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn close_till(
        app: State<'_, PosApp>,
        till_id: Uuid,
        counted_cash: Money,
    ) -> Result<ZReport, String> {
        app.close_till(till_id, counted_cash).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn park_hold(app: State<'_, PosApp>, input: SaleInput) -> Result<Uuid, String> {
        app.park_hold(input).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn list_holds(app: State<'_, PosApp>) -> Result<Vec<Uuid>, String> {
        Ok(app.list_holds().await)
    }

    #[tauri::command]
    pub async fn resume_hold(app: State<'_, PosApp>, hold_id: Uuid) -> Result<SaleInput, String> {
        app.resume_hold(hold_id).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn record_quote(app: State<'_, PosApp>, input: SaleInput) -> Result<Uuid, String> {
        app.record_quote(input).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn record_layaway(
        app: State<'_, PosApp>,
        input: SaleInput,
        deposit: TenderInput,
    ) -> Result<Uuid, String> {
        app.record_layaway(input, deposit).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn record_return(
        app: State<'_, PosApp>,
        original_tx_id: Uuid,
        lines: Vec<ReturnLineInput>,
    ) -> Result<CompletedSale, String> {
        app.record_return(original_tx_id, lines)
            .await
            .map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn void_transaction(
        app: State<'_, PosApp>,
        id: Uuid,
    ) -> Result<df_db::models::Transaction, String> {
        app.void_transaction(id).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn sync_state(app: State<'_, PosApp>) -> Result<SyncState, String> {
        app.sync_state().await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn sync_now(app: State<'_, PosApp>) -> Result<ApplyReport, String> {
        app.sync_now().await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn scan_barcode(
        app: State<'_, PosApp>,
        input: String,
        catalog: Vec<ScanCatalogEntry>,
    ) -> Result<ScanResult, String> {
        app.scan_barcode(&input, &catalog).map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn last_receipt_text(app: State<'_, PosApp>) -> Result<String, String> {
        Ok(app.last_receipt_text())
    }

    // --- Counter-UI port (same JSON shapes as the edge HTTP API;
    // the frontend's `api.ts` mappers handle both paths). ---

    #[tauri::command]
    pub async fn search_products(
        app: State<'_, PosApp>,
        q: Option<String>,
        sku: Option<String>,
        barcode: Option<String>,
        limit: Option<usize>,
    ) -> Result<Vec<ProductSearchResult>, String> {
        app.search_products(q, sku, barcode, limit)
            .await
            .map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn list_price_levels(
        app: State<'_, PosApp>,
    ) -> Result<Vec<df_db::models::PriceLevel>, String> {
        app.list_price_levels().await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn search_customers(
        app: State<'_, PosApp>,
        q: Option<String>,
    ) -> Result<Vec<df_db::models::Customer>, String> {
        app.search_customers(q).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn customer_summary(
        app: State<'_, PosApp>,
        id: Uuid,
    ) -> Result<ArCustomerSummary, String> {
        app.customer_summary(id).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn customer_transactions(
        app: State<'_, PosApp>,
        id: Uuid,
        limit: Option<usize>,
    ) -> Result<Vec<TransactionView>, String> {
        app.customer_transactions(id, limit).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn get_transaction(
        app: State<'_, PosApp>,
        id: Uuid,
    ) -> Result<TransactionView, String> {
        app.transaction_view(id).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn get_invoice(app: State<'_, PosApp>, id: Uuid) -> Result<InvoiceView, String> {
        app.invoice(id).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn list_tint_colors(
        app: State<'_, PosApp>,
        manufacturer: Option<String>,
        query: Option<String>,
    ) -> Result<Vec<df_db::models::ColorCatalogEntry>, String> {
        app.search_tint_colors(
            manufacturer.as_deref().unwrap_or(""),
            query.as_deref().unwrap_or(""),
        )
        .await
        .map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn list_tint_colorants(app: State<'_, PosApp>) -> Result<Vec<ColorantView>, String> {
        app.tint_colorants().await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn list_tint_formulas(
        app: State<'_, PosApp>,
        query: Option<String>,
        customer_id: Option<Uuid>,
        job_id: Option<Uuid>,
    ) -> Result<Vec<df_db::models::TintFormula>, String> {
        app.search_tint_formulas(query, customer_id, job_id)
            .await
            .map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn create_tint_formula(
        app: State<'_, PosApp>,
        customer_id: Option<Uuid>,
        job_id: Option<Uuid>,
        color_code: String,
        color_name: String,
        base_product_id: Uuid,
        container_volume_ml: i32,
        sheen: Option<String>,
        colorants: Vec<df_edge::CreateFormulaColorant>,
    ) -> Result<df_db::models::TintFormula, String> {
        app.create_tint_formula(CreateTintFormulaRequest {
            customer_id,
            job_id,
            color_code,
            color_name,
            base_product_id,
            container_volume_ml,
            sheen,
            colorants,
        })
        .await
        .map_err(cmd_err)
    }

    // --- Orders / Transfers / Accounts screens (same JSON shapes
    // as the edge HTTP API; the frontend's `api.ts` mappers handle
    // both paths). ---

    #[tauri::command]
    pub async fn list_stores(app: State<'_, PosApp>) -> Result<Vec<df_db::models::Store>, String> {
        app.list_stores().await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn inventory_balances(
        app: State<'_, PosApp>,
        store_id: Uuid,
    ) -> Result<Vec<df_db::InventoryBalance>, String> {
        app.inventory_balances(store_id).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn suggest_replenishment(
        app: State<'_, PosApp>,
        store_id: Option<Uuid>,
        days: Option<i64>,
        lead_time_days: Option<i64>,
    ) -> Result<Vec<SuggestedPurchaseOrder>, String> {
        app.suggest_replenishment(store_id, days, lead_time_days)
            .await
            .map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn list_purchase_orders(
        app: State<'_, PosApp>,
        store_id: Uuid,
    ) -> Result<Vec<PurchaseOrderView>, String> {
        app.list_purchase_orders(store_id).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn create_purchase_order(
        app: State<'_, PosApp>,
        vendor_id: String,
        store_id: Option<Uuid>,
        lines: Vec<CreatePoLineRequest>,
    ) -> Result<PurchaseOrderView, String> {
        app.create_purchase_order(vendor_id, store_id, lines)
            .await
            .map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn receive_purchase_order(
        app: State<'_, PosApp>,
        id: Uuid,
        lines: Vec<ReceivePoLineRequest>,
    ) -> Result<PurchaseOrderView, String> {
        app.receive_purchase_order(id, lines).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn list_transfers(
        app: State<'_, PosApp>,
        store_id: Uuid,
    ) -> Result<Vec<Transfer>, String> {
        app.list_transfers(store_id).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn create_transfer(
        app: State<'_, PosApp>,
        from_store_id: Uuid,
        to_store_id: Uuid,
        lines: Vec<TransferLineView>,
    ) -> Result<Transfer, String> {
        app.create_transfer(from_store_id, to_store_id, lines)
            .await
            .map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn ship_transfer(app: State<'_, PosApp>, id: Uuid) -> Result<Transfer, String> {
        app.ship_transfer(id).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn receive_transfer(app: State<'_, PosApp>, id: Uuid) -> Result<Transfer, String> {
        app.receive_transfer(id).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn get_ar_aging(
        app: State<'_, PosApp>,
        store_id: Uuid,
        as_of: Option<String>,
    ) -> Result<AgingView, String> {
        app.ar_aging(store_id, as_of).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn get_ar_collections(
        app: State<'_, PosApp>,
        store_id: Uuid,
        as_of: Option<String>,
    ) -> Result<CollectionsView, String> {
        app.ar_collections(store_id, as_of).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn post_ar_payment(
        app: State<'_, PosApp>,
        customer_id: Uuid,
        amount: Money,
        method: String,
        charge_entry_id: Option<Uuid>,
    ) -> Result<PostedArPayment, String> {
        app.post_ar_payment(customer_id, amount, method, charge_entry_id)
            .await
            .map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn open_charges(
        app: State<'_, PosApp>,
        customer_id: Uuid,
    ) -> Result<Vec<OpenInvoiceCharge>, String> {
        app.open_charges(customer_id).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn set_customer_price_level(
        app: State<'_, PosApp>,
        id: Uuid,
        price_level_id: Option<Uuid>,
    ) -> Result<df_db::models::Customer, String> {
        app.set_customer_price_level(id, price_level_id)
            .await
            .map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn send_purchase_order(
        app: State<'_, PosApp>,
        id: Uuid,
        out_dir: Option<String>,
    ) -> Result<SendPoResponse, String> {
        app.send_purchase_order(id, out_dir).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn list_edi_documents(
        app: State<'_, PosApp>,
        po_id: Uuid,
    ) -> Result<Vec<serde_json::Value>, String> {
        app.list_edi_documents(po_id).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn list_po_acknowledgments(
        app: State<'_, PosApp>,
        po_id: Uuid,
    ) -> Result<Vec<PoAcknowledgmentRow>, String> {
        app.list_po_acknowledgments(po_id).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn three_way_match(
        app: State<'_, PosApp>,
        po_id: Uuid,
    ) -> Result<InvoiceMatchReport, String> {
        app.three_way_match(po_id).await.map_err(cmd_err)
    }

    // --- Vendors / Dashboards screens (same JSON shapes as the
    // edge HTTP API; the frontend's `api.ts` mappers handle both
    // paths). ---

    #[tauri::command]
    pub async fn list_vendors(app: State<'_, PosApp>) -> Result<Vec<VendorView>, String> {
        app.list_vendors().await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn get_vendor(app: State<'_, PosApp>, id: Uuid) -> Result<VendorDetail, String> {
        app.get_vendor(id).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn create_vendor(
        app: State<'_, PosApp>,
        name: String,
        display_name: Option<String>,
        contact_name: Option<String>,
        email: Option<String>,
        phone: Option<String>,
        edi_enabled: Option<bool>,
    ) -> Result<VendorView, String> {
        app.create_vendor(name, display_name, contact_name, email, phone, edi_enabled)
            .await
            .map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn update_vendor(
        app: State<'_, PosApp>,
        id: Uuid,
        display_name: Option<String>,
        contact_name: Option<String>,
        email: Option<String>,
        phone: Option<String>,
        edi_enabled: Option<bool>,
    ) -> Result<VendorView, String> {
        app.update_vendor(id, display_name, contact_name, email, phone, edi_enabled)
            .await
            .map_err(cmd_err)
    }

    /// Parse a `YYYY-MM-DD` command argument (same rule as the HTTP
    /// `bi_date` helper: a malformed date is an error, not a
    /// default).
    fn dashboard_date(text: &str, label: &str) -> Result<chrono::NaiveDate, String> {
        chrono::NaiveDate::from_str(text)
            .map_err(|_| format!("{label} must be YYYY-MM-DD, got {text:?}"))
    }

    #[tauri::command]
    pub async fn get_dashboard(
        app: State<'_, PosApp>,
        store_id: Uuid,
        start: String,
        end: String,
    ) -> Result<DashboardAggregate, String> {
        let start = dashboard_date(&start, "start")?;
        let end = dashboard_date(&end, "end")?;
        app.get_dashboard(store_id, start, end)
            .await
            .map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn get_kpi_dashboard(
        app: State<'_, PosApp>,
        store_id: Uuid,
        start: String,
        end: String,
        as_of: Option<String>,
    ) -> Result<KpiDashboard, String> {
        let start = dashboard_date(&start, "start")?;
        let end = dashboard_date(&end, "end")?;
        let as_of = match as_of {
            Some(text) => dashboard_date(&text, "as_of")?,
            None => end,
        };
        app.get_kpi_dashboard(store_id, start, end, as_of)
            .await
            .map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn import_products(
        app: State<'_, PosApp>,
        store_id: Option<Uuid>,
        rows: Vec<df_db::ImportProductRow>,
    ) -> Result<df_db::ProductImportResult, String> {
        app.import_products(store_id, rows).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn list_reorder_points(
        app: State<'_, PosApp>,
        store_id: Uuid,
    ) -> Result<Vec<df_db::models::ReorderPoint>, String> {
        app.list_reorder_points(store_id).await.map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn set_reorder_point(
        app: State<'_, PosApp>,
        store_id: Uuid,
        product_id: Uuid,
        min_qty: Decimal,
        max_qty: Decimal,
        reorder_qty: Decimal,
    ) -> Result<df_db::models::ReorderPoint, String> {
        app.set_reorder_point(store_id, product_id, min_qty, max_qty, reorder_qty)
            .await
            .map_err(cmd_err)
    }

    #[tauri::command]
    pub async fn list_transport_records(
        app: State<'_, PosApp>,
        vendor_id: String,
    ) -> Result<Vec<serde_json::Value>, String> {
        app.list_transport_records(&vendor_id)
            .await
            .map_err(cmd_err)
    }

    // --- auth commands (Phase 7): the same login / setup / switch /
    // logout / override surface as the edge HTTP `/pos/auth/*`
    // endpoints, backed by the same `df_db` functions the HTTP
    // handlers call. The frontend (`src/auth.ts`) uses these instead
    // of HTTP when it runs inside the Tauri shell, where there is no
    // Vite proxy and no HTTP edge to talk to. Login responses use
    // the canonical flat `df_auth_http::LoginResponse` shape, so
    // `normalizeSession` parses them exactly like the HTTP ones.

    /// Map an auth failure to the same message the HTTP layer
    /// returns (see `df_auth_http::login_error`): a generic 401
    /// text for bad credentials, so the boundary cannot probe
    /// which emails exist or which accounts are active.
    fn auth_err(err: df_auth::AuthError) -> String {
        use df_auth::AuthError;
        match err {
            AuthError::InvalidCredentials | AuthError::AccountInactive => {
                "invalid credentials".to_string()
            }
            AuthError::PortalNotLinked => "portal user has no linked customer".to_string(),
            AuthError::PermissionDenied(message) => message,
            AuthError::InvalidSession => "invalid or expired session".to_string(),
            _ => "login failed".to_string(),
        }
    }

    #[tauri::command]
    pub async fn auth_login(
        app: State<'_, PosApp>,
        email: String,
        password: String,
    ) -> Result<df_auth_http::LoginResponse, String> {
        let outcome = df_db::login_with_password(app.edge().pool(), &email, &password, false)
            .await
            .map_err(auth_err)?;
        // Best-effort keychain persistence (post-v1.3.0 roadmap
        // item 3): a keychain failure must never fail a login —
        // the in-memory token still works for the app's lifetime.
        let _ = crate::keychain::store_session_token(&outcome.token);
        Ok(df_auth_http::LoginResponse::from_outcome(&outcome))
    }

    #[tauri::command]
    pub async fn auth_setup(
        app: State<'_, PosApp>,
        email: String,
        display_name: Option<String>,
        password: String,
    ) -> Result<df_auth_http::LoginResponse, String> {
        let outcome = df_db::setup_first_admin(
            app.edge().pool(),
            app.edge().config().org_id,
            &email,
            display_name.as_deref(),
            &password,
        )
        .await
        .map_err(|err| match err {
            df_db::SetupError::AlreadySetup => {
                "setup already complete — a user already exists".to_string()
            }
            df_db::SetupError::InvalidInput(message) => message,
            df_db::SetupError::Database(_) => "setup failed".to_string(),
        })?;
        // Best-effort keychain persistence — see `auth_login`.
        let _ = crate::keychain::store_session_token(&outcome.token);
        Ok(df_auth_http::LoginResponse::from_outcome(&outcome))
    }

    #[tauri::command]
    pub async fn auth_setup_status(
        app: State<'_, PosApp>,
    ) -> Result<df_auth_http::SetupStatusResponse, String> {
        let count = df_db::count_users(app.edge().pool())
            .await
            .map_err(|_| "setup status check failed".to_string())?;
        Ok(df_auth_http::SetupStatusResponse {
            needs_setup: count == 0,
        })
    }

    #[tauri::command]
    pub async fn auth_counter_switch(
        app: State<'_, PosApp>,
        email: String,
        pin: Option<String>,
        badge_token: Option<String>,
    ) -> Result<df_auth_http::LoginResponse, String> {
        let pool = app.edge().pool();
        let outcome = if let Some(pin) = pin.as_deref() {
            df_db::login_with_pin(pool, &email, pin)
                .await
                .map_err(auth_err)?
        } else if let Some(badge) = badge_token.as_deref() {
            df_db::login_with_badge(pool, &email, badge)
                .await
                .map_err(auth_err)?
        } else {
            return Err("counter-switch needs a pin or a badge_token".to_string());
        };
        // Best-effort keychain persistence — see `auth_login`.
        let _ = crate::keychain::store_session_token(&outcome.token);
        Ok(df_auth_http::LoginResponse::from_outcome(&outcome))
    }

    #[tauri::command]
    pub async fn auth_logout(
        app: State<'_, PosApp>,
        token: String,
    ) -> Result<df_auth_http::LogoutResponse, String> {
        // Best-effort, like the HTTP logout: the frontend clears its
        // local session regardless, so an unknown/expired token is
        // `revoked: false`, never an error. The keychain entry is
        // cleared too (post-v1.3.0 roadmap item 3) so a restart
        // after logout does not resurrect the session.
        let _ = crate::keychain::clear_session_token();
        let pool = app.edge().pool();
        let revoked = match df_db::validate_session_token(pool, &token).await {
            Ok(session) => df_db::revoke_session(pool, session.id).await.is_ok(),
            Err(_) => false,
        };
        Ok(df_auth_http::LogoutResponse { revoked })
    }

    #[tauri::command]
    pub async fn auth_override_verify(
        app: State<'_, PosApp>,
        user_id: String,
        pin: String,
        reason_code: String,
    ) -> Result<df_auth_http::OverrideVerifyResponse, String> {
        if reason_code.trim().is_empty() {
            return Err("reason_code is required".to_string());
        }
        let user_id =
            Uuid::parse_str(&user_id).map_err(|_| format!("user_id is not a UUID: {user_id:?}"))?;
        let pool = app.edge().pool();
        let user = df_db::get_user_by_id(pool, user_id)
            .await
            .map_err(|_| auth_err(df_auth::AuthError::InvalidCredentials))?;
        let approval = df_db::verify_manager_override(
            pool,
            &user.email,
            &df_auth::OverrideCredential::Pin(pin),
        )
        .await
        .map_err(auth_err)?;
        Ok(df_auth_http::OverrideVerifyResponse::from_approval(
            &approval,
        ))
    }

    /// Return the base URL (`http://127.0.0.1:<port>`) of the embedded
    /// loopback `df-edge` HTTP server started in `main.rs`, so the
    /// frontend reaches every edge endpoint (including back-office,
    /// Sync dead-letters, and Admin screens) with full Bearer RBAC.
    #[tauri::command]
    pub fn get_api_base_url(app: State<'_, PosApp>) -> Result<String, String> {
        app.loopback_url()
            .ok_or_else(|| "embedded edge HTTP server is not running".to_string())
    }

    // --- OS-keychain session commands (post-v1.3.0 roadmap item 3).
    // The frontend logs in over HTTP to the loopback edge (see
    // `src/auth.ts`), so it stores / restores / clears the token
    // through these commands directly rather than through the
    // `auth_*` commands above (which persist best-effort as well,
    // for the day the frontend switches to them).

    /// The stored session token, or `None` when nothing is stored.
    /// The frontend calls this once on startup (native Tauri only)
    /// to restore the session without re-entering credentials.
    #[tauri::command]
    pub fn auth_keychain_get() -> Result<Option<String>, String> {
        crate::keychain::load_session_token()
    }

    /// Store a session token in the OS keychain. Called by the
    /// frontend after an HTTP login / setup / counter-switch.
    #[tauri::command]
    pub fn auth_keychain_store(token: String) -> Result<(), String> {
        crate::keychain::store_session_token(&token)
    }

    /// Delete the stored session token. Called by the frontend on
    /// logout (and a no-op when nothing is stored).
    #[tauri::command]
    pub fn auth_keychain_clear() -> Result<(), String> {
        crate::keychain::clear_session_token()
    }
}

/// Run the native Tauri shell around an already-opened [`PosApp`].
/// Only available with the `tauri-shell` feature (needs webkit2gtk
/// etc. — see `apps/pos-desktop/README.md`).
#[cfg(feature = "tauri-shell")]
pub fn run(app: PosApp) {
    tauri::Builder::default()
        .manage(app)
        .invoke_handler(tauri::generate_handler![
            commands::get_api_base_url,
            commands::get_status,
            commands::set_provider,
            commands::price_preview,
            commands::checkout,
            commands::open_till,
            commands::close_till,
            commands::park_hold,
            commands::list_holds,
            commands::resume_hold,
            commands::record_quote,
            commands::record_layaway,
            commands::record_return,
            commands::void_transaction,
            commands::sync_state,
            commands::sync_now,
            commands::scan_barcode,
            commands::last_receipt_text,
            commands::search_products,
            commands::list_price_levels,
            commands::search_customers,
            commands::customer_summary,
            commands::customer_transactions,
            commands::get_transaction,
            commands::get_invoice,
            commands::list_tint_colors,
            commands::list_tint_colorants,
            commands::list_tint_formulas,
            commands::create_tint_formula,
            commands::list_stores,
            commands::inventory_balances,
            commands::suggest_replenishment,
            commands::list_purchase_orders,
            commands::create_purchase_order,
            commands::receive_purchase_order,
            commands::list_transfers,
            commands::create_transfer,
            commands::ship_transfer,
            commands::receive_transfer,
            commands::get_ar_aging,
            commands::get_ar_collections,
            commands::post_ar_payment,
            commands::open_charges,
            commands::set_customer_price_level,
            commands::send_purchase_order,
            commands::list_edi_documents,
            commands::list_po_acknowledgments,
            commands::three_way_match,
            commands::list_vendors,
            commands::get_vendor,
            commands::create_vendor,
            commands::update_vendor,
            commands::get_dashboard,
            commands::get_kpi_dashboard,
            commands::import_products,
            commands::list_reorder_points,
            commands::set_reorder_point,
            commands::list_transport_records,
            commands::auth_login,
            commands::auth_setup,
            commands::auth_setup_status,
            commands::auth_counter_switch,
            commands::auth_logout,
            commands::auth_override_verify,
            commands::auth_keychain_get,
            commands::auth_keychain_store,
            commands::auth_keychain_clear,
        ])
        .run(tauri::generate_context!())
        .expect("error while running the Decor POS application");
}

/// Default edge config for the desktop app. Store/org ids come from
/// `DF_STORE_ID` / `DF_ORG_ID` (UUIDs) when set, else fixed demo ids
/// so the local `pos-desktop.db` keeps working across runs.
///
/// Currency comes from `DF_CURRENCY` (`USD` or `CAD`) when set and
/// valid, else `USD`. It only seeds a fresh store row: once the row
/// exists, the Admin screen's saved currency is the runtime
/// currency, so this store runs CAD from the saved row even without
/// `DF_CURRENCY=CAD` (and `DF_COUNTRY=CA` `DF_REGION=BC`, read by
/// [`PosApp::open`] for the first-boot store seed). The `USD`
/// fallback preserves the previous behaviour for any other store;
/// it is not this store's value.
pub fn default_config() -> EdgeConfig {
    let store_id = std::env::var("DF_STORE_ID")
        .ok()
        .and_then(|v| Uuid::parse_str(&v).ok())
        .unwrap_or_else(|| Uuid::from_u128(0xA000));
    let org_id = std::env::var("DF_ORG_ID")
        .ok()
        .and_then(|v| Uuid::parse_str(&v).ok())
        .unwrap_or_else(|| Uuid::from_u128(0xB000));
    let db_url = std::env::var("DF_DB").unwrap_or_else(|_| "sqlite:pos-desktop.db".to_string());
    let store_name =
        std::env::var("DF_STORE_NAME").unwrap_or_else(|_| "Decor POS Store".to_string());
    let currency = std::env::var("DF_CURRENCY")
        .ok()
        .and_then(|v| df_domain::Currency::from_str(v.trim()).ok())
        .unwrap_or(df_domain::Currency::Usd);
    EdgeConfig {
        store_id,
        org_id,
        db_url,
        store_name,
        currency,
        surcharge_rules: EdgeConfig::default_surcharge_rules(currency),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use df_domain::Currency;

    fn test_config() -> EdgeConfig {
        EdgeConfig {
            store_id: Uuid::from_u128(0xA000),
            org_id: Uuid::from_u128(0xB000),
            db_url: "sqlite::memory:".to_string(),
            store_name: "Test Paint Co".to_string(),
            currency: Currency::Usd,
            surcharge_rules: EdgeConfig::default_surcharge_rules(Currency::Usd),
        }
    }

    #[tokio::test]
    async fn pos_app_opens_switches_provider_and_scans() {
        let app = PosApp::open(test_config()).await.unwrap();
        assert_eq!(app.store_name(), "Test Paint Co");
        assert_eq!(app.provider_name(), "mock");
        assert!(app.set_provider("standalone").is_ok());
        assert_eq!(app.provider_name(), "standalone");
        assert!(app.set_provider("stripe_terminal").is_err());
        assert_eq!(app.provider_name(), "standalone");

        // Scanner parsing is the real df-hw logic, via the app.
        let catalog = vec![ScanCatalogEntry {
            barcode: "012345678905".to_string(),
            uom_code: "ea".to_string(),
            qty_multiplier: "1".to_string(),
        }];
        let scan = app.scan_barcode("2*012345678905\r\n", &catalog).unwrap();
        assert_eq!(scan.barcode, "012345678905");
        assert_eq!(scan.qty, "2");
        assert_eq!(scan.uom_code, "ea");
        assert!(app.scan_barcode("999999999999", &catalog).is_err());
        assert_eq!(app.receipt_count(), 0);
        assert_eq!(app.last_receipt_text(), "");
    }

    #[tokio::test]
    async fn pos_app_orders_transfers_accounts_methods() {
        let app = PosApp::open(test_config()).await.unwrap();
        let store_id = Uuid::from_u128(0xA000);

        // One store is seeded on first boot; nothing else exists yet.
        let stores = app.list_stores().await.unwrap();
        assert_eq!(stores.len(), 1);
        assert_eq!(stores[0].id, store_id);

        assert!(app.list_purchase_orders(store_id).await.unwrap().is_empty());
        assert!(app.list_transfers(store_id).await.unwrap().is_empty());
        assert!(app.inventory_balances(store_id).await.unwrap().is_empty());
        assert!(
            app.suggest_replenishment(Some(store_id), None, None)
                .await
                .unwrap()
                .is_empty()
        );
        let aging = app.ar_aging(store_id, None).await.unwrap();
        assert!(aging.customers.is_empty());
        let collections = app.ar_collections(store_id, None).await.unwrap();
        assert!(collections.customers.is_empty());

        // Unknown ids are errors, not empty values.
        let missing = Uuid::now_v7();
        assert!(
            app.post_ar_payment(
                missing,
                Money::new(Decimal::from(10), Currency::Usd),
                "Cash".into(),
                None
            )
            .await
            .is_err()
        );
        assert!(app.set_customer_price_level(missing, None).await.is_err());
        assert!(app.ship_transfer(missing).await.is_err());
        assert!(app.receive_transfer(missing).await.is_err());
        assert!(app.three_way_match(missing).await.is_err());
    }

    #[tokio::test]
    async fn pos_app_vendors_dashboard_import_reorder_methods() {
        let app = PosApp::open(test_config()).await.unwrap();
        let store_id = Uuid::from_u128(0xA000);
        let today = chrono::Utc::now().date_naive();

        // Vendors: empty on a fresh edge; create / duplicate /
        // update / unknown-id behaviour.
        assert!(app.list_vendors().await.unwrap().is_empty());
        let vendor = app
            .create_vendor(
                "Benjamin Moore".to_string(),
                Some("Benjamin Moore".to_string()),
                None,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(vendor.name, "Benjamin Moore");
        assert_eq!(vendor.po_count, 0);
        assert_eq!(vendor.open_po_count, 0);
        assert!(vendor.last_po_at.is_none());
        assert!(!vendor.edi_enabled);
        assert!(
            app.create_vendor("Benjamin Moore".to_string(), None, None, None, None, None)
                .await
                .is_err()
        );
        assert!(
            app.create_vendor("   ".to_string(), None, None, None, None, None)
                .await
                .is_err()
        );
        let updated = app
            .update_vendor(
                vendor.id,
                Some("BM".to_string()),
                Some("Pat".to_string()),
                None,
                None,
                Some(true),
            )
            .await
            .unwrap();
        assert_eq!(updated.name, "Benjamin Moore");
        assert_eq!(updated.display_name.as_deref(), Some("BM"));
        assert_eq!(updated.contact_name.as_deref(), Some("Pat"));
        assert!(updated.edi_enabled);
        let detail = app.get_vendor(vendor.id).await.unwrap();
        assert_eq!(detail.vendor.id, vendor.id);
        assert!(detail.purchase_orders.is_empty());
        assert!(app.get_vendor(Uuid::now_v7()).await.is_err());

        // Import: one real row creates one product.
        let imported = app
            .import_products(
                Some(store_id),
                vec![df_db::ImportProductRow {
                    row: 2,
                    sku: "BM-REGAL-1G".to_string(),
                    name: "Regal Select Interior Gallon".to_string(),
                    category: String::new(),
                    line: String::new(),
                    color: String::new(),
                    size: "1 gal".to_string(),
                    upc: String::new(),
                    msrp: String::new(),
                    map: String::new(),
                    net_price: "50.00".to_string(),
                    list_price: "100.00".to_string(),
                    brand_code: "BM".to_string(),
                    source_metadata: None,
                }],
            )
            .await
            .unwrap();
        assert_eq!(imported.created, 1);
        assert_eq!(imported.failed, 0);
        let products = app
            .search_products(None, Some("BM-REGAL-1G".to_string()), None, None)
            .await
            .unwrap();
        assert_eq!(products.len(), 1);
        let product_id = products[0].product_id;

        // Reorder points: set then list.
        assert!(app.list_reorder_points(store_id).await.unwrap().is_empty());
        let point = app
            .set_reorder_point(
                store_id,
                product_id,
                Decimal::from(2),
                Decimal::from(10),
                Decimal::from(5),
            )
            .await
            .unwrap();
        assert_eq!(point.min_qty, Decimal::from(2));
        let points = app.list_reorder_points(store_id).await.unwrap();
        assert_eq!(points.len(), 1);

        // Dashboards on an empty day: zeros, one daily row. The
        // imported product is low-stock: its reorder point is min 2
        // and nothing is on hand yet.
        let dashboard = app.get_dashboard(store_id, today, today).await.unwrap();
        assert_eq!(dashboard.sales.sale_count, 0);
        assert!(dashboard.sales.avg_ticket.is_none());
        assert_eq!(dashboard.daily.len(), 1);
        assert!(dashboard.by_category.is_empty());
        assert!(dashboard.tenders.is_empty());
        assert_eq!(dashboard.low_stock.len(), 1);
        assert_eq!(dashboard.low_stock[0].sku, "BM-REGAL-1G");
        assert_eq!(dashboard.low_stock[0].on_hand, Decimal::ZERO);
        assert_eq!(dashboard.low_stock[0].min_qty, Some(Decimal::from(2)));
        let kpi = app
            .get_kpi_dashboard(store_id, today, today, today)
            .await
            .unwrap();
        assert_eq!(kpi.sales.sale_count, 0);

        // Transport audit trail: no records for this vendor yet.
        assert!(
            app.list_transport_records("Benjamin Moore")
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn pos_app_counter_reads_and_tint_formula_validation() {
        use std::str::FromStr;

        let app = PosApp::open(test_config()).await.unwrap();

        // The four price levels are seeded by `Edge::open`.
        let levels = app.list_price_levels().await.unwrap();
        assert_eq!(levels.len(), 4);
        assert!(levels.iter().any(|l| l.code == "gold"));

        // Empty catalog / customer book on a fresh edge.
        assert!(
            app.search_products(Some("regal".to_string()), None, None, None)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            app.search_customers(Some("nobody".to_string()))
                .await
                .unwrap()
                .is_empty()
        );
        assert!(app.search_tint_colors("", "").await.unwrap().is_empty());
        assert!(app.tint_colorants().await.unwrap().is_empty());
        assert!(
            app.search_tint_formulas(Some("oc-1".to_string()), None, None)
                .await
                .unwrap()
                .is_empty()
        );

        // Unknown ids are errors, not empty values.
        let missing = Uuid::now_v7();
        assert!(app.customer_summary(missing).await.is_err());
        assert!(app.transaction_view(missing).await.is_err());
        assert!(app.invoice(missing).await.is_err());
        assert!(app.customer_transactions(missing, None).await.is_err());

        // Formula creation validates before storing: an unknown
        // colorant code is rejected (no colorant rows seeded here).
        let bad_formula = CreateTintFormulaRequest {
            customer_id: None,
            job_id: None,
            color_code: "OC-1".to_string(),
            color_name: "Test White".to_string(),
            base_product_id: Uuid::now_v7(),
            container_volume_ml: 3785,
            sheen: None,
            colorants: vec![df_edge::CreateFormulaColorant {
                code: "S1".to_string(),
                oz: Decimal::from_str("1.5").unwrap(),
                shots: 0,
            }],
        };
        assert!(app.create_tint_formula(bad_formula).await.is_err());
    }

    #[tokio::test]
    async fn pos_app_embedded_loopback_http_parity() {
        let app = PosApp::open(test_config()).await.unwrap();
        let base = app.start_loopback_server().await.unwrap();
        assert!(base.starts_with("http://127.0.0.1:"));
        // Idempotent second call returns the exact same loopback URL.
        assert_eq!(app.start_loopback_server().await.unwrap(), base);

        let client = reqwest::Client::new();

        // 1. CORS preflight for both Linux/macOS (`tauri://localhost`)
        //    and Windows WebView2 (`http://tauri.localhost`) origins.
        for origin in ["tauri://localhost", "http://tauri.localhost"] {
            let preflight = client
                .request(reqwest::Method::OPTIONS, format!("{base}/admin/store"))
                .header("Origin", origin)
                .header("Access-Control-Request-Method", "POST")
                .send()
                .await
                .unwrap();
            assert_eq!(preflight.status(), reqwest::StatusCode::NO_CONTENT);
            assert_eq!(
                preflight
                    .headers()
                    .get("access-control-allow-origin")
                    .and_then(|v| v.to_str().ok()),
                Some(origin)
            );
        }

        // Unlisted external origin gets no Allow-Origin header.
        let evil = client
            .get(format!("{base}/health"))
            .header("Origin", "https://evil.example.com")
            .send()
            .await
            .unwrap();
        assert_eq!(evil.status(), reqwest::StatusCode::OK);
        assert!(evil.headers().get("access-control-allow-origin").is_none());

        // 2. First-run setup over loopback issues a real Admin `dfp_` session.
        let status_json: serde_json::Value = client
            .get(format!("{base}/pos/auth/setup-status"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(status_json["needs_setup"], true);

        let setup_res = client
            .post(format!("{base}/pos/auth/setup"))
            .json(&serde_json::json!({
                "email": "desktop-admin@store.test",
                "display_name": "Desktop Admin",
                "password": "desktop-password-123"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(setup_res.status(), reqwest::StatusCode::CREATED);
        let setup_json: serde_json::Value = setup_res.json().await.unwrap();
        let token = setup_json["token"].as_str().unwrap().to_string();
        assert!(token.starts_with("dfp_"));

        // 3. Real RBAC enforcement over loopback: unauthenticated -> 401.
        let unauth = client
            .get(format!("{base}/admin/users"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

        // 4. All consolidated back-office, Sync, and Admin routes answer 200
        //    with the real Admin Bearer token on the embedded loopback server.
        let today = chrono::Utc::now().date_naive().to_string();
        let store_id = Uuid::from_u128(0xA000);
        for path in [
            "/admin/store".to_string(),
            "/admin/users".to_string(),
            "/admin/service-tokens".to_string(),
            "/pos/sync/state".to_string(),
            "/pos/sync/dead-letters".to_string(),
            format!("/inventory/counts?store_id={store_id}"),
            "/pricing/rules".to_string(),
            "/crm/activities".to_string(),
            "/deliveries/dispatch".to_string(),
            "/scheduling/templates".to_string(),
            format!("/scheduling/shifts?date={today}"),
            format!("/pos/reports/daily-usage?date={today}"),
        ] {
            let res = client
                .get(format!("{base}{path}"))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), reqwest::StatusCode::OK, "GET {path}");
        }

        // 5. `POST /pos/sync/run` works out of the box via the shared in-process MemoryHq.
        let sync_res = client
            .post(format!("{base}/pos/sync/run"))
            .bearer_auth(&token)
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(sync_res.status(), reqwest::StatusCode::OK);
    }
}
