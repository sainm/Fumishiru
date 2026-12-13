//! エラー応答。`application/problem+json` に固定する。
//!
//! 画面が使うのは `code` と `trace_id` だけ（`07-UI.md`）。
//! `title` / `detail` は開発者とログのためのもの。

use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use contracts::{ErrorCode, FieldError, Problem};

use crate::trace::TraceId;

/// ハンドラが返す業務エラー。
#[derive(Debug)]
pub struct ApiError {
    code: ErrorCode,
    trace_id: String,
    detail: Option<String>,
    errors: Vec<FieldError>,
}

impl ApiError {
    pub fn new(code: ErrorCode, trace: &TraceId) -> Self {
        Self {
            code,
            trace_id: trace.as_str().to_owned(),
            detail: None,
            errors: Vec::new(),
        }
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn field_error(mut self, e: FieldError) -> Self {
        self.errors.push(e);
        self
    }

    pub fn code(&self) -> ErrorCode {
        self.code
    }

    pub fn from_app(error: app::AppError, trace: &TraceId) -> Self {
        let mut api_error = ApiError::new(error.code(), trace).detail(error.detail());
        if matches!(error.code(), ErrorCode::ValidationSchema) {
            api_error =
                api_error.field_error(FieldError::new("request", "INVALID", error.detail()));
        }
        api_error
    }
    pub(crate) fn into_problem(self) -> Problem {
        let mut p = Problem::new(self.code, self.trace_id);
        if let Some(d) = self.detail {
            p = p.with_detail(d);
        }
        if !self.errors.is_empty() {
            p = p.with_errors(self.errors);
        }

        p
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status =
            StatusCode::from_u16(self.code.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);

        (
            status,
            [(header::CONTENT_TYPE, Problem::CONTENT_TYPE)],
            axum::Json(self.into_problem()),
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_problem_content_type() {
        let e = ApiError::new(ErrorCode::NotFound, &TraceId("t".into()));
        let res = e.into_response();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert_eq!(res.headers()[header::CONTENT_TYPE], Problem::CONTENT_TYPE);
    }

    #[test]
    fn maps_status_from_code() {
        let e = ApiError::new(ErrorCode::ProviderTimeout, &TraceId("t".into()));
        assert_eq!(e.code().status(), 503);
    }
}
