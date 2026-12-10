//! Store-hardware diagnostics (post-v1.2.9 roadmap item #4).
//!
//! `POST /pos/hardware/diagnostics` — run the ESC/POS printer +
//! drawer, barcode-scanner, ZPL shelf-tag, and payment-provider
//! readiness checks from [`crate::hw::run_hardware_diagnostics`]
//! against this edge's own configured printer and provider.
//! Body: `{"scanner_samples": ["<raw scanner input>", ...]}`
//! (optional; defaults to no samples). The report is per-check
//! pass/fail — the checks that need a physical step (paper out,
//! drawer open, a printed UPC read, a tag printed) say so and
//! fail without real hardware attached, by design.
//!
//! Route registration lives in `http/mod.rs`.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::Deserialize;

use super::HandlerResult;
use crate::edge::Edge;
use crate::hw::HardwareDiagnosticsReport;

/// `{"scanner_samples": [...]}` — raw scanner inputs to resolve
/// against the real barcode tables (e.g. `"2*012345678905"`).
/// Empty means "printer + provider + label checks only".
#[derive(Debug, Default, Deserialize)]
pub struct HardwareDiagnosticsRequest {
    #[serde(default)]
    pub scanner_samples: Vec<String>,
}

pub(super) async fn run_hardware_diagnostics(
    State(edge): State<Arc<Edge>>,
    Json(body): Json<HardwareDiagnosticsRequest>,
) -> HandlerResult<HardwareDiagnosticsReport> {
    Ok(Json(edge.hardware_diagnostics(body.scanner_samples).await))
}
