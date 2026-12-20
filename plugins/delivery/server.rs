//! 独立检查回复文本，不读文件或执行命令。
#[cfg(feature = "collaboration")]
#[path = "runtime/mod.rs"]
pub(crate) mod runtime;

use crate::api::{ApiResult, AppState, api_error};
use crate::plugins::{PluginHost, PluginRouter, PluginSpec};
use axum::{Json, extract::DefaultBodyLimit, http::StatusCode, routing::post};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

pub const SPEC: PluginSpec = PluginSpec {
    id: "delivery",
    depends_on: &[],
    install,
};

fn install(
    _: &Arc<AppState>,
    _: &mut PluginHost,
) -> Result<PluginRouter, Box<dyn std::error::Error>> {
    Ok(PluginRouter::new()
        .route("/api/delivery/check", post(check_text))
        .layer(DefaultBodyLimit::max(128 * 1024)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextCheck {
    text: String,
    check: dogo_harness::agent::OutputCheck,
}

async fn check_text(Json(input): Json<TextCheck>) -> ApiResult {
    let check = input.check;
    if check.review_revisions > 0 {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "独立审查需要启用 collaboration 并通过协作流程提交",
        ));
    }
    if check.max_revisions > 0 || !check.text_only() {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "回复检查仅支持纯文本规则，不能验证文件、执行命令或返工",
        ));
    }
    let (passed, report) = match check.evaluate(&input.text, None) {
        Ok(report) => (true, report),
        Err(report) => (false, report),
    };
    Ok(Json(json!({"passed":passed,"report":report})))
}
