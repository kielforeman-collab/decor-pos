//! Promotional pricing handlers (Wave 4 #5).
//!
//! * `GET /pricing/promotions` — promotions for the org;
//!   `?include_inactive=true` also lists ended ones (the management
//!   screen derives active / upcoming / expired from the dates).
//! * `POST /pricing/promotions` + `POST /pricing/promotions/{id}` —
//!   create / update a promotion.
//! * `POST /pricing/promotions/{id}/end` — end it now
//!   (`active = false`); pricing stops applying it immediately.
//!
//! All four are `PricingManage`, like `/pricing/rules`.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use uuid::Uuid;

use super::spiffs::IncludeInactiveQuery;
use super::{HandlerResult, err_response};
use crate::edge::Edge;
use crate::promotions::{CreatePromotionRequest, UpdatePromotionRequest};
use rp_db::Promotion;

pub(super) async fn list_promotions(
    State(edge): State<Arc<Edge>>,
    Query(query): Query<IncludeInactiveQuery>,
) -> HandlerResult<Vec<Promotion>> {
    let include_inactive = query.include_inactive.unwrap_or(false);
    edge.list_promotions(include_inactive)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn create_promotion(
    State(edge): State<Arc<Edge>>,
    Json(req): Json<CreatePromotionRequest>,
) -> HandlerResult<Promotion> {
    edge.create_promotion(req)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn update_promotion(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdatePromotionRequest>,
) -> HandlerResult<Promotion> {
    edge.update_promotion(id, req)
        .await
        .map(Json)
        .map_err(err_response)
}

pub(super) async fn end_promotion(
    State(edge): State<Arc<Edge>>,
    Path(id): Path<Uuid>,
) -> HandlerResult<Promotion> {
    edge.end_promotion(id).await.map(Json).map_err(err_response)
}
