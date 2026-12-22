//! Local browser entry point. The session cookie only contains an opaque ID.
//! All SQL, permissions, view state and database access stay in Rust.

mod api;
mod backup;
mod catalog;
mod security;
mod workspace;

use axum::{
    Form, Router,
    extract::{DefaultBodyLimit, FromRequest, Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use catalog::Selection;
use oxigindb::{Database, RELEASE, SqlBatch, Statement};
use serde::de::{self, Deserialize, Deserializer, MapAccess, Visitor};
use std::{
    collections::HashMap,
    env, fmt,
    net::Ipv4Addr,
    path::PathBuf,
    process::ExitCode,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::{net::TcpListener, sync::Semaphore};
use workspace::{Reply, Workspace};

const BODY_LIMIT: usize = 8 * 1024 * 1024;
const ROW_LIMIT: usize = 1_000;
const ROW_PROBE: usize = ROW_LIMIT + 1;
const MAX_SESSIONS: usize = 32;
const IDLE: Duration = Duration::from_secs(3600);
const BOOT_WINDOW: Duration = Duration::from_secs(60);
const HELP: &str = "OxiginWeb [--db PATH] [--port 7433] [--no-open] [--no-token-log]\n\
    --no-token-log  Hide role tokens. Optionally supply OXIGIN_ADMIN_TOKEN and OXIGIN_VIEWER_TOKEN.\n\
    OxiginWeb --generate-key   Print one new API key and exit.\n\
    Default database: Daten/Web.oxdb next to the executable. Use port 0 for an available port.";

// Read one extra row to distinguish a complete page from a truncated one.
// Only report an inexact total if we tightened the final SELECT's own LIMIT
// and execution actually reached that ceiling.
fn web_batch(sql: &str) -> Result<(SqlBatch, bool), String> {
    let mut batch = SqlBatch::parse(sql)?;
    let last = batch
        .statements()
        .iter()
        .rev()
        .find(|stmt| !matches!(stmt, Statement::Commit));
    let tightened =
        matches!(last, Some(Statement::Select(q)) if q.limit.is_none_or(|n| n > ROW_PROBE));
    batch.cap_select_rows(ROW_PROBE);
    Ok((batch, tightened))
}

fn secret() -> Result<String, String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("Cannot generate a session secret ({e})"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn matches_secret(expected: &str, value: &str) -> bool {
    bool::from(expected.as_bytes().ct_eq(value.as_bytes()))
}

struct Session {
    admin: bool,
    deadline: Instant,
    state: Mutex<Active>,
}

struct Active {
    db: Arc<Database>,
    name: String,
    csrf: String,
    workspace: Workspace,
}

struct Server {
    keys: api::Keys,
    db: Arc<Database>,
    catalog: catalog::Catalog,
    host: String,
    origin: String,
    cookie: String,
    admin: String,
    viewer: String,
    bootstrap: Mutex<Option<(Instant, String)>>,
    sessions: Mutex<Sessions>,
    attempts: Mutex<security::Attempts>,
    backups: backup::Status,
    slots: Arc<Semaphore>,
    transfer_slots: Arc<Semaphore>,
}

type App = Arc<Server>;
type Sessions = HashMap<String, (Instant, Arc<Session>)>;

impl Server {
    fn new(
        db: Database,
        path: &std::path::Path,
        port: u16,
        auto_login: Option<String>,
        tokens: security::Tokens,
    ) -> Result<App, String> {
        let host = if port == 80 {
            "127.0.0.1".into()
        } else {
            format!("127.0.0.1:{port}")
        };
        Ok(Arc::new(Self {
            keys: api::Keys::default(),
            db: Arc::new(db),
            catalog: catalog::Catalog::new(path),
            origin: format!("http://{host}"),
            host,
            cookie: format!("oxigin_{port}"),
            admin: tokens.admin,
            viewer: tokens.viewer,
            bootstrap: Mutex::new(auto_login.map(|s| (Instant::now(), s))),
            sessions: Mutex::new(HashMap::new()),
            attempts: Default::default(),
            backups: Default::default(),
            slots: Arc::new(Semaphore::new(8)),
            transfer_slots: Arc::new(Semaphore::new(2)),
        }))
    }

    fn cookie_id<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        let mut ids = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|line| line.to_str().ok())
            .flat_map(|line| line.split(';'))
            .filter_map(|s| s.trim().split_once('='))
            .filter_map(|(name, id)| (name == self.cookie).then_some(id));
        let id = ids.next()?;
        (ids.next().is_none() && id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
            .then_some(id)
    }

    fn lookup(&self, headers: &HeaderMap) -> Option<Arc<Session>> {
        let id = self.cookie_id(headers)?;
        let mut sessions = self.sessions.lock().ok()?;
        let now = Instant::now();
        sessions.retain(|_, (expiry, s)| *expiry > now && s.deadline > now);
        let (_, session) = sessions.get(id)?;
        Some(Arc::clone(session))
    }

    fn set_cookie(&self, id: &str) -> Response {
        let expiry = if id.is_empty() { "; Max-Age=0" } else { "" };
        let cookie = format!(
            "{}={id}; HttpOnly; SameSite=Strict; Path=/{expiry}",
            self.cookie
        );
        ([(header::SET_COOKIE, cookie)], Redirect::to("/")).into_response()
    }

    fn sign_in(&self, headers: &HeaderMap, admin: bool) -> Response {
        let (Ok(id), Ok(csrf)) = (secret(), secret()) else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        let Ok(mut sessions) = self.sessions.lock() else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        let now = Instant::now();
        sessions.retain(|_, (expiry, s)| *expiry > now && s.deadline > now);
        if let Some(old) = self.cookie_id(headers) {
            sessions.remove(old);
        }
        if sessions.len() >= MAX_SESSIONS {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                "All browser sessions are occupied. Sign out of an unused session.",
            )
                .into_response();
        }
        let mut workspace = Workspace::new();
        workspace.catalog(self.catalog.primary.clone(), Vec::new());
        let session = Arc::new(Session {
            admin,
            deadline: now + security::ABSOLUTE,
            state: Mutex::new(Active {
                db: self.db.clone(),
                name: self.catalog.primary.clone(),
                csrf,
                workspace,
            }),
        });
        sessions.insert(id.clone(), (now + IDLE, session));
        self.set_cookie(&id)
    }
}

// Bound field count and reject ambiguous duplicate names, including duplicate
// action and CSRF parameters. The byte limit alone permits millions of keys.
struct Fields(HashMap<String, String>);

impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Unique;
        impl<'de> Visitor<'de> for Unique {
            type Value = Fields;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a form with unique field names")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Fields, A::Error> {
                let mut fields = HashMap::new();
                while let Some((key, value)) = map.next_entry::<String, String>()? {
                    if fields.len() >= 512 || key.len() > 256 || fields.insert(key, value).is_some()
                    {
                        return Err(de::Error::custom("invalid form fields"));
                    }
                }
                Ok(Fields(fields))
            }
        }
        deserializer.deserialize_map(Unique)
    }
}

