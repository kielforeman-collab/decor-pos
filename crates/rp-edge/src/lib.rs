//! `rp-edge` — local store daemon (Phase 1, v0.2; spec §7).
//!
//! The edge daemon is the offline counter brain: it prices, checks
//! out, voids and returns sales against a local SQLite database,
//! opens/closes tills, parks holds, records quotes, prints receipts,
//! kicks the cash drawer, and drains the sync outbox to HQ when a
//! sink is available — with **no network use at all** while selling.
//!
//! Start here: [`EdgeConfig`] + [`Edge::open`]. The local HTTP/WS
//! API the POS talks to is [`Edge::router`] (routes documented in
//! [`http`]); [`Edge::serve`] runs it.
//!
//! Payments and hardware come from the real sibling crates:
//! [`payments`] re-exports `rp_payments` (`PaymentProvider`,
//! `MockTerminal`, surcharge rules) and [`hw`] re-exports `rp_hw`
//! (`Printer`, `MockPrinter`, ESC/POS `ReceiptBuilder`). Receipt
//! payments are mapped from `PaymentResult` to `rp_hw`'s
//! `PaymentSummary` at the boundary in [`edge`].
//!
//! Money is `rust_decimal::Decimal` throughout — never floats. Card
//! surcharge default is 3% (see
//! [`EdgeConfig::default_surcharge_rules`]).
//!
//! Phase 4 (v0.5) adds the CRM, delivery and EDI wiring in
//! [`crm`], [`delivery`] and [`edi`]: activity log + tickler +
//! appointments + saved views + lapsed-contractor report, dispatch
//! board + packing slips + POD close-out, and X12 850 send /
//! 855-856-810-832 intake / 3-way match over the real `rp-edi`
//! parsers and transports. The domain rules live in the sibling
//! crates `rp-crm` (activities, reminders, appointments, saved
//! views, lapsed report) and `rp-delivery` (dispatch state
//! machine, POD, packing slips); these modules are the wiring
//! layer (persistence + HTTP rules over the `rp-db` repos), not a
//! second copy of that domain logic.
//!
//! Phase 6 (v1.0) adds the Scheduling+ wiring in [`scheduling`]:
//! shift templates, staff shifts, timeclock and the sales-driven
//! labor forecast + coverage check, over the `rp-scheduling`
//! domain rules and the migration `0011_phase6` tables.

pub mod ar;
pub mod backup;
pub mod backup_replica;
pub mod bi;
pub mod counter;
pub mod crm;
pub mod customers;
pub mod delivery;
pub mod edge;
pub mod edi;
pub mod error;
pub mod http;
pub mod hw;
pub mod inventory;
pub mod invoice;
pub mod payments;
pub mod portal;
pub mod pricing;
pub mod promotions;
pub mod scheduling;
pub mod spiffs;
pub mod till_closeout;
pub mod tinting;
pub mod types;
pub mod vendors;

pub use ar::{OpenInvoiceCharge, PostedArPayment};
pub use counter::{ProductSearchResult, TransactionView};
pub use crm::{
    CreateActivityRequest, CreateAppointmentRequest, CreateSavedViewRequest, LapsedReport,
    SavedViewCustomer, SnoozeActivityRequest, UpdateActivityRequest, UpdateAppointmentRequest,
};
pub use customers::CustomerInput;
pub use delivery::{
    AssignDeliveryRequest, CreateDeliveryRequest, DeliveryView, MAX_POD_PHOTO_BYTES,
    POD_PHOTO_REF_PREFIX, PackingSlipLine, PackingSlipView, PodPhotoUploadResult,
    SetDeliveryStatusRequest, SubmitPodRequest, UploadPodPhotoRequest,
};
pub use edge::{Edge, HardwareApplyOutcome, OrderDepositLedger, OrderDepositSummary};
pub use edi::{
    CatalogImportError, CatalogImportResponse, EDI_SENDER_ID, IntakeRequest, IntakeResponse,
    MarkPriceApplicationAppliedRequest, SendPoRequest, SendPoResponse,
};
pub use error::EdgeError;
pub use hw::{
    MockPrinter, PaymentSummary, Printer, ReceiptBuilder, ReceiptData, ReceiptLine, TcpPrinter,
    drawer_kick_bytes,
};
pub use inventory::{
    AgingCustomerRow, AgingView, ArCustomerSummary, BarcodeLabelItem, BarcodeLabelsRequest,
    BarcodeLabelsResponse, BulkPricingRequest, CollectionsRow, CollectionsView, CountAdjustment,
    CountLineView, CountReconcileResponse, CountSnapshotLine, CountVarianceReport,
    CountVarianceSummary, CreatePoLineRequest, CreatePurchaseOrderRequest, CreateTransferRequest,
    ImportProductsRequest, PhysicalCount, PoLineView, PricingRuleUpdate,
    PrintBarcodeLabelsResponse, PurchaseOrderView, ReceivePoLineRequest,
    ReceivePurchaseOrderRequest, ReconcileCountRequest, ReplenishmentSuggestRequest,
    ScanCountRequest, SetReorderPointRequest, ShelfTagResponse, StartCountRequest, SuggestedLine,
    SuggestedPurchaseOrder, Transfer, TransferLineView,
};
pub use invoice::{
    InvoiceCharge, InvoiceCustomer, InvoiceFormulaLine, InvoiceLine, InvoiceNoteView,
    InvoiceSearchPage, InvoiceTender, InvoiceTint, InvoiceTotals, InvoiceView,
    MAX_INVOICE_NOTE_CHARS,
};
pub use payments::{
    MockTerminal, PaymentError, PaymentProvider, PaymentRequest, PaymentResult, PaymentStatus,
    SurchargeRule, TenderKind, compute_surcharge, surcharge_rule_for,
};
pub use portal::{BopisOrderResponse, BopisOrderView, PortalCustomerView, PortalReorderResponse};
pub use promotions::{CreatePromotionRequest, UpdatePromotionRequest};
pub use rp_ar::{CollectionsEntry, FinanceChargePosted, Statement};
pub use rp_db::models::TillSession;
pub use rp_edi::{
    InvoiceMatchReport, InvoiceMatchReportRow, PoAcknowledgmentRow, PriceCatalogApplicationRow,
    TransportRecord,
};
pub use rp_reports::{DashboardAggregate, KpiDashboard};
pub use scheduling::{
    ClockRequest, CreateShiftTemplateRequest, CreateStaffShiftRequest, SetShiftStatusRequest,
};
pub use spiffs::{
    AccrualLine, CommissionByCustomer, CommissionReport, CreateSalespersonRequest,
    CreateSpiffRequest, PayCommissionRequest, PayCommissionResponse, SalespersonCommission,
    SpiffRuleView, UpdateSalespersonRequest, UpdateSpiffRequest,
};
pub use till_closeout::{
    BankDepositReport, CAD_DENOMINATIONS, CloseoutInput, DEFAULT_PAYOUT_CODES, DenominationCount,
    PayoutCodeTotal, TillCloseoutView, TillPayoutView,
};
pub use tinting::{ColorantView, CreateFormulaColorant, CreateTintFormulaRequest};
pub use types::{
    CompletedSale, EdgeConfig, PricePreview, PricePreviewLine, ReturnLineInput, SaleInput,
    SaleLineInput, SaleSignatureInput, TenderInput, ZReport,
};
pub use vendors::{CreateVendorRequest, UpdateVendorRequest, VendorDetail, VendorView};
