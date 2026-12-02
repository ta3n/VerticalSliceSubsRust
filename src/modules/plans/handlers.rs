use axum::Json as JsonResponse;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;

use super::dto::{CreatePlanRequest, PlanList, PlanResponse};
use super::model::problems;
use super::store;
use crate::error::AppResult;
use crate::openapi::ProblemDocument;
use crate::shared::json::Json;
use crate::shared::path::PathText;
use crate::state::AppState;

#[utoipa::path(post, path = "/plans", tag = "Plans", request_body = CreatePlanRequest,
    responses((status = 201, body = PlanResponse, headers(("Location" = String))),
        (status = 400, body = ProblemDocument), (status = 409, body = ProblemDocument)))]
pub async fn create(
    State(state): State<AppState>,
    Json(request): Json<CreatePlanRequest>,
) -> AppResult<impl IntoResponse> {
    let plan = request.validate()?;
    let mut connection = state.db.acquire().await?;
    if !store::try_insert(&mut connection, &plan).await? {
        return Err(problems::duplicate(&plan.code).into());
    }
    let location = format!("/plans/{}", plan.code);
    Ok((
        StatusCode::CREATED,
        [(header::LOCATION, location)],
        JsonResponse(PlanResponse::from(&plan)),
    ))
}

#[utoipa::path(get, path = "/plans/{code}", tag = "Plans", params(("code" = String, Path)),
    responses((status = 200, body = PlanResponse), (status = 404, body = ProblemDocument)))]
pub async fn get_plan(
    State(state): State<AppState>,
    PathText(code): PathText,
) -> AppResult<JsonResponse<PlanResponse>> {
    let mut connection = state.db.acquire().await?;
    let plan = store::find_active(&mut connection, &code)
        .await?
        .ok_or_else(|| problems::not_found(&code))?;
    Ok(JsonResponse(PlanResponse::from(&plan)))
}

/// Active plans ordered by code.
#[utoipa::path(get, path = "/plans", tag = "Plans", responses((status = 200, body = PlanList)))]
pub async fn list(State(state): State<AppState>) -> AppResult<JsonResponse<PlanList>> {
    let mut connection = state.db.acquire().await?;
    let plans = store::list_active(&mut connection).await?;
    Ok(JsonResponse(PlanList {
        items: plans.iter().map(PlanResponse::from).collect(),
    }))
}
