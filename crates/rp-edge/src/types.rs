//! Public input/output types for the edge daemon.
//!
//! All money is [`Money`] (`rust_decimal::Decimal`, scale 4) — never
//! floats. All ids are UUIDv7. These types are the JSON wire format
//! for the local HTTP API as well as the Rust API (`SaleInput` is the
//! `POST /pos/transactions` body verbatim).

use chrono::{DateTime, Utc};
use rp_domain::{Currency, Money};
use rp_payments::SurchargeRule;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::payments::{PaymentResult, TenderKind};

/// Static configuration for one store edge node.
///
/// Remote HQ (Phase 8): the push target is NOT a field here — the
/// `rp-server` binary constructs `EdgeConfig` with struct literals,
/// so a new required field would break its construction sites.
/// Instead [`Edge::open`](crate::edge::Edge::open) reads `RP_HQ_URL`
/// and `RP_HQ_TOKEN` from the environment (both must be non-empty),
/// or call [`Edge::set_remote_hq`](crate::edge::Edge::set_remote_hq).
///
/// `RP_HQ_TOKEN` is a staff session token with the `SyncIngest`
/// permission (Manager/Admin only, 8h TTL). It is held in memory
/// only and never logged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EdgeConfig {
    pub store_id: Uuid,
    pub org_id: Uuid,
    /// sqlx URL, e.g. `sqlite:edge.db` or `sqlite::memory:`.
    pub db_url: String,
    pub store_name: String,
    /// Currency used to seed a fresh store row (env `RP_CURRENCY` /
    /// `--currency`). Once the store row exists, the row's saved
    /// currency is the runtime currency (applied at startup and
    /// when the Admin screen saves one), so the Admin screen's
    /// currency governs sales — not this value.
    pub currency: Currency,
    /// Per-tender surcharge rules, applied by
    /// [`rp_payments::compute_surcharge`] at checkout and price
    /// preview. Defaults (see [`EdgeConfig::default_surcharge_rules`])
    /// to a single 3%-on-card rule, preserving the Phase 1 behaviour.
    pub surcharge_rules: Vec<SurchargeRule>,
}

impl EdgeConfig {
    /// The default surcharge rules for a store: one 3% card rule, no
    /// flat fee, no cap. Cash, charge-account and gift-card tenders
    /// carry no surcharge unless a rule is added for them.
    pub fn default_surcharge_rules(currency: Currency) -> Vec<SurchargeRule> {
        vec![SurchargeRule {
            tender: TenderKind::Card,
            pct: Decimal::from(3),
            flat: Money::zero(currency),
            max: None,
        }]
    }
}

/// One sale line as entered at the counter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaleLineInput {
    pub product_id: Uuid,
    pub sku: String,
    pub description: String,
    pub qty: Decimal,
    pub uom: String,
    /// List / fallback unit price — matrix pricing may replace it.
    pub unit_price: Money,
    pub unit_cost: Money,
}

/// One tender as entered at the counter. `amount = None` means "the
/// remaining balance" (the usual counter flow: the last tender covers
/// whatever is left). Cash may exceed the remaining balance (change
/// due); card / charge / gift-card tenders may not. `reference` is
/// the reference recorded with the payment — for E-Transfer the
/// reference the customer supplied (e.g. their confirmation number);
/// other tenders ignore it and record the provider reference.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TenderInput {
    pub kind: TenderKind,
    pub amount: Option<Money>,
    #[serde(default)]
    pub reference: Option<String>,
}

/// A customer signature captured at the till for a sale (feature
/// #6, decompile `frmSignature`): the PNG bytes from the till
/// canvas as standard base64 plus the printed name. Validated in
/// `checkout` — non-empty, valid base64, decoded bytes under the
/// 1 MB cap, printed name present and at most 26 chars (the old
/// form's `MaxLength`) — via `rp_delivery::pod::PodSignature`,
/// which also computes the stored SHA-256.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaleSignatureInput {
    pub signature_b64: String,
    pub signer_name: String,
}

