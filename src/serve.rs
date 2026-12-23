//! The dashboard on this computer. A program that hosts the same board for several people can build on these parts.
use crate::api::{Envelope, ProjectRef, Refusal, text};
use crate::board::{Board, Who};
use crate::{people, secrets};
use anyhow::{Context, Result};
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use std::sync::Arc;

pub const HTML: &str = "text/html; charset=utf-8";
pub const JS: &str = "text/javascript; charset=utf-8";
pub const CSS: &str = "text/css; charset=utf-8";
pub const INDEX: &str = include_str!("web/index.html");

pub struct App {
    pub board: Board,
    pub host: String,
    /// 0 means any free port.
    pub port: u16,
    /// The address people use, when a web server stands in front of this one.
    pub public_url: Option<String>,
    /// Set for the dashboard on this computer: the one project it shows.
    pub local: Option<ProjectRef>,
}
pub type Shared = State<Arc<App>>;

/// The dashboard for one project, for the person at this computer only.
pub fn dashboard(board: Board, project: ProjectRef, port: u16, ready: impl FnOnce(String)) -> Result<()> {
    let routes = routes().route("/", get(|| async { page(HTML, INDEX) })).route("/v1/home", post(home));
    run(App { board, host: "127.0.0.1".into(), port, public_url: None, local: Some(project) }, routes, ready)
}

/// What every board needs. The start page and `/v1/home` are left to the program that runs it.
pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/app.js", get(|| async { page(JS, include_str!("web/app.js")) }))
        .route("/style.css", get(|| async { page(CSS, include_str!("web/style.css")) }))
        .route("/healthz", get(|| async { "ok" }))
        .route("/v1/redeem", post(redeem))
        .route("/v1/signout", post(signout))
        .route("/v1/rpc", post(rpc))
}

#[tokio::main]
pub async fn run(mut app: App, routes: Router<Arc<App>>, ready: impl FnOnce(String)) -> Result<()> {
    let listener = tokio::net::TcpListener::bind((app.host.as_str(), app.port)).await.with_context(|| format!("cannot listen on {}:{}; is it already running?", app.host, app.port))?;
    app.port = listener.local_addr()?.port();
    let host = if app.host.contains(':') { format!("[{}]", app.host) } else { app.host.clone() };
    let url = format!("http://{host}:{}", app.port);
    let app = Arc::new(app);
    let routes = routes.layer(middleware::from_fn_with_state(app.clone(), guard)).with_state(app);
    ready(url);
    axum::serve(listener, routes).with_graceful_shutdown(async { drop(tokio::signal::ctrl_c().await) }).await?;
    Ok(())
}

pub fn page(kind: &'static str, body: impl Into<String>) -> Response {
    ([(header::CONTENT_TYPE, kind)], body.into()).into_response()
}

/// Checks that apply to every request, and safety headers on every answer.
async fn guard(State(app): Shared, req: Request, next: Next) -> Response {
    // Read the whole message first. If we answer earlier and close the line, the caller can lose the answer.
    let (parts, body) = req.into_parts();
    let headers = parts.headers.clone();
    let body = to_bytes(body, 2 * 1024 * 1024).await;
    let head = |name: HeaderName| headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("").to_lowercase();
    let host = head(header::HOST);
    // A private dashboard only answers to this computer's own names. Otherwise a web page could reach it through a DNS trick.
    let known = app.local.is_none() || ["127.0.0.1", "localhost", "[::1]"].iter().any(|h| host == format!("{h}:{}", app.port));
    let origin = head(header::ORIGIN);
    let same = origin.is_empty() || origin.split_once("://").is_some_and(|(_, o)| o == host) || app.public_url.as_deref().is_some_and(|u| u.eq_ignore_ascii_case(&origin));
    let mut res = match body {
        _ if !(known && same) => (StatusCode::FORBIDDEN, Json(json!({"error": "This request came from another website."}))).into_response(),
        Err(_) => (StatusCode::PAYLOAD_TOO_LARGE, Json(json!({"error": "This message is too large."}))).into_response(),
        Ok(b) => next.run(Request::from_parts(parts, Body::from(b))).await,
    };
    let h = res.headers_mut();
    for (k, v) in [
        ("content-security-policy", "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; form-action 'self'; base-uri 'none'; frame-ancestors 'none'"),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("referrer-policy", "no-referrer"),
        ("cache-control", "no-store"),
    ] {
        h.insert(HeaderName::from_static(k), HeaderValue::from_static(v));
    }
    if app.public_url.as_deref().is_some_and(|u| u.starts_with("https://")) {
        h.insert(header::STRICT_TRANSPORT_SECURITY, HeaderValue::from_static("max-age=31536000"));
    }
    res
}