fn one<'a>(headers: &'a HeaderMap, key: &str) -> Option<&'a str> {
    let mut values = headers.get_all(key).iter();
    let first = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(first)
}

fn check_request(app: &Server, req: &Request) -> Result<(), StatusCode> {
    let headers = req.headers();
    let api = req.uri().path().starts_with("/api/v1/");
    if !api
        && req.uri().query().is_some()
        && (req.method() != Method::GET || req.uri().path() != "/")
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    if one(headers, "host") != Some(&app.host)
        || req
            .uri()
            .authority()
            .is_some_and(|a| a.as_str() != app.host)
        || (headers.contains_key("sec-fetch-site")
            && !matches!(one(headers, "sec-fetch-site"), Some("same-origin" | "none")))
        || ((!api && req.method() == Method::POST || headers.contains_key("origin"))
            && one(headers, "origin") != Some(&app.origin))
    {
        return Err(StatusCode::FORBIDDEN);
    }
    if req.method() == Method::POST {
        let expected = if api {
            "application/json"
        } else {
            "application/x-www-form-urlencoded"
        };
        let form = one(headers, "content-type")
            .and_then(|s| s.split(';').next())
            .is_some_and(|s| s.trim().eq_ignore_ascii_case(expected));
        if !form || headers.contains_key("content-encoding") {
            return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
        if one(headers, "content-length")
            .and_then(|s| s.parse::<u64>().ok())
            .is_some_and(|len| len > BODY_LIMIT as u64)
        {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
    } else if req.method() != Method::GET {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    Ok(())
}

async fn guard(State(app): State<App>, req: Request, next: Next) -> Response {
    let bootstrap = req.uri().path().starts_with("/bootstrap/");
    let mut response = match check_request(&app, &req) {
        Err(status) if req.uri().path().starts_with("/api/v1/") => api::error(
            status,
            status.canonical_reason().unwrap_or("Invalid request."),
        ),
        Err(status) => status.into_response(),
        Ok(()) => next.run(req).await,
    };
    for (name, value) in [
        ("cache-control", "no-store"),
        (
            "referrer-policy",
            if bootstrap {
                "no-referrer"
            } else {
                "same-origin"
            },
        ),
        ("x-frame-options", "DENY"),
        ("x-content-type-options", "nosniff"),
        ("cross-origin-resource-policy", "same-origin"),
        (
            "content-security-policy",
            "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
        ),
    ] {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    response
}

async fn bootstrap(
    State(app): State<App>,
    headers: HeaderMap,
    Path(code): Path<String>,
) -> Response {
    let accepted = app
        .bootstrap
        .lock()
        .ok()
        .and_then(|mut slot| {
            slot.take_if(|(at, expected)| {
                at.elapsed() < BOOT_WINDOW && matches_secret(expected, &code)
            })
        })
        .is_some();
    if accepted {
        app.sign_in(&headers, true)
    } else {
        Redirect::to("/").into_response()
    }
}

async fn form(req: Request) -> Result<HashMap<String, String>, StatusCode> {
    let Form(Fields(fields)) = tokio::time::timeout(
        Duration::from_secs(20),
        Form::<Fields>::from_request(req, &()),
    )
    .await
    .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
    .map_err(|err| err.status())?;
    Ok(fields)
}

async fn login(
    State(app): State<App>,
    headers: HeaderMap,
    req: Request,
) -> Result<Response, StatusCode> {
    let fields = form(req).await?;
    let token = fields.get("token").map_or("", |s| s.trim());
    let result = app
        .attempts
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .check(&app.admin, &app.viewer, token, Instant::now());
    match result {
        Ok(Some(admin)) => Ok(app.sign_in(&headers, admin)),
        Ok(None) => Ok((
            StatusCode::UNAUTHORIZED,
            Html(workspace::login(
                "Invalid token. Check the current server credentials.",
            )),
        )
            .into_response()),
        Err(seconds) => Ok((
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, seconds.to_string())],
            Html(workspace::login(&format!(
                "Too many attempts. Try again in {seconds} seconds."
            ))),
        )
            .into_response()),
    }
}

async fn page(
    State(app): State<App>,
    headers: HeaderMap,
    Query(Fields(fields)): Query<Fields>,
) -> Response {
    if fields
        .keys()
        .any(|key| !matches!(key.as_str(), "page" | "flow"))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(session) = app.lookup(&headers) else {
        return Html(workspace::login("")).into_response();
    };
    handle(app, session, fields, false).await
}

async fn action(
    State(app): State<App>,
    headers: HeaderMap,
    req: Request,
) -> Result<Response, StatusCode> {
    let Some(session) = app.lookup(&headers) else {
        return Ok((
            StatusCode::UNAUTHORIZED,
            Html(workspace::login("Session expired. Sign in again.")),
        )
            .into_response());
    };
    let fields = form(req).await?;
    Ok(handle(app, session, fields, true).await)
}

impl Active {
    fn change(&mut self, app: &Server, name: &str, selection: Selection) -> Result<(), String> {
        let next = secret()?;
        let db = if selection == Selection::Open && name == app.catalog.primary {
            app.db.clone()
        } else {
            app.catalog.select(name, selection)?
        };
        self.db = db;
        self.name = name.into();
        // A form from another tab must never be applied to this database.
        self.csrf = next;
        let generation = (name != app.catalog.primary).then(|| app.catalog.generation(name));
        self.workspace
            .reset_for_database(name, selection != Selection::Open, generation);
        Ok(())
    }
}

async fn handle(
    app: App,
    session: Arc<Session>,
    fields: HashMap<String, String>,
    post: bool,
) -> Response {
    let Ok(slot) = app.slots.clone().try_acquire_owned() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "All query workers are busy. Try again shortly.",
        )
            .into_response();
    };
    let result = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        let mut state = session.state.lock().ok()?;
        if post
            && !fields
                .get("csrf")
                .is_some_and(|s| matches_secret(&state.csrf, s))
        {
            return Some(Err((
                StatusCode::FORBIDDEN,
                "This page is out of date. Reload the workspace to continue.",
            )
                .into_response()));
        }
        let Some(count) = app.touch(&session) else {
            return Some(Err((
                StatusCode::UNAUTHORIZED,
                Html(workspace::login("Session expired. Sign in again.")),
            )
                .into_response()));
        };
        if post {
            match fields.get("action").map(String::as_str) {
                Some("end_others") => {
                    if !session.admin || fields.get("confirm").map(String::as_str) != Some("end") {
                        return Some(Err(StatusCode::FORBIDDEN.into_response()));
                    }
                    let mut sessions = app.sessions.lock().ok()?;
                    if !sessions.values().any(|(_, s)| Arc::ptr_eq(s, &session)) {
                        return Some(Err(StatusCode::UNAUTHORIZED.into_response()));
                    }
                    sessions.retain(|_, (_, s)| Arc::ptr_eq(s, &session));
                    state.workspace.managed("end_others", Ok(None));
                    return Some(Ok(Reply::Redirect));
                }
                Some("create_table") if !session.admin => {
                    return Some(Err(StatusCode::FORBIDDEN.into_response()));
                }
                Some("migration_preview" | "migration_apply" | "migration_reset") => {
                    if !session.admin {
                        return Some(Err(StatusCode::FORBIDDEN.into_response()));
                    }
                    state.workspace.migration_request(&app, &fields);
                    return Some(Ok(Reply::Redirect));
                }
                Some("logout") => {
                    app.sessions
                        .lock()
                        .ok()?
                        .retain(|_, (_, s)| !Arc::ptr_eq(s, &session));
                    return Some(Err(app.set_cookie("")));
                }
                Some(
                    action @ ("api_issue" | "api_revoke" | "database_trash" | "database_restore"),
                ) => {
                    if !session.admin {
                        return Some(Err(StatusCode::FORBIDDEN.into_response()));
                    }
                    let field = |key: &str| fields.get(key).map_or("", String::as_str);
                    let name = field("database");
                    let result = match action {
                        "api_issue" => app
                            .keys
                            .issue(&state.name, &state.db, field("scope"), field("ttl"))
                            .map(Some),
                        "api_revoke" => app.keys.revoke(&state.db, field("key_id")).map(|()| None),
                        "database_trash" if name.is_empty() || name != field("confirm") => {
                            Err("Type the exact database name to confirm deletion.".into())
                        }
                        _ => app
                            .catalog
                            .recycle(name, action == "database_restore")
                            .map(|()| None),
                    };
                    if action == "database_trash" && result.is_ok() {
                        state.workspace.forget_database(name);
                    }
                    state.workspace.managed(action, result);
                    return Some(Ok(Reply::Redirect));
                }
                Some(action)
                    if matches!(action, "database_create" | "database_open")
                        || action.starts_with("database_open:") =>
                {
                    if !session.admin {
                        return Some(Err(StatusCode::FORBIDDEN.into_response()));
                    }
                    if let Err(e) = state.workspace.before_switch(&fields) {
                        state.workspace.report_error(e);
                        return Some(Ok(Reply::Redirect));
                    }
                    let (action, name) = action
                        .split_once(':')
                        .unwrap_or((action, fields.get("database").map_or("", String::as_str)));
                    let selection = match (action, fields.get("storage").map(String::as_str)) {
                        ("database_open", _) => Selection::Open,
                        (_, Some("paged")) => {
                            let cache = fields
                                .get("cache")
                                .map_or(Some(catalog::PAGED_CACHE_MIB), |v| v.parse().ok());
                            let Some(mib @ (4 | 8 | 16 | 32 | 64)) = cache else {
                                state.workspace.report_error(
                                    "Choose a page cache of 4, 8, 16, 32 or 64 MiB.".into(),
                                );
                                return Some(Ok(Reply::Redirect));
                            };
                            Selection::CreatePaged(mib)
                        }
                        // Pre-existing forms did not send a storage choice.
                        (_, None | Some("classic")) => Selection::CreateClassic,
                        _ => {
                            state
                                .workspace
                                .report_error("Choose Paged or Classic v1 storage.".into());
                            return Some(Ok(Reply::Redirect));
                        }
                    };
                    if let Err(e) = state.change(&app, name, selection) {
                        state.workspace.report_error(e);
                    }
                    return Some(Ok(Reply::Redirect));
                }
                _ => {}
            }
        } else {
            let mut list = vec![app.catalog.primary.clone()];
            if session.admin {
                match app.catalog.names() {
                    Ok(names) => list.extend(names),
                    Err(e) => state.workspace.report_error(e),
                }
            }
            let name = state.name.clone();
            state.workspace.catalog(name, list);
            state.workspace.security(
                count,
                session
                    .deadline
                    .saturating_duration_since(Instant::now())
                    .as_secs()
                    .div_ceil(60),
                &app.backups,
            );
            if session.admin {
                let keys = app.keys.list(&state.db);
                state
                    .workspace
                    .access(&app.origin, keys, app.catalog.trashed());
            }
        }
        let Active {
            db,
            workspace,
            csrf,
            ..
        } = &mut *state;
        Some(Ok(workspace.handle(db, session.admin, csrf, &fields, post)))
    })
    .await;
    match result {
        Ok(Some(Err(response))) => response,
        Ok(Some(Ok(Reply::Html(page)))) => Html(page).into_response(),
        Ok(Some(Ok(Reply::Redirect))) => Redirect::to("/").into_response(),
        Ok(Some(Ok(Reply::Csv(data)))) => (
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"OxiginDB.csv\"",
                ),
            ],
            data,
        )
            .into_response(),
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Workspace unavailable. Check changes before retrying.",
        )
            .into_response(),
    }
}

