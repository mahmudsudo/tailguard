//! HTTP endpoint so agents can gate a swap on a verdict.
//!
//! GET /                -> the web app
//! GET /info            -> how this server is configured (for the web app)
//! GET /health          -> {"status":"ok"}
//! GET /check/{mint}    -> full report as JSON; add ?strict=true to get
//!                         HTTP 409 when the verdict is not GO.
//!                         Add ?amount=<usd> to price a sale of that size.
//! GET /wallet/{owner}  -> exposure summary for a wallet's SPL holdings.
//! GET /card/{mint}     -> shareable 1200x630 SVG summary of the verdict.
//! GET /share/{mint}    -> link-preview page (title and description) that opens the app.
//!
//! /check and /wallet are rate limited per client IP (see `ratelimit`).
//! GET /debug/client-ip -> only when enabled: how this host's proxies present client IPs.

use crate::ratelimit::{client_ip, limit_middleware, LimitState, Limiter, RateConfig};
use crate::{Tailguard, Verdict};
use axum::{
    extract::{ConnectInfo, Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    middleware::from_fn_with_state,
    response::{Html, IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;
use std::{net::SocketAddr, sync::Arc};

#[derive(Deserialize)]
struct CheckParams {
    #[serde(default)]
    strict: bool,
    /// Planned trade size in USD.
    amount: Option<f64>,
}

/// The page, `/info` and `/health` are never limited; `/check` and `/wallet`
/// (which spend upstream API quota) are, each with its own per-IP budget.
pub fn router(tg: Arc<Tailguard>, rates: &RateConfig) -> Router<()> {
    let limit = |per_min: u32| {
        from_fn_with_state(
            LimitState {
                limiter: Limiter::per_minute(per_min).map(Arc::new),
                trusted_proxy_hops: rates.trusted_proxy_hops,
            },
            limit_middleware,
        )
    };
    let checks = Router::new()
        .route("/check/:mint", get(check))
        .route("/card/:mint", get(card))
        .route("/share/:mint", get(share))
        .route_layer(limit(rates.check_per_min));
    let wallets = Router::new()
        .route("/wallet/:owner", get(wallet))
        .route_layer(limit(rates.wallet_per_min));
    let mut app = Router::new()
        .route("/", get(index))
        .route("/info", get(info))
        .route("/health", get(|| async { Json(json!({ "status": "ok" })) }))
        .merge(checks)
        .merge(wallets);
    if rates.debug_client_ip {
        app = app.route("/debug/client-ip", get(debug_client_ip));
    }
    app.with_state(tg)
}

/// Where to listen: `TAILGUARD_ADDR` if set, else hosting platforms' `PORT`
/// (on all interfaces, as they require), else local-only port 8080.
pub fn resolve_addr(addr: Option<&str>, port: Option<&str>) -> String {
    if let Some(a) = crate::non_blank(addr) {
        return a;
    }
    match crate::non_blank(port) {
        Some(p) => format!("0.0.0.0:{p}"),
        None => "127.0.0.1:8080".to_string(),
    }
}

/// Opt-in helper for picking `--trusted-proxy-hops` on a new host. It only
/// reflects the caller's own request back to them.
async fn debug_client_ip(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Json<serde_json::Value> {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let xff = header("x-forwarded-for");
    let mut by_hops = serde_json::Map::new();
    for hops in 0..=4usize {
        let ip = client_ip(peer.ip(), xff.as_deref(), hops);
        by_hops.insert(hops.to_string(), json!(ip.to_string()));
    }
    Json(json!({
        "peer": peer.ip().to_string(),
        "x_forwarded_for": xff,
        "true_client_ip": header("true-client-ip"),
        "cf_connecting_ip": header("cf-connecting-ip"),
        "resolved_by_hops": by_hops,
        "hint": "Find your public IP (search 'what is my IP'). Set TAILGUARD_TRUSTED_PROXY_HOPS to the lowest number above that shows it. If none match, leave it at 0. Turn this endpoint off afterwards."
    }))
}

async fn index() -> Html<&'static str> {
    Html(include_str!("../web/index.html"))
}

async fn info(State(tg): State<Arc<Tailguard>>) -> Json<crate::Info> {
    Json(tg.info())
}

async fn check(
    State(tg): State<Arc<Tailguard>>,
    Path(mint): Path<String>,
    Query(params): Query<CheckParams>,
) -> Response {
    match tg.check_with_trade(&mint, params.amount).await {
        Ok(report) => {
            let status = if params.strict && report.assessment.verdict != Verdict::Go {
                StatusCode::CONFLICT
            } else {
                StatusCode::OK
            };
            (status, Json(report)).into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": crate::redact_urls(&format!("{e:#}")) })),
        )
            .into_response(),
    }
}

fn bad_request(e: anyhow::Error) -> Response {
    (
        StatusCode::BAD_REQUEST,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        crate::redact_urls(&format!("{e:#}")),
    )
        .into_response()
}

async fn card(State(tg): State<Arc<Tailguard>>, Path(mint): Path<String>) -> Response {
    match tg.check(&mint).await {
        Ok(report) => (
            [
                (header::CONTENT_TYPE, "image/svg+xml"),
                (header::CACHE_CONTROL, "public, max-age=60"),
                // The card is plain shapes and text; allow nothing else if it is opened directly.
                (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'"),
            ],
            crate::card::svg(&report),
        )
            .into_response(),
        Err(e) => bad_request(e),
    }
}

/// `https://host` (or `http://` for local hosts) from the Host header, only
/// when it looks like a plain host name, otherwise empty (relative links).
fn origin_from(headers: &HeaderMap) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let plain = !host.is_empty()
        && host.len() <= 100
        && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'));
    if !plain {
        return String::new();
    }
    let local = host.starts_with("localhost") || host.starts_with("127.") || host.starts_with("0.0.0.0");
    let forwarded = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .filter(|p| matches!(*p, "http" | "https"));
    let scheme = forwarded.unwrap_or(if local { "http" } else { "https" });
    format!("{scheme}://{host}")
}

async fn share(
    State(tg): State<Arc<Tailguard>>,
    Path(mint): Path<String>,
    headers: HeaderMap,
) -> Response {
    match tg.check(&mint).await {
        Ok(report) => Html(crate::card::share_page(&report, &origin_from(&headers))).into_response(),
        Err(e) => bad_request(e),
    }
}

async fn wallet(State(tg): State<Arc<Tailguard>>, Path(owner): Path<String>) -> Response {
    match tg.wallet_exposure(&owner, 10).await {
        Ok(exposure) => Json(exposure).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": crate::redact_urls(&format!("{e:#}")) })),
        )
            .into_response(),
    }
}

/// Opens `url` in the default browser. Failures are ignored on purpose.
pub fn open_browser(url: &str) {
    use std::process::Command;
    let result = if cfg!(target_os = "windows") {
        Command::new("cmd").args(["/C", "start", "", url]).spawn()
    } else if cfg!(target_os = "macos") {
        Command::new("open").arg(url).spawn()
    } else {
        Command::new("xdg-open").arg(url).spawn()
    };
    let _ = result;
}

pub async fn serve(
    tg: Tailguard,
    addr: &str,
    open: bool,
    rates: RateConfig,
) -> anyhow::Result<()> {
    let debug_ip = rates.debug_client_ip;
    let demo = tg.demo;
    // Demo mode makes no upstream calls, so there is nothing to protect.
    let rates = if demo {
        RateConfig {
            check_per_min: 0,
            wallet_per_min: 0,
            ..rates
        }
    } else {
        rates
    };
    let listener = tokio::net::TcpListener::bind(addr).await.map_err(|e| {
        anyhow::anyhow!(
            "could not start on {addr}: {e}\nIf the port is busy, pick another: tailguard serve --addr 127.0.0.1:8081"
        )
    })?;
    let local = listener.local_addr()?;
    let host = if local.ip().is_unspecified() {
        "localhost".to_string()
    } else {
        local.ip().to_string()
    };
    let url = format!("http://{host}:{}", local.port());
    println!("Tailguard is running.");
    if demo {
        println!("DEMO MODE: showing invented example data, not real tokens.");
    }
    println!("  Open this in your browser:  {url}");
    if rates.check_per_min > 0 {
        println!(
            "  Rate limits per visitor: {} checks and {} wallet lookups a minute.",
            rates.check_per_min, rates.wallet_per_min
        );
    }
    if debug_ip {
        println!("  WARNING: /debug/client-ip is on. Turn it off once you have your hop count.");
    }
    println!("  Press Ctrl+C to stop.");
    if open {
        open_browser(&url);
    }
    axum::serve(
        listener,
        router(Arc::new(tg), &rates).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    fn no_limits() -> RateConfig {
        RateConfig {
            check_per_min: 0,
            wallet_per_min: 0,
            trusted_proxy_hops: 0,
            debug_client_ip: false,
        }
    }

    fn app() -> Router {
        let tg = Tailguard::new(
            "http://127.0.0.1:1".into(),
            None,
            crate::coingecko::Tier::Public,
        );
        router(Arc::new(tg), &no_limits())
    }

    fn demo_app() -> Router {
        let tg = Tailguard::new(
            "http://127.0.0.1:1".into(),
            None,
            crate::coingecko::Tier::Public,
        )
        .with_demo(true);
        router(Arc::new(tg), &no_limits())
    }

    async fn body_string(resp: Response) -> String {
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn index_serves_the_app() {
        let resp = app()
            .oneshot(Request::get("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(body_string(resp).await.contains("Tailguard"));
    }

    #[tokio::test]
    async fn info_reports_configuration() {
        let resp = demo_app()
            .oneshot(Request::get("/info").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
        assert_eq!(v["demo"], true);
        assert_eq!(v["has_coingecko_key"], false);
    }

    #[tokio::test]
    async fn demo_check_needs_no_network() {
        let uri = format!("/check/{}", crate::demo::RISKY);
        let resp = demo_app()
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
        assert_eq!(v["verdict"], "no_go");
        assert!(v["headline"].as_str().unwrap().len() > 10);
        assert!(v["reasons"][0]["help"].as_str().unwrap().len() > 10);
    }

    #[tokio::test]
    async fn demo_wallet_needs_no_network() {
        let uri = format!("/wallet/{}", crate::demo::WALLET);
        let resp = demo_app()
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn amount_prices_the_trade_and_rejects_nonsense() {
        let uri = format!("/check/{}?amount=2000", crate::demo::CAUTION);
        let resp = demo_app()
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
        assert_eq!(v["trade"]["trade_usd"], 2000.0);
        assert!(v["trade"]["slippage_pct"].as_f64().unwrap() > 3.0);
        assert!(v["exit_guide"]["max_trade_usd_1pct"].as_f64().unwrap() > 0.0);

        for bad in ["-5", "0", "abc", "NaN"] {
            let uri = format!("/check/{}?amount={bad}", crate::demo::CAUTION);
            let resp = demo_app()
                .oneshot(Request::get(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "amount={bad}");
        }
        // Without an amount there is no trade section.
        let uri = format!("/check/{}", crate::demo::CAUTION);
        let resp = demo_app().oneshot(Request::get(uri).body(Body::empty()).unwrap()).await.unwrap();
        let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
        assert!(v.get("trade").is_none());
    }

    #[tokio::test]
    async fn card_is_an_svg_with_a_locked_down_policy() {
        let uri = format!("/card/{}", crate::demo::SAFE);
        let resp = demo_app().oneshot(Request::get(uri).body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()["content-type"], "image/svg+xml");
        assert!(resp.headers()["content-security-policy"].to_str().unwrap().contains("default-src 'none'"));
        assert!(body_string(resp).await.starts_with("<svg"));
        let bad = demo_app().oneshot(Request::get("/card/nope").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn share_page_builds_absolute_links_from_the_host() {
        let uri = format!("/share/{}", crate::demo::RISKY);
        let req = Request::get(&uri).header("host", "tailguard.example").body(Body::empty()).unwrap();
        let page = body_string(demo_app().oneshot(req).await.unwrap()).await;
        assert!(page.contains("og:image\" content=\"https://tailguard.example/card/"), "{page}");
        // A hostile Host header is ignored rather than echoed.
        let req = Request::get(&uri).header("host", "evil.example\"><script>").body(Body::empty());
        if let Ok(req) = req {
            let page = body_string(demo_app().oneshot(req).await.unwrap()).await;
            assert!(!page.contains("evil.example") && !page.contains("<script>"));
        }
        let req = Request::get(&uri).header("host", "localhost:8080").body(Body::empty()).unwrap();
        let page = body_string(demo_app().oneshot(req).await.unwrap()).await;
        assert!(page.contains("http://localhost:8080/card/"));
    }

    #[tokio::test]
    async fn health_is_ok() {
        let resp = app()
            .oneshot(Request::get("/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn bad_wallet_is_400() {
        let resp = app()
            .oneshot(Request::get("/wallet/nope").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn bad_mint_is_400() {
        let resp = app()
            .oneshot(Request::get("/check/nope").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    fn limited_app(check: u32, wallet: u32, hops: usize) -> Router {
        let tg = Tailguard::new(
            "http://127.0.0.1:1".into(),
            None,
            crate::coingecko::Tier::Public,
        )
        .with_demo(true);
        router(
            Arc::new(tg),
            &RateConfig {
                check_per_min: check,
                wallet_per_min: wallet,
                trusted_proxy_hops: hops,
                debug_client_ip: false,
            },
        )
    }

    fn request(uri: &str, peer: &str, forwarded: Option<&str>) -> Request<Body> {
        let mut builder = Request::get(uri);
        if let Some(f) = forwarded {
            builder = builder.header("x-forwarded-for", f);
        }
        let mut req = builder.body(Body::empty()).unwrap();
        let addr: SocketAddr = format!("{peer}:5555").parse().unwrap();
        req.extensions_mut().insert(axum::extract::ConnectInfo(addr));
        req
    }

    async fn status(app: &Router, req: Request<Body>) -> StatusCode {
        app.clone().oneshot(req).await.unwrap().status()
    }

    #[tokio::test]
    async fn check_is_limited_per_ip_with_retry_after() {
        let app = limited_app(3, 3, 0);
        let uri = format!("/check/{}", crate::demo::SAFE);
        for _ in 0..3 {
            assert_eq!(status(&app, request(&uri, "9.9.9.9", None)).await, StatusCode::OK);
        }
        let resp = app
            .clone()
            .oneshot(request(&uri, "9.9.9.9", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(resp.headers().get("retry-after").is_some());
        let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
        assert!(v["error"].as_str().unwrap().contains("Too many requests"));
        assert!(v["retry_after_secs"].as_u64().unwrap() >= 1);
        // A different visitor is unaffected.
        assert_eq!(status(&app, request(&uri, "8.8.8.8", None)).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn wallet_has_its_own_stricter_budget() {
        let app = limited_app(50, 1, 0);
        let wallet = format!("/wallet/{}", crate::demo::WALLET);
        let check = format!("/check/{}", crate::demo::SAFE);
        assert_eq!(status(&app, request(&wallet, "9.9.9.9", None)).await, StatusCode::OK);
        assert_eq!(
            status(&app, request(&wallet, "9.9.9.9", None)).await,
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(status(&app, request(&check, "9.9.9.9", None)).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn page_info_and_health_are_never_limited() {
        let app = limited_app(1, 1, 0);
        for path in ["/", "/info", "/health"] {
            for _ in 0..5 {
                assert_eq!(status(&app, request(path, "9.9.9.9", None)).await, StatusCode::OK);
            }
        }
    }

    #[tokio::test]
    async fn forged_forwarded_for_cannot_dodge_the_limit() {
        // One trusted proxy (hops = 1) always appends the real client last.
        let app = limited_app(2, 2, 1);
        let uri = format!("/check/{}", crate::demo::SAFE);
        let forged = |n: u8| format!("10.0.0.{n}, 1.2.3.4");
        assert_eq!(status(&app, request(&uri, "172.16.0.1", Some(&forged(1)))).await, StatusCode::OK);
        assert_eq!(status(&app, request(&uri, "172.16.0.1", Some(&forged(2)))).await, StatusCode::OK);
        assert_eq!(
            status(&app, request(&uri, "172.16.0.1", Some(&forged(3)))).await,
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    #[tokio::test]
    async fn without_trusted_proxy_the_header_is_ignored() {
        let app = limited_app(1, 1, 0);
        let uri = format!("/check/{}", crate::demo::SAFE);
        assert_eq!(status(&app, request(&uri, "9.9.9.9", Some("1.1.1.1"))).await, StatusCode::OK);
        assert_eq!(
            status(&app, request(&uri, "9.9.9.9", Some("2.2.2.2"))).await,
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    fn debug_app() -> Router {
        let tg = Tailguard::new(
            "http://127.0.0.1:1".into(),
            None,
            crate::coingecko::Tier::Public,
        )
        .with_demo(true);
        router(
            Arc::new(tg),
            &RateConfig {
                debug_client_ip: true,
                ..no_limits()
            },
        )
    }

    #[tokio::test]
    async fn debug_endpoint_is_off_unless_enabled() {
        let app = limited_app(0, 0, 0);
        assert_eq!(
            status(&app, request("/debug/client-ip", "9.9.9.9", None)).await,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn debug_endpoint_shows_what_each_hop_count_resolves_to() {
        let resp = debug_app()
            .oneshot(request(
                "/debug/client-ip",
                "172.16.0.1",
                Some("6.6.6.6, 1.2.3.4, 10.9.9.9"),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
        assert_eq!(v["peer"], "172.16.0.1");
        assert_eq!(v["resolved_by_hops"]["0"], "172.16.0.1");
        assert_eq!(v["resolved_by_hops"]["1"], "10.9.9.9");
        assert_eq!(v["resolved_by_hops"]["2"], "1.2.3.4");
        assert_eq!(v["resolved_by_hops"]["3"], "6.6.6.6");
        assert_eq!(v["resolved_by_hops"]["4"], "172.16.0.1");
    }

    #[test]
    fn address_resolution_order() {
        assert_eq!(resolve_addr(Some("1.2.3.4:9"), Some("10000")), "1.2.3.4:9");
        assert_eq!(resolve_addr(None, Some("10000")), "0.0.0.0:10000");
        assert_eq!(resolve_addr(Some(" "), Some(" 10000 ")), "0.0.0.0:10000");
        assert_eq!(resolve_addr(None, None), "127.0.0.1:8080");
        assert_eq!(resolve_addr(Some(""), Some("")), "127.0.0.1:8080");
    }
}
