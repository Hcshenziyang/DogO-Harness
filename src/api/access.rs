use super::api_error;
use axum::{
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::{env, error::Error, sync::Arc};
use tower_http::cors::CorsLayer;

pub(super) struct LocalAccess {
    hosts: Vec<HeaderValue>,
    origins: Vec<HeaderValue>,
}

impl LocalAccess {
    pub(super) fn new(port: u16) -> Result<Self, Box<dyn Error>> {
        let mut hosts = Vec::new();
        let mut origins = Vec::new();
        for host in ["127.0.0.1", "localhost"] {
            hosts.push(format!("{host}:{port}").parse()?);
            let origin = if port == 80 {
                hosts.push(host.parse()?);
                format!("http://{host}")
            } else {
                format!("http://{host}:{port}")
            };
            origins.push(origin.parse()?);
        }
        let configured = match env::var("DOGO_WEB_ORIGINS") {
            Ok(value) => value,
            Err(env::VarError::NotPresent) => "http://127.0.0.1:5173,http://localhost:5173".into(),
            Err(error) => return Err(error.into()),
        };
        for entry in configured.split(',').map(str::trim) {
            let invalid = || format!("DOGO_WEB_ORIGINS 需要完整的 HTTP(S) 来源，收到 {entry:?}");
            let url = reqwest::Url::parse(entry).map_err(|_| invalid())?;
            if !matches!(url.scheme(), "http" | "https")
                || url.host_str().is_none_or(|host| host.contains('*'))
                || !url.username().is_empty()
                || url.password().is_some()
                || url.path() != "/"
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(invalid().into());
            }
            origins.push(url.origin().ascii_serialization().parse()?);
        }
        Ok(Self { hosts, origins })
    }

    pub(super) fn cors(&self) -> CorsLayer {
        CorsLayer::new()
            .allow_origin(self.origins.clone())
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::PATCH,
                Method::DELETE,
            ])
            .allow_headers([header::CONTENT_TYPE])
    }
}

/// 在 CORS 和路由之前检查来源，简单跨域请求也必须在产生副作用前被拒绝。
pub(super) async fn check(
    State(access): State<Arc<LocalAccess>>,
    request: Request,
    next: Next,
) -> Response {
    let headers = request.headers();
    if !headers
        .get(header::HOST)
        .is_some_and(|host| access.hosts.contains(host))
    {
        return api_error(StatusCode::FORBIDDEN, "仅接受本机请求").into_response();
    }
    if headers
        .get(header::ORIGIN)
        .is_some_and(|origin| !access.origins.contains(origin))
    {
        return api_error(StatusCode::FORBIDDEN, "不允许的页面来源").into_response();
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'"),
    );
    response
}