fn router(app: App) -> Router {
    Router::new()
        .route("/", get(page).post(action))
        .route("/api/v1/{*path}", get(api::handle).post(api::handle))
        .route("/login", post(login).layer(DefaultBodyLimit::max(4096)))
        .route("/bootstrap/{code}", get(bootstrap))
        .route(
            "/style.css",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    workspace::CSS,
                )
            }),
        )
        .route(
            "/ui.js",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    workspace::JS,
                )
            }),
        )
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}

async fn run() -> Result<(), String> {
    let mut path = None;
    let mut port = 7433;
    let mut open = true;
    let mut hidden = false;
    let mut args = env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                println!("OxiginDB Web {RELEASE}\n{HELP}");
                return Ok(());
            }
            Some("--version" | "-V") => {
                println!("OxiginDB Web {RELEASE}");
                return Ok(());
            }
            Some("--generate-key") => {
                println!("{}", secret()?);
                return Ok(());
            }
            Some("--no-open") => open = false,
            Some("--no-token-log") => hidden = true,
            Some("--db") => path = Some(PathBuf::from(args.next().ok_or(HELP)?)),
            Some("--port") => {
                port = args
                    .next()
                    .and_then(|s| s.to_str()?.parse().ok())
                    .ok_or(HELP)?
            }
            _ => return Err(HELP.into()),
        }
    }
    let tokens = security::Tokens::load(hidden)?;
    let backups = backup::Schedule::from_env()?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|e| format!("Cannot listen on 127.0.0.1:{port} ({e}). Choose another --port."))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let default = path.is_none();
    let path = match path {
        Some(path) => path,
        None => {
            let exe = env::current_exe().map_err(|e| e.to_string())?;
            let dir = exe
                .parent()
                .ok_or("Cannot locate executable directory.")?
                .join("Daten");
            std::fs::create_dir_all(&dir)
                .map_err(|e| format!("Cannot create {} ({e})", dir.display()))?;
            dir.join("Web.oxdb")
        }
    };
    let db = if default && !path.try_exists().map_err(|e| e.to_string())? {
        let db = Database::create(&path)?;
        workspace::seed(&db)?;
        db
    } else if default {
        Database::open_existing(&path)?
    } else {
        Database::open(&path)?
    };
    let bootstrap = open.then(secret).transpose()?;
    let app = Server::new(db, &path, port, bootstrap.clone(), tokens)?;
    app.keys
        .startup(&app.catalog.primary, &app.db, [&app.admin, &app.viewer])?;
    Server::cleanup(&app);
    if let Some(schedule) = backups {
        schedule.start(&app);
    }
    println!(
        "OxiginDB Web {RELEASE}\nWorkspace       {}/\nDatabase        {}\nStorage         {}\n",
        app.origin,
        path.display(),
        catalog::storage_label(&app.db),
    );
    if hidden {
        println!(
            "Role tokens hidden. Use your configured credentials or the automatic browser session."
        );
    } else {
        println!(
            "Keep these tokens private. They change after restart.\nAdmin token:  {}\nViewer token: {}",
            app.admin, app.viewer
        );
    }
    println!("\nPress Ctrl+C to stop the server.");
    if let Some(code) = bootstrap {
        let url = format!("{}/bootstrap/{code}", app.origin);
        tokio::task::spawn_blocking(move || {
            if webbrowser::open(&url).is_err() {
                eprintln!("Open the address above and enter your token.");
            }
        });
    }
    axum::serve(listener, router(app))
        .await
        .map_err(|e| e.to_string())
}