/// A sale (or quote / hold) as entered at the counter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaleInput {
    pub customer_id: Option<Uuid>,
    pub job_id: Option<Uuid>,
    /// The price level to price this sale at. When `None`, the
    /// customer's stored level is used (when the sale has a
    /// customer); otherwise list pricing applies.
    #[serde(default)]
    pub price_level_id: Option<Uuid>,
    /// The job name printed on the invoice (free text; distinct
    /// from `job_id`, which points at a `customer_jobs` row).
    #[serde(default)]
    pub job_name: Option<String>,
    /// The rep for this sale. When `None`, checkout falls back to
    /// the signed-in cashier's linked rep row (see
    /// `Edge::resolve_salesperson`); a sale with no rep earns no
    /// spiffs and no commission.
    #[serde(default)]
    pub salesperson_id: Option<Uuid>,
    pub lines: Vec<SaleLineInput>,
    pub tenders: Vec<TenderInput>,
    pub po_number: Option<String>,
    /// Till-captured customer signature, when one was taken.
    /// `checkout` stores it in `sale_signatures` in the same
    /// transaction as the sale; the invoice endpoint returns it so
    /// reprint / history show who signed. Optional on purpose: the
    /// old form asked "Exit without Signature Capture?" when the
    /// clerk skipped it, so a sale without one still completes.
    /// Holds, quotes and layaways ignore it.
    #[serde(default)]
    pub signature: Option<SaleSignatureInput>,
}

/// One returned line: a quantity of a product from the original sale.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReturnLineInput {
    pub product_id: Uuid,
    pub qty: Decimal,
}

/// Outcome of a completed sale or return.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompletedSale {
    pub transaction_id: Uuid,
    pub doc_number: String,
    pub subtotal: Money,
    pub tax_total: Money,
    pub eco_fee_total: Money,
    pub pos_fee_total: Money,
    pub grand_total: Money,
    pub change_due: Money,
    pub payments: Vec<PaymentResult>,
    /// False when no printer was configured (the sale still succeeds)
    /// or the printer failed; true when the receipt printed.
    pub receipt_printed: bool,
}

/// One priced line in a [`PricePreview`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PricePreviewLine {
    pub product_id: Uuid,
    pub description: String,
    pub qty: Decimal,
    pub unit_price: Money,
    pub line_total: Money,
    pub tax_amount: Money,
    pub eco_fee_amount: Money,
    /// The promotion that set this line's price, when a promo
    /// candidate beat the matrix/level price (migration `0030`).
    #[serde(default)]
    pub promotion_id: Option<Uuid>,
    #[serde(default)]
    pub promotion_name: Option<String>,
}

/// Totals for a cart, computed without persisting anything.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PricePreview {
    pub lines: Vec<PricePreviewLine>,
    pub subtotal: Money,
    pub tax_total: Money,
    pub eco_fee_total: Money,
    pub pos_fee_total: Money,
    pub grand_total: Money,
}

/// Till close report. `gross_sales` / `tax_total` cover completed
/// `sale` documents only; `return_total` is the (negative) sum of
/// completed `return` documents. `expected_cash` is the opening float
/// plus cash payments on sales; `over_short` is
/// `counted_cash - expected_cash`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ZReport {
    pub till_id: Uuid,
    pub opened_at: DateTime<Utc>,
    pub closed_at: DateTime<Utc>,
    pub expected_cash: Money,
    pub counted_cash: Money,
    pub over_short: Money,
    pub sale_count: u32,
    pub gross_sales: Money,
    pub tax_total: Money,
    pub cash_sales: Money,
    pub card_sales: Money,
    pub charge_sales: Money,
    pub return_count: u32,
    pub return_total: Money,
    /// Signed cash payments on completed return transactions
    /// (negative for a cash refund). A cash refund leaves the
    /// drawer, so it nets against cash_sales in expected_cash.
    pub cash_returns: Money,
    /// Cash paid out of the till before close-out (payouts).
    pub total_payouts: Money,
    /// Petty cash taken in from the safe (in) / spent (out).
    pub total_petty_cash_in: Money,
    pub total_petty_cash_out: Money,
    /// Tomorrow float kept in the drawer at close-out.
    pub retained_float: Money,
    /// Cash to deposit at the bank: counted cash less the
    /// retained float.
    pub bank_deposit: Money,
}