pub struct Failure(pub StatusCode, pub String);
impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        match e.downcast::<Refusal>() {
            Ok(r) => Failure(StatusCode::BAD_REQUEST, r.0),
            Err(e) => {
                eprintln!("problem: {e:#}"); // details stay in the server's own log
                Failure(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong on the server.".into())
            }
        }
    }
}
impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}
pub type Answer = std::result::Result<Json<Value>, Failure>;

/// Browsers share cookies between ports, so two dashboards on one computer need different names.
fn cookie_name(app: &App) -> String {
    format!("board_{}", if app.local.is_some() { app.port } else { 0 })
}

fn token(app: &App, h: &HeaderMap) -> String {
    if let Some(t) = h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")) {
        return t.to_string();
    }
    let name = cookie_name(app) + "=";
    h.get(header::COOKIE).and_then(|v| v.to_str().ok()).into_iter().flat_map(|c| c.split(';')).find_map(|c| c.trim().strip_prefix(&name)).unwrap_or("").to_string()
}

pub fn who(app: &App, h: &HeaderMap) -> std::result::Result<Who, Failure> {
    let t = token(app, h);
    let found = if t.is_empty() { None } else { people::sign_in(&app.board, &t)? };
    found.ok_or_else(|| Failure(StatusCode::UNAUTHORIZED, "Please sign in with an invite link.".into()))
}

pub fn work<T>(f: impl FnOnce() -> T) -> T {
    tokio::task::block_in_place(f)
}

async fn redeem(State(app): Shared, Json(b): Json<Value>) -> std::result::Result<Response, Failure> {
    let mut r = work(|| people::redeem(&app.board, text(&b, "code"), &secrets::redact(text(&b, "name")), text(&b, "device")))?;
    if b["web"] != true {
        return Ok(Json(r).into_response());
    }
    // A browser never sees the token itself, so a script on the page could not steal it.
    let secret = r.as_object_mut().and_then(|o| o.remove("token")).unwrap_or_default();
    let secure = if app.public_url.as_deref().is_some_and(|u| u.starts_with("https://")) { "; Secure" } else { "" };
    let cookie = format!("{}={}; Path=/; HttpOnly; SameSite=Strict; Max-Age=7776000{secure}", cookie_name(&app), secret.as_str().unwrap_or(""));
    Ok(([(header::SET_COOKIE, cookie)], Json(r)).into_response())
}

async fn signout(State(app): Shared, h: HeaderMap) -> std::result::Result<Response, Failure> {
    work(|| people::sign_out(&app.board, &token(&app, &h)))?;
    Ok(([(header::SET_COOKIE, format!("{}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0", cookie_name(&app)))], Json(json!({}))).into_response())
}

async fn rpc(State(app): Shared, h: HeaderMap, Json(b): Json<Value>) -> Answer {
    work(|| {
        let who = who(&app, &h)?;
        let env: Envelope = serde_json::from_value(b).map_err(|_| Failure(StatusCode::BAD_REQUEST, "This message was not understood. The tool may need an update.".into()))?;
        Ok(Json(app.board.handle(&who, env)?))
    })
}

/// What the dashboard needs first: who you are and the project.
async fn home(State(app): Shared, h: HeaderMap) -> Answer {
    work(|| {
        let who = who(&app, &h)?;
        Ok(Json(json!({"you": {"id": who.member, "name": who.name, "role": who.role}, "projects": app.local.iter().collect::<Vec<_>>()})))
    })
}