#[tokio::main]
async fn main() -> ExitCode {
    #[cfg(all(feature = "updates", windows, target_arch = "x86_64", not(test)))]
    oxigindb::updates::start();
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("OxiginWeb: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
    };

    async fn start() -> App {
        start_with_path(std::path::Path::new("memory.oxdb")).await
    }

    async fn start_with_path(path: &std::path::Path) -> App {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let app = Server::new(
            Database::memory(),
            path,
            listener.local_addr().unwrap().port(),
            Some("once".into()),
            security::Tokens::new(None, None).unwrap(),
        )
        .unwrap();
        let routes = router(app.clone());
        tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        app
    }

    async fn send(app: &Server, path: &str, cookie: &str, body: Option<&str>) -> String {
        let mut socket = TcpStream::connect(&app.host).await.unwrap();
        let method = if body.is_some() { "POST" } else { "GET" };
        let data = body.unwrap_or_default();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nCookie: {cookie}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",
            app.host,
            app.origin,
            data.len()
        );
        socket.write_all(request.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        socket.read_to_end(&mut raw).await.unwrap();
        String::from_utf8_lossy(&raw).into_owned()
    }

    fn cookie(raw: &str) -> &str {
        assert!(raw.starts_with("HTTP/1.1 303"));
        assert!(raw.contains("HttpOnly; SameSite=Strict; Path=/"));
        raw.lines()
            .find_map(|s| s.strip_prefix("set-cookie: "))
            .unwrap()
            .split(';')
            .next()
            .unwrap()
    }

    fn session(app: &Server, cookie: &str) -> Arc<Session> {
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, cookie.parse().unwrap());
        app.lookup(&headers).unwrap()
    }

    async fn api_http(
        app: &Server,
        path: &str,
        key: &str,
        body: Option<&str>,
        extra: &str,
    ) -> (u16, serde_json::Value) {
        let mut socket = TcpStream::connect(&app.host).await.unwrap();
        let method = if body.is_some() { "POST" } else { "GET" };
        let data = body.unwrap_or_default();
        let req = format!(
            "{method} /api/v1/{path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {key}\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",
            app.host,
            data.len()
        );
        socket.write_all(req.as_bytes()).await.unwrap();
        let mut raw = String::new();
        socket.read_to_string(&mut raw).await.unwrap();
        let (headers, reply) = raw.split_once("\r\n\r\n").unwrap();
        assert!(headers.contains("cache-control: no-store"));
        assert!(!headers.contains("access-control-allow-origin"));
        (
            headers.split_whitespace().nth(1).unwrap().parse().unwrap(),
            serde_json::from_str(reply).unwrap(),
        )
    }

    #[tokio::test]
    async fn paged_snapshot_and_nonwaiting_write_respect_key_scopes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shared.oxdb");
        let db = Arc::new(Database::create_paged(&path, 1 << 20).unwrap());
        db.execute("CREATE TABLE t(id INT PRIMARY KEY);INSERT INTO t VALUES(1),(2)")
            .unwrap();
        let app = start_with_path(&path).await;
        let reader = app.keys.issue("shared", &db, "read", "1").unwrap();
        let writer = app.keys.issue("shared", &db, "write", "1").unwrap();
        let insert = Some(r#"{"sql":"INSERT INTO t VALUES (3)","nowait":true}"#);
        assert_eq!(api_http(&app, "execute", &reader, insert, "").await.0, 403);
        assert_eq!(
            api_http(&app, "execute", &writer, insert, "").await.1["affected"],
            1
        );
        assert_eq!(api_http(&app, "execute", &writer, insert, "").await.0, 422);
        let all = Some(
            r#"{"queries":[{"sql":"SELECT COUNT(*) FROM t"},{"sql":"SELECT * FROM t ORDER BY id","limit":1}]}"#,
        );
        let (status, response) = api_http(&app, "snapshot", &reader, all, "").await;
        assert_eq!(status, 200, "{response}");
        let results = &response["results"];
        assert_eq!(results[0]["rows"], serde_json::json!([[3]]));
        assert_eq!(results[1]["rows"], serde_json::json!([[1]]));
        assert_eq!(results[1]["truncated"], true);
        for bad in [
            r#"{"queries":[]}"#,
            r#"{"queries":[{"sql":"SELECT * FROM t"},{"sql":"DELETE FROM t"}]}"#,
            r#"{"queries":[{"sql":"SELECT * FROM t","limit":1001}]}"#,
        ] {
            assert_eq!(
                api_http(&app, "snapshot", &writer, Some(bad), "").await.0,
                422
            );
        }
        let huge = serde_json::json!({"queries":vec![serde_json::json!({"sql":"SHOW TABLES"});17]})
            .to_string();
        assert_eq!(
            api_http(&app, "snapshot", &reader, Some(&huge), "").await.0,
            422
        );
        assert_eq!(db.schema().unwrap().tables[0].rows, 3);
    }

    #[tokio::test]
    async fn rest_scopes_apply_to_the_entire_batch_and_vectors() {
        let app = start().await;
        let reader = app.keys.issue("memory", &app.db, "read", "24").unwrap();
        let writer = app.keys.issue("memory", &app.db, "write", "24").unwrap();
        for bad in ["", &app.admin, &app.viewer, &secret().unwrap()] {
            assert_eq!(api_http(&app, "schema", bad, None, "").await.0, 401);
        }
        assert_eq!(
            api_http(
                &app,
                "schema",
                &reader,
                None,
                "Origin: https://other.example\r\n"
            )
            .await
            .0,
            403
        );
        assert_eq!(
            api_http(
                &app,
                "status",
                &reader,
                None,
                &format!("Authorization: Bearer {writer}\r\n")
            )
            .await
            .0,
            401
        );
        let create = Some(r#"{"sql":"CREATE TABLE t(id INT); INSERT INTO t VALUES(1),(2)"}"#);
        assert_eq!(api_http(&app, "execute", &reader, create, "").await.0, 403);
        assert_eq!(
            api_http(&app, "execute", &writer, create, "").await.1["affected"],
            2
        );
        let mixed = Some(r#"{"sql":"SELECT * FROM t; DELETE FROM t"}"#);
        assert_eq!(api_http(&app, "query", &reader, mixed, "").await.0, 422);
        let query = Some(r#"{"sql":"SELECT id FROM t ORDER BY id","limit":1}"#);
        let response = api_http(&app, "query", &reader, query, "").await.1;
        assert_eq!(response["total"], 2);
        assert_eq!(response["truncated"], true);
        assert_eq!(response["rows"], serde_json::json!([[1]]));
        let upload = Some(
            r#"{"collection":"guide","id":"p1","embedding":[1,0],"text":"Hello","metadata":{"source":"book"}}"#,
        );
        assert_eq!(
            api_http(&app, "vectors/upsert", &reader, upload, "")
                .await
                .0,
            403
        );
        assert_eq!(
            api_http(&app, "vectors/upsert", &writer, upload, "")
                .await
                .1["stored"],
            true
        );
        let search = Some(r#"{"collection":"guide","embedding":[1,0],"k":1}"#);
        assert_eq!(
            api_http(&app, "vectors/search", &reader, search, "")
                .await
                .1["hits"][0]["metadata"]["source"],
            "book"
        );
        let delete = Some(r#"{"collection":"guide","id":"p1"}"#);
        assert_eq!(
            api_http(&app, "vectors/delete", &reader, delete, "")
                .await
                .0,
            403
        );
        assert_eq!(
            api_http(&app, "vectors/delete", &writer, delete, "")
                .await
                .1["deleted"],
            true
        );
    }

    #[tokio::test]
    async fn rest_reports_when_the_sql_row_ceiling_makes_total_a_lower_bound() {
        let app = start().await;
        let reader = app.keys.issue("memory", &app.db, "read", "168").unwrap();
        let rows = (0..1005)
            .map(|id| format!("({id})"))
            .collect::<Vec<_>>()
            .join(",");
        app.db
            .execute(&format!(
                "CREATE TABLE t(id INT); INSERT INTO t VALUES {rows}"
            ))
            .unwrap();
        for (limit, total, capped) in [
            ("", 1001, true),
            (" LIMIT 1004", 1001, true),
            (" LIMIT 1001", 1001, false),
            (" LIMIT 1000", 1000, false),
            (" LIMIT 10 OFFSET 1000", 5, false),
        ] {
            let query =
                format!(r#"{{"sql":"SELECT id FROM t; SELECT id FROM t{limit}","limit":1000}}"#);
            let (code, response) = api_http(&app, "query", &reader, Some(&query), "").await;
            assert_eq!(code, 200);
            assert_eq!(response["total"], total);
            assert_eq!(response["total_capped"], capped);
            assert_eq!(response["truncated"], total > 1000);
            assert_eq!(response["rows"].as_array().unwrap().len(), total.min(1000));
        }
        let count = r#"{"sql":"SELECT COUNT(*) FROM t"}"#;
        let (_, response) = api_http(&app, "query", &reader, Some(count), "").await;
        assert_eq!(response["rows"], serde_json::json!([[1005]]));
        assert_eq!(response["total_capped"], false);
    }

    #[tokio::test]
    async fn admin_can_issue_once_revoke_and_restore_only_closed_databases() {
        let dir = tempfile::tempdir().unwrap();
        let app = start_with_path(&dir.path().join("Main.oxdb")).await;
        let login = send(&app, "/bootstrap/once", "", None).await;
        let a = cookie(&login);
        let post = |action: &str| {
            format!(
                "csrf={}&action={action}",
                session(&app, a).state.lock().unwrap().csrf
            )
        };
        send(&app, "/", a, Some(&post("database_create&database=Test"))).await;
        assert!(!session(&app, a).state.lock().unwrap().db.is_paged());
        send(&app, "/", a, Some(&post("api_issue&scope=read"))).await;
        let page = send(&app, "/", a, None).await;
        let key = page
            .split_once("data-new-key>")
            .unwrap()
            .1
            .split('<')
            .next()
            .unwrap();
        assert_eq!(key.len(), 64);
        assert!(!send(&app, "/", a, None).await.contains(key));
        let id = app
            .keys
            .list(&session(&app, a).state.lock().unwrap().db)
            .unwrap()
            .pop()
            .unwrap()
            .id;
        send(&app, "/", a, Some(&post("database_open&database=Main"))).await;
        assert_eq!(
            api_http(&app, "status", key, None, "").await.1["database"],
            "Test"
        );
        let revoke = format!("api_revoke&key_id={id}");
        send(&app, "/", a, Some(&post(&revoke))).await;
        let trash = "database_trash&database=Test&confirm=Test";
        send(&app, "/", a, Some(&post(trash))).await;
        assert!(app.catalog.trashed().unwrap().is_empty());
        send(&app, "/", a, Some(&post("database_open&database=Test"))).await;
        send(&app, "/", a, Some(&post(&revoke))).await;
        assert_eq!(api_http(&app, "status", key, None, "").await.0, 401);
        send(&app, "/", a, Some(&post("database_open&database=Main"))).await;
        send(
            &app,
            "/",
            a,
            Some(&post("database_trash&database=Test&confirm=other")),
        )
        .await;
        assert!(app.catalog.trashed().unwrap().is_empty());
        send(&app, "/", a, Some(&post(trash))).await;
        assert_eq!(app.catalog.trashed().unwrap(), ["Test"]);
        send(&app, "/", a, Some(&post("database_restore&database=Test"))).await;
        assert_eq!(app.catalog.names().unwrap(), ["Test"]);
    }

    #[tokio::test]
    async fn migration_requires_a_reviewed_server_plan_and_explicit_approval() {
        // Use a child test process so fixture settings never change the parent
        // or other tests. No inherited source is contacted.
        const FIXTURE: &str = r#"{"version":1,"tables":[{"name":"people","columns":[{"name":"id","ty":"Int","nullable":false,"primary":true},{"name":"<tag>","ty":"Text","nullable":true,"primary":false}],"indexes":[["by_tag","<tag>",false]]}]}
{"table":"people","rows":[[{"Int":1},{"Text":"fixture data"}],[{"Int":2},"Null"]]}
{"end":true,"counts":[2]}"#;
        const CHILD: &str = "OXIGIN_WEB_MIGRATION_TEST";
        if env::var(CHILD).as_deref() != Ok("isolated") {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("test-only.jsonl"), FIXTURE).unwrap();
            let output = std::process::Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tests::migration_requires_a_reviewed_server_plan_and_explicit_approval",
                    "--nocapture",
                ])
                .current_dir(dir.path())
                .env(CHILD, "isolated")
                .env("OXIGIN_IMPORT_BUNDLE", "test-only.jsonl")
                .env_remove("OXIGIN_MIGRATE_MYSQL_URL")
                .env_remove("OXIGIN_MIGRATE_POSTGRES_URL")
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{output:?}"
            );
            return;
        }
        assert_eq!(env::var("OXIGIN_IMPORT_BUNDLE").unwrap(), "test-only.jsonl");
        assert_eq!(std::fs::read_to_string("test-only.jsonl").unwrap(), FIXTURE);
        let dir = tempfile::tempdir().unwrap();
        let app = start_with_path(&dir.path().join("Main.oxdb")).await;
        let boot = send(&app, "/bootstrap/once", "", None).await;
        let a = cookie(&boot);
        let csrf = session(&app, a).state.lock().unwrap().csrf.clone();
        let post = |action: &str| format!("csrf={csrf}&action={action}");
        let page = send(&app, "/?page=databases&flow=migrate", a, None).await;
        assert!(page.contains("Preview migration") && !page.contains("test-only.jsonl"));
        let preview = "migration_preview&source=bundle&database=People";
        assert!(
            send(&app, "/", a, Some(preview))
                .await
                .starts_with("HTTP/1.1 403")
        );
        send(&app, "/", a, Some(&post(&format!("{preview}&path=other")))).await;
        assert!(
            send(&app, "/", a, None)
                .await
                .contains("Unexpected migration fields")
        );
        send(&app, "/", a, Some(&post(preview))).await;
        async fn until(app: &Server, a: &str, needle: &str) -> String {
            tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    let page = send(app, "/", a, None).await;
                    if page.contains(needle) {
                        return page;
                    }
                    assert!(!page.contains("role=\"alert\""), "{page}");
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap()
        }
        let review = until(&app, a, "Approve and import").await;
        assert!(review.contains("Create people") && review.contains("&lt;tag&gt;"));
        assert!(!review.contains("<tag>") && !review.contains("fixture data"));
        let ticket = review
            .split_once(r#"name="ticket" value=""#)
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap();
        let approve = format!("migration_apply&ticket={ticket}&approve=copy");
        for bad in [
            "migration_apply&ticket=old&approve=copy".into(),
            format!("migration_apply&ticket={ticket}"),
            format!("{approve}&database=Main"),
        ] {
            send(&app, "/", a, Some(&post(&bad))).await;
            assert!(
                send(&app, "/", a, None)
                    .await
                    .contains("Approve and import")
            );
            assert!(app.catalog.names().unwrap().is_empty());
        }
        // A replaced source schema invalidates the plan even with the right token.
        std::fs::write("test-only.jsonl", FIXTURE.replace("people", "other")).unwrap();
        send(&app, "/", a, Some(&post(&approve))).await;
        until(&app, a, "changed. Review").await;
        assert!(app.catalog.names().unwrap().is_empty());
        std::fs::write("test-only.jsonl", FIXTURE).unwrap();
        send(&app, "/", a, Some(&post(preview))).await;
        let review = until(&app, a, "Approve and import").await;
        let second = review
            .split_once(r#"name="ticket" value=""#)
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap();
        assert_ne!(ticket, second);
        let apply = post(&format!("migration_apply&ticket={second}&approve=copy"));
        send(&app, "/", a, Some(&apply)).await;
        let result = until(&app, a, "Verified and saved People").await;
        assert!(result.contains("2 rows"));
        assert_eq!(session(&app, a).state.lock().unwrap().name, "Main");
        send(&app, "/", a, Some(&apply)).await;
        assert!(
            send(&app, "/", a, None)
                .await
                .contains("no longer available")
        );
        let db = app.catalog.select("People", Selection::Open).unwrap();
        assert!(db.is_paged());
        assert_eq!(db.schema().unwrap().tables[0].rows, 2);
        assert!(app.catalog.check_new("PEOPLE").is_err());
    }

    #[tokio::test]
    async fn database_switch_scopes_unsent_sql_to_session_and_catalog_generation() {
        let dir = tempfile::tempdir().unwrap();
        let app = start_with_path(&dir.path().join("Daily reports.oxdb")).await;
        app.db.execute("CREATE TABLE startup (n INT)").unwrap();
        let first = send(&app, "/bootstrap/once", "", None).await;
        let second = send(&app, "/login", "", Some(&format!("token={}", app.admin))).await;
        let (a, b) = (cookie(&first), cookie(&second));
        let post = |id: &str, action: &str| {
            let csrf = session(&app, id).state.lock().unwrap().csrf.clone();
            format!("csrf={csrf}&action={action}")
        };
        send(&app, "/", a, None).await;
        let stale = post(a, "database_create&database=Other&epoch=1&sql=stale");
        send(&app, "/", a, Some(&stale)).await;
        assert!(app.catalog.names().unwrap().is_empty());
        let create = post(
            a,
            "database_create&database=Other&epoch=0&sql=startup_draft",
        );
        send(&app, "/", a, Some(&create)).await;
        assert!(
            !send(&app, "/?page=sql", a, None)
                .await
                .contains("startup_draft")
        );
        assert!(
            send(&app, "/", a, Some(&stale))
                .await
                .starts_with("HTTP/1.1 403")
        );
        send(&app, "/", a, Some(&post(a, "draft&sql=other_draft"))).await;
        let startup = "database_open%3ADaily+reports";
        send(&app, "/", a, Some(&post(a, startup))).await;
        let page = send(&app, "/", a, None).await;
        assert!(page.contains("startup_draft") && !page.contains("other_draft"));
        let other = "database_open%3AOther";
        send(&app, "/", a, Some(&post(a, other))).await;
        assert!(send(&app, "/", a, None).await.contains("other_draft"));
        send(&app, "/", a, Some(&post(a, startup))).await;
        send(&app, "/", b, Some(&post(b, other))).await;
        assert!(
            !send(&app, "/?page=sql", b, None)
                .await
                .contains("other_draft")
        );
        send(&app, "/", b, Some(&post(b, startup))).await;
        for action in [
            "database_trash&database=Other&confirm=Other",
            "database_restore&database=Other",
        ] {
            send(&app, "/", b, Some(&post(b, action))).await;
        }
        // Session A never saw the database disappear from the catalog.
        send(&app, "/", a, Some(&post(a, other))).await;
        assert_eq!(session(&app, a).state.lock().unwrap().name, "Other");
        assert!(
            !send(&app, "/?page=sql", a, None)
                .await
                .contains("other_draft")
        );
    }

    #[tokio::test]
    async fn database_creation_is_persistent_session_scoped_and_admin_only() {
        let dir = tempfile::tempdir().unwrap();
        let app = start_with_path(&dir.path().join("Main.oxdb")).await;
        app.db.execute("CREATE TABLE old_data (id INT)").unwrap();
        assert!(send(&app, "/", "", None).await.contains(RELEASE));
        let admin = send(&app, "/bootstrap/once", "", None).await;
        let viewer = send(&app, "/login", "", Some(&format!("token={}", app.viewer))).await;
        let (a, v) = (cookie(&admin), cookie(&viewer));
        let csrf = |id: &str| session(&app, id).state.lock().unwrap().csrf.clone();
        let before = csrf(a);
        let admin_home = send(&app, "/", a, None).await;
        assert!(admin_home.contains(RELEASE) && admin_home.contains("New database"));
        assert!(admin_home.contains(r#"name="storage" value="paged" checked"#));
        assert!(admin_home.contains(r#"name="storage" value="classic""#));
        let viewer_home = send(&app, "/", v, None).await;
        assert!(viewer_home.contains(RELEASE) && !viewer_home.contains("New database"));
        assert!(!viewer_home.contains(r#"name="storage""#));
        assert!(viewer_home.contains("Connected · Classic v1"));
        for action in [
            "database_create",
            "database_open",
            "database_trash",
            "database_restore",
            "migration_preview",
            "migration_apply",
            "migration_reset",
            "create_table",
            "api_issue",
            "api_revoke",
        ] {
            let body = format!(
                "csrf={}&action={action}&database=Example&storage=paged",
                csrf(v)
            );
            assert!(
                send(&app, "/", v, Some(&body))
                    .await
                    .starts_with("HTTP/1.1 403")
            );
        }
        assert!(app.catalog.names().unwrap().is_empty());
        let invalid =
            format!("csrf={before}&action=database_create&database=Example&storage=other");
        send(&app, "/", a, Some(&invalid)).await;
        assert!(app.catalog.names().unwrap().is_empty());
        assert!(
            send(&app, "/", a, None)
                .await
                .contains("Choose Paged or Classic")
        );
        assert_eq!(before, csrf(a));
        let invalid_cache = format!(
            "csrf={before}&action=database_create&database=Example&storage=paged&cache=1024"
        );
        send(&app, "/", a, Some(&invalid_cache)).await;
        assert!(app.catalog.names().unwrap().is_empty());
        assert!(
            send(&app, "/", a, None)
                .await
                .contains("Choose a page cache")
        );
        let body = format!("csrf={before}&action=database_create&database=Example&storage=paged");
        assert!(
            send(&app, "/", a, Some(&body))
                .await
                .starts_with("HTTP/1.1 303")
        );
        let new_page = send(&app, "/", a, None).await;
        assert!(
            new_page.contains("Created Example") && new_page.contains("Create your first table")
        );
        assert!(!new_page.contains("old_data"));
        assert!(new_page.contains("Connected · Paged · 16 MiB cache"));
        let listing = send(&app, "/?page=databases", a, None).await;
        assert!(listing.contains("<small>Paged · 16 MiB cache</small>"));
        assert!(send(&app, "/", v, None).await.contains("old_data"));
        let stale = format!("csrf={before}&action=commit&sql=CREATE+TABLE+wrong(id+INT)");
        assert!(
            send(&app, "/", a, Some(&stale))
                .await
                .starts_with("HTTP/1.1 403")
        );
        let create = format!(
            "csrf={}&action=commit&sql=CREATE+TABLE+in_example(id+INT)",
            csrf(a)
        );
        assert!(
            send(&app, "/", a, Some(&create))
                .await
                .starts_with("HTTP/1.1 303")
        );
        let dup = format!(
            "csrf={}&action=database_create&database=example&storage=classic",
            csrf(a)
        );
        send(&app, "/", a, Some(&dup)).await;
        assert!(send(&app, "/", a, None).await.contains("already exists"));
        for name in ["Main", "Example"] {
            let body = format!("csrf={}&action=database_open&database={name}", csrf(a));
            assert!(
                send(&app, "/", a, Some(&body))
                    .await
                    .starts_with("HTTP/1.1 303")
            );
            let state = session(&app, a);
            let state = state.state.lock().unwrap();
            let s = state.db.schema().unwrap();
            assert_eq!(state.db.is_paged(), name == "Example");
            assert_eq!(s.tables.len(), 1);
            assert_eq!(
                s.tables[0].name,
                if name == "Main" {
                    "old_data"
                } else {
                    "in_example"
                }
            );
        }
        let classic = format!(
            "csrf={}&action=database_create&database=Legacy&storage=classic",
            csrf(a)
        );
        send(&app, "/", a, Some(&classic)).await;
        let old_format = send(&app, "/", a, None).await;
        assert!(old_format.contains("Created Legacy"));
        assert!(old_format.contains("Connected · Classic v1"));
        let custom = format!(
            "csrf={}&action=database_create&database=Small&storage=paged&cache=4",
            csrf(a)
        );
        send(&app, "/", a, Some(&custom)).await;
        assert!(
            send(&app, "/", a, None)
                .await
                .contains("Connected · Paged · 4 MiB cache")
        );
        app.sessions.lock().unwrap().clear();
    }

    #[tokio::test]
    async fn bootstrap_is_single_use_and_redirects_without_credentials() {
        let app = start().await;
        let response = send(&app, "/bootstrap/once", "", None).await;
        let id = cookie(&response);
        assert!(session(&app, id).admin);
        assert!(response.contains("location: /\r\n"));
        assert!(response.contains("referrer-policy: no-referrer"));
        assert!(!response.contains(&app.admin) && !response.contains("once"));
        let second = send(&app, "/bootstrap/once", "", None).await;
        assert!(!second.contains("set-cookie:"));
        let page = send(&app, "/", id, None).await;
        assert!(page.contains("cache-control: no-store"));
        assert!(page.contains("script-src 'self';"));
        assert!(page.contains(&session(&app, id).state.lock().unwrap().csrf));
        assert!(!page.contains(&app.admin) && !page.contains(&app.viewer));
    }

    #[tokio::test]
    async fn login_csrf_session_isolation_and_logout() {
        let app = start().await;
        let bad = send(&app, "/login", "", Some("token=wrong")).await;
        assert!(bad.starts_with("HTTP/1.1 401"));
        let viewer = send(&app, "/login", "", Some(&format!("token={}", app.viewer))).await;
        let admin = send(&app, "/login", "", Some(&format!("token={}", app.admin))).await;
        let view = session(&app, cookie(&viewer));
        let edit = session(&app, cookie(&admin));
        assert!(edit.admin && !view.admin);
        let logout = format!("action=logout&csrf={}", edit.state.lock().unwrap().csrf);
        let wrong = send(&app, "/", cookie(&viewer), Some(&logout)).await;
        assert!(wrong.starts_with("HTTP/1.1 403"));
        let dup = send(
            &app,
            "/",
            cookie(&admin),
            Some(&format!("{logout}&action=logout")),
        )
        .await;
        assert!(dup.starts_with("HTTP/1.1 422"));
        let signed_out = send(&app, "/", cookie(&admin), Some(&logout)).await;
        assert!(signed_out.contains("Max-Age=0"));
        let stale = send(&app, "/", cookie(&admin), Some(&logout)).await;
        assert!(stale.starts_with("HTTP/1.1 401"));
        assert_eq!(app.sessions.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn stale_sessions_and_oversize_login_forms_are_rejected() {
        let app = start().await;
        let large = send(
            &app,
            "/login",
            "",
            Some(&format!("token={}", "a".repeat(4096))),
        )
        .await;
        assert!(large.starts_with("HTTP/1.1 413"));
        let response = send(&app, "/bootstrap/once", "", None).await;
        let id = cookie(&response);
        let csrf = session(&app, id).state.lock().unwrap().csrf.clone();
        let key = id.split_once('=').unwrap().1;
        app.sessions.lock().unwrap().get_mut(key).unwrap().0 = Instant::now();
        let body = format!("csrf={csrf}&action=logout");
        let expired = send(&app, "/", id, Some(&body)).await;
        assert!(expired.starts_with("HTTP/1.1 401"));
        assert!(app.sessions.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn role_checked_before_sql_and_csv_is_attachment() {
        let app = start().await;
        for (token, admin) in [(&app.viewer, false), (&app.admin, true)] {
            let response = send(&app, "/login", "", Some(&format!("token={token}"))).await;
            let id = cookie(&response);
            let csrf = session(&app, id).state.lock().unwrap().csrf.clone();
            let sql =
                format!("action=commit&csrf={csrf}&sql=SHOW+TABLES%3B+CREATE+TABLE+t(id+INT)");
            let post = send(&app, "/", id, Some(&sql)).await;
            assert!(post.starts_with("HTTP/1.1 303"));
            assert_eq!(app.db.schema().unwrap().tables.len(), usize::from(admin));
            let download = send(&app, "/", id, Some(&format!("action=export&csrf={csrf}"))).await;
            assert!(download.contains("content-disposition: attachment;"));
            assert!(download.contains("content-type: text/csv"));
        }
    }

    #[tokio::test]
    async fn queries_cannot_carry_credentials_and_signins_are_throttled() {
        let app = start().await;
        for path in ["/?token=x", "/?%74oken=x", "/bootstrap/once?key=x"] {
            assert!(send(&app, path, "", None).await.starts_with("HTTP/1.1 400"));
        }
        let admin = format!("token={}", app.admin);
        assert!(
            send(&app, "/login?token=x", "", Some(&admin))
                .await
                .starts_with("HTTP/1.1 400")
        );
        let key = app.keys.issue("memory", &app.db, "read", "1").unwrap();
        assert_eq!(api_http(&app, "status?key=x", &key, None, "").await.0, 400);
        for _ in 0..5 {
            assert!(
                send(&app, "/login", "", Some("token=wrong"))
                    .await
                    .starts_with("HTTP/1.1 401")
            );
        }
        let blocked = send(&app, "/login", "", Some(&admin)).await;
        assert!(blocked.starts_with("HTTP/1.1 429"));
        assert!(blocked.contains("retry-after:") && !blocked.contains(&app.admin));
        assert!(app.sessions.lock().unwrap().is_empty());
        // A later valid form works once the rolling window clears.
        let later = Instant::now() + Duration::from_secs(60);
        assert_eq!(
            app.attempts
                .lock()
                .unwrap()
                .check(&app.admin, &app.viewer, &app.admin, later),
            Ok(Some(true))
        );
    }

    #[tokio::test]
    async fn sessions_have_a_hard_deadline_and_only_admin_can_end_others() {
        let app = start().await;
        let boot = send(&app, "/bootstrap/once", "", None).await;
        let login = send(&app, "/login", "", Some(&format!("token={}", app.viewer))).await;
        let (a, v) = (cookie(&boot), cookie(&login));
        let code = |cookie| session(&app, cookie).state.lock().unwrap().csrf.clone();
        let other = session(&app, v);
        let page = send(&app, "/?page=agents", a, None).await;
        assert!(
            page.contains("Browser sessions")
                && page.contains("2/32")
                && page.contains("Encrypted backups")
        );
        let page = send(&app, "/?page=agents", v, None).await;
        assert!(!page.contains("end_others") && !page.contains("Encrypted backups"));
        for (cookie, csrf, confirm) in [(v, code(v), "end"), (a, code(a), ""), (a, code(v), "end")]
        {
            let post = format!("action=end_others&csrf={csrf}&confirm={confirm}");
            assert!(
                send(&app, "/", cookie, Some(&post))
                    .await
                    .starts_with("HTTP/1.1 403")
            );
        }
        assert_eq!(app.sessions.lock().unwrap().len(), 2);
        let post = format!("action=end_others&csrf={}&confirm=end", code(a));
        assert!(
            send(&app, "/", a, Some(&post))
                .await
                .starts_with("HTTP/1.1 303")
        );
        assert_eq!(app.sessions.lock().unwrap().len(), 1);
        assert!(app.touch(&other).is_none());
        let id = a.split_once('=').unwrap().1;
        {
            let mut active = app.sessions.lock().unwrap();
            let (expires, session) = active.get_mut(id).unwrap();
            // Idle deadline is still in the future, absolute deadline has passed.
            assert!(*expires > Instant::now());
            Arc::get_mut(session).unwrap().deadline = Instant::now();
        }
        assert!(
            send(&app, "/", a, Some(&post))
                .await
                .starts_with("HTTP/1.1 401")
        );
        assert!(app.sessions.lock().unwrap().is_empty());
    }

    #[test]
    fn manual_roles_need_distinct_valid_tokens() {
        let token = secret().unwrap();
        assert!(security::Tokens::new(Some("short".into()), None).is_err());
        assert!(security::Tokens::new(Some(token.clone()), Some(token.clone())).is_err());
        assert!(security::Tokens::new(Some("g".repeat(64)), None).is_err());
        let manual = security::Tokens::new(None, Some(token.clone())).unwrap();
        assert_eq!(manual.viewer, token);
        assert_ne!(manual.admin, manual.viewer);
    }

    #[test]
    fn requests_require_exact_host_same_origin_and_form_encoding() {
        let app = Server::new(
            Database::memory(),
            std::path::Path::new("memory.oxdb"),
            7433,
            None,
            security::Tokens::new(None, None).unwrap(),
        )
        .unwrap();
        let request = || {
            Request::builder()
                .method("POST")
                .header("host", &app.host)
                .header("origin", &app.origin)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::empty())
                .unwrap()
        };
        assert!(check_request(&app, &request()).is_ok());
        for (key, value, status) in [
            ("host", "untrusted.invalid", StatusCode::FORBIDDEN),
            ("origin", "http://127.0.0.1:8080", StatusCode::FORBIDDEN),
            ("origin", "null", StatusCode::FORBIDDEN),
            ("sec-fetch-site", "cross-site", StatusCode::FORBIDDEN),
            (
                "content-type",
                "application/json",
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ),
            ("content-length", "8388609", StatusCode::PAYLOAD_TOO_LARGE),
        ] {
            let mut req = request();
            req.headers_mut().insert(key, value.parse().unwrap());
            assert_eq!(check_request(&app, &req), Err(status));
        }
        let mut req = request();
        req.headers_mut().remove("origin");
        assert_eq!(check_request(&app, &req), Err(StatusCode::FORBIDDEN));
    }
}
