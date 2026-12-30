use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

use crate::adapters::ToolRegistry;
use crate::cli::commands::{
    add_custom_tool_impl, add_skill_to_scene_impl, bundled_meta_skill_for_lang,
    compute_scene_delete_info, create_scene_impl, delete_scene_impl, demote_skill_impl,
    discover_project_subdirs_impl, edit_scene_impl, handle_clean, handle_compile, handle_lib,
    list_tools_impl, promote_skill_impl, remove_custom_tool_impl, remove_skill_from_scene_impl,
    run_undo_impl, seamless_sync_impl, set_global_force_scene_subdir_impl,
    set_meta_skill_lang_impl, set_project_strategy_impl, set_project_subdirs_impl,
    set_scene_enabled_impl, set_scene_force_subdir_impl, set_scene_member_enabled_impl,
    set_scene_member_placement_impl, set_skill_placement_impl, set_targets_impl,
    supported_meta_skill_langs,
};
use crate::cli::inspect::{
    compute_health_bundle, AuditReport, DoctorReport, HostBudgetSummary, StatusReport,
};
use crate::cli::schedule::{
    disable_schedule, enable_schedule, get_schedule_status, run_background_update_cycle,
};
use crate::cli::upgrade::{
    check_cli_update_cached, detect_release_target, execute_upgrade, get_cached_cli_update_status,
    UpgradeEndpoints,
};
use crate::cli::{
    CleanArgs, CliContext, CommandOutput, CompileArgs, DemoteTierArg, LibCommand, PromoteTierArg,
    ScopeArg, SingleScopeArg, UpgradeArgs,
};
use crate::compiler::planner::CompileScope;
use crate::compiler::{compile, preview_scene, CompileOptions, ScenePreview, ScenePreviewRequest};
use crate::error::{AppError, ErrorCode, ErrorDetail, JsonEnvelope, Result};
use crate::schema::{
    find_skill_md_file, parse_skill_md_lenient, scan_skill_dir_lenient, validate_skill_id,
    AgentsMdMode, CustomToolConfig, GitStrategy, GlobalConfig, ProjectConfig, SceneMountMode,
    SceneSkillEntry, SceneTrigger, SkillCapability, SubdirMode, SubdirPlacementRule,
    Tier1CapabilityPolicy, ToolCategory, ToolTarget, TriggerMode,
};
use crate::search::{find, load, sync_index};
use crate::store::{
    add_skills_batch, adopt_skill, apply_skill_updates_batch, check_all_skill_updates,
    create_manual_skill, edit_skill_content, fetch_skillssh_popular,
    fetch_skillssh_preview_with_mirror, generate_csrf_token, inspect_source, install_from_skillssh,
    list_skills, list_snapshots, resolve_github_mirror, scan_tools, search_skillssh,
    set_skill_note, tool_roots_for_home, validate_github_mirror, validate_update_interval_hours,
    AppSettings, BatchAddOptions, CreateManualSkillInput, ListSkillsFilter, ProcessLock,
    RemoteSkillPreview, RemoteSkillsPage, SkillRecord, SkillUpdateStatusRecord, StateDb,
};

const INDEX_HTML: &str = include_str!("../../ui/dist/index.html");
const STYLES_CSS: &str = include_str!("../../ui/dist/assets/app.css");
const APP_JS: &str = include_str!("../../ui/dist/assets/app.js");
const CSRF_PLACEHOLDER: &str = "__SKILLSCENE_CSRF_TOKEN__";
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const ANTIGRAVITY_TOKENS_BUDGET: usize = 20_000;
const WORKER_THREADS: usize = 8;
const SYNC_CACHE_TTL_SECS: u64 = 15;
const TOOLS_CACHE_TTL_SECS: u64 = 30;
const DISCOVER_POPULAR_TTL_SECS: u64 = 300;
const DISCOVER_SEARCH_TTL_SECS: u64 = 180;
const DISCOVER_PREVIEW_TTL_SECS: u64 = 600;

/// Launch configuration for the embedded local Web UI server.
#[derive(Debug, Clone, Copy)]
pub struct ServeOptions {
    /// Local TCP port on `127.0.0.1` (`0` requests an ephemeral OS-assigned port).
    pub port: u16,
    /// Whether to open the default system browser after binding.
    pub open_browser: bool,
}
impl Default for ServeOptions {
    fn default() -> Self {
        Self {
            port: 17320,
            open_browser: true,
        }
    }
}
/// Handle to a background local Web UI server (used by tests and programmatic callers).
pub struct RunningWebServer {
    port: u16,
    csrf_token: String,
    shutdown: Arc<AtomicBool>,
    server: Weak<Server>,
    handles: Vec<JoinHandle<()>>,
}
impl RunningWebServer {
    pub fn port(&self) -> u16 {
        self.port
    }
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    pub fn csrf_token(&self) -> &str {
        &self.csrf_token
    }
    /// Gracefully signals all worker threads to exit and joins them.
    pub fn stop(mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(srv) = self.server.upgrade() {
            for _ in 0..self.handles.len() {
                srv.unblock();
            }
        }
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}
impl Drop for RunningWebServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(srv) = self.server.upgrade() {
            for _ in 0..self.handles.len() {
                srv.unblock();
            }
        }
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct UiServerStateRecord {
    pid: u32,
    port: u16,
    version: String,
    project_root: String,
    started_at: String,
    shutdown_token: String,
}
struct UiServerStateGuard {
    path: PathBuf,
    shutdown_token: String,
}
impl Drop for UiServerStateGuard {
    fn drop(&mut self) {
        // Only delete the state file if it still belongs to this server instance,
        // so an exiting old server never clobbers a newly restarted server's file.
        if let Ok(raw) = std::fs::read_to_string(&self.path) {
            if let Ok(rec) = serde_json::from_str::<UiServerStateRecord>(&raw) {
                if constant_time_eq(rec.shutdown_token.as_bytes(), self.shutdown_token.as_bytes()) {
                    let _ = std::fs::remove_file(&self.path);
                }
            }
        }
    }
}
fn ui_server_state_path(paths: &crate::store::SkillScenePaths, port: u16) -> PathBuf {
    paths.home().join(format!("ui-server-{port}.json"))
}
fn write_ui_server_state(
    ctx: &CliContext,
    port: u16,
    shutdown_token: &str,
) -> Result<Arc<UiServerStateGuard>> {
    let path = ui_server_state_path(&ctx.paths, port);
    let record = UiServerStateRecord {
        pid: std::process::id(),
        port,
        version: env!("CARGO_PKG_VERSION").to_string(),
        project_root: ctx.project_root.to_string_lossy().into_owned(),
        started_at: chrono::Utc::now().to_rfc3339(),
        shutdown_token: shutdown_token.to_string(),
    };
    let json = serde_json::to_string_pretty(&record)?;
    let tmp_path = path.with_extension(format!("json.tmp-{}", std::process::id()));
    std::fs::write(&tmp_path, json)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp_path, &path)?;
    Ok(Arc::new(UiServerStateGuard {
        path,
        shutdown_token: shutdown_token.to_string(),
    }))
}
fn is_addr_in_use_err(err: &(dyn std::error::Error + 'static)) -> bool {
    if let Some(io_err) = err.downcast_ref::<std::io::Error>() {
        if io_err.kind() == std::io::ErrorKind::AddrInUse {
            return true;
        }
    }
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("address already in use") || msg.contains("os error 48") || msg.contains("os error 98")
}
fn send_authenticated_shutdown(port: u16, token: &str) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1000)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
    let req = format!(
        "POST /api/shutdown HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SkillScene-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 256];
    match stream.read(&mut buf) {
        Ok(n) if n > 0 => {
            let head = String::from_utf8_lossy(&buf[..n]);
            head.starts_with("HTTP/1.1 200") || head.starts_with("HTTP/1.0 200")
        }
        _ => false,
    }
}
fn bind_local_ui_server(
    ctx: &CliContext,
    port: u16,
) -> Result<(Server, Option<UiServerStateRecord>)> {
    match Server::http(("127.0.0.1", port)) {
        Ok(server) => Ok((server, None)),
        Err(first_err) => {
            if port != 0 && is_addr_in_use_err(first_err.as_ref()) {
                let state_path = ui_server_state_path(&ctx.paths, port);
                if let Ok(raw) = std::fs::read_to_string(&state_path) {
                    if let Ok(prev) = serde_json::from_str::<UiServerStateRecord>(&raw) {
                        if prev.port == port
                            && send_authenticated_shutdown(port, &prev.shutdown_token)
                        {
                            let deadline = Instant::now() + Duration::from_secs(3);
                            while Instant::now() < deadline {
                                match Server::http(("127.0.0.1", port)) {
                                    Ok(server) => return Ok((server, Some(prev))),
                                    Err(err) if is_addr_in_use_err(err.as_ref()) => {
                                        thread::sleep(Duration::from_millis(40));
                                    }
                                    Err(err) => {
                                        return Err(AppError::io_msg(format!(
                                            "Failed to bind local Web UI server on 127.0.0.1:{}: {}",
                                            port, err
                                        )));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Err(AppError::io_msg(format!(
                "Failed to bind local Web UI server on 127.0.0.1:{}: {}",
                port, first_err
            )))
        }
    }
}
#[derive(Default)]
struct WebCache {
    sync_status: Option<(u64, Instant, serde_json::Value, Vec<String>)>,
    overview: BTreeMap<String, (u64, Instant, serde_json::Value, Vec<String>)>,
    tools: Option<(u64, Instant, crate::cli::commands::ToolsListOutput)>,
    discover_popular: BTreeMap<usize, (Instant, RemoteSkillsPage)>,
    discover_search: BTreeMap<String, (Instant, RemoteSkillsPage)>,
    discover_preview: BTreeMap<String, (Instant, RemoteSkillPreview)>,
}
#[derive(Clone)]
struct ServerState {
    ctx: CliContext,
    port: u16,
    csrf_token: String,
    mutation_gen: Arc<AtomicU64>,
    cache: Arc<RwLock<WebCache>>,
    sync_status_lock: Arc<Mutex<()>>,
    shutdown: Arc<AtomicBool>,
    server: Weak<Server>,
    _state_guard: Arc<UiServerStateGuard>,
}
impl ServerState {
    fn current_gen(&self) -> u64 {
        self.mutation_gen.load(Ordering::SeqCst)
    }
    fn invalidate_cache(&self) {
        self.mutation_gen.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut guard) = self.cache.write() {
            guard.sync_status = None;
            guard.overview.clear();
            guard.tools = None;
        }
    }
    fn trigger_shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(srv) = self.server.upgrade() {
            for _ in 0..WORKER_THREADS {
                srv.unblock();
            }
        }
    }
}
/// Starts the embedded multi-threaded Web UI server (strictly bound to `127.0.0.1`).
pub fn start_server(mut ctx: CliContext, port: u16) -> Result<RunningWebServer> {
    ctx.paths.ensure_layout()?;
    // Web API routes control auto-sync explicitly via request `auto_sync` + `run_web_auto_sync`
    // so delegating to CLI handlers like `handle_lib` never double-syncs.
    ctx.no_sync = true;
    let (server, _replaced) = bind_local_ui_server(&ctx, port)?;
    let actual_port = server
        .server_addr()
        .to_ip()
        .map(|addr| addr.port())
        .unwrap_or(port);
    let csrf_token = generate_csrf_token()?;
    let state_guard = write_ui_server_state(&ctx, actual_port, &csrf_token)?;

    let server = Arc::new(server);
    let server_weak = Arc::downgrade(&server);
    let shutdown = Arc::new(AtomicBool::new(false));
    let state = ServerState {
        ctx,
        port: actual_port,
        csrf_token: csrf_token.clone(),
        mutation_gen: Arc::new(AtomicU64::new(0)),
        cache: Arc::new(RwLock::new(WebCache::default())),
        sync_status_lock: Arc::new(Mutex::new(())),
        shutdown: Arc::clone(&shutdown),
        server: server_weak.clone(),
        _state_guard: state_guard,
    };

    let mut handles = Vec::with_capacity(WORKER_THREADS);
    for _ in 0..WORKER_THREADS {
        let bg_server = Arc::clone(&server);
        let bg_shutdown = Arc::clone(&shutdown);
        let bg_state = state.clone();
        handles.push(thread::spawn(move || {
            serve_worker(&bg_server, &bg_state, &bg_shutdown);
        }));
    }
    drop(server);
    Ok(RunningWebServer {
        port: actual_port,
        csrf_token,
        shutdown,
        server: server_weak,
        handles,
    })
}
/// Runs the embedded multi-threaded local Web UI server on `127.0.0.1:<port>` until stopped.
pub fn serve(ctx: &CliContext, opts: ServeOptions) -> Result<u16> {
    ctx.paths.ensure_layout()?;
    let (server, replaced) = bind_local_ui_server(ctx, opts.port)?;
    let actual_port = server
        .server_addr()
        .to_ip()
        .map(|addr| addr.port())
        .unwrap_or(opts.port);
    let csrf_token = generate_csrf_token()?;
    let state_guard = write_ui_server_state(ctx, actual_port, &csrf_token)?;
    let url = format!("http://127.0.0.1:{actual_port}");

    if let Some(prev) = replaced {
        println!(
            "Stopped previous SkillScene UI (v{}, pid {}) on 127.0.0.1:{actual_port}; restarting...",
            prev.version, prev.pid
        );
    }
    println!("SkillScene UI running at {url} (press Ctrl+C to stop)");
    if opts.open_browser {
        open_in_browser(&url);
    }
    let server = Arc::new(server);
    let server_weak = Arc::downgrade(&server);
    let shutdown = Arc::new(AtomicBool::new(false));
    let mut web_ctx = ctx.clone();
    web_ctx.no_sync = true;
    let state = ServerState {
        ctx: web_ctx,
        port: actual_port,
        csrf_token,
        mutation_gen: Arc::new(AtomicU64::new(0)),
        cache: Arc::new(RwLock::new(WebCache::default())),
        sync_status_lock: Arc::new(Mutex::new(())),
        shutdown: Arc::clone(&shutdown),
        server: server_weak,
        _state_guard: state_guard,
    };

    let mut handles = Vec::with_capacity(WORKER_THREADS.saturating_sub(1));
    for _ in 1..WORKER_THREADS {
        let bg_server = Arc::clone(&server);
        let bg_shutdown = Arc::clone(&shutdown);
        let bg_state = state.clone();
        handles.push(thread::spawn(move || {
            serve_worker(&bg_server, &bg_state, &bg_shutdown);
        }));
    }
    serve_worker(&server, &state, &shutdown);
    for h in handles {
        let _ = h.join();
    }
    Ok(actual_port)
}
fn open_in_browser(url: &str) {
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(url).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = Command::new("xdg-open").arg(url).spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();
    }
}
fn serve_worker(server: &Server, state: &ServerState, shutdown: &AtomicBool) {
    while !shutdown.load(Ordering::Relaxed) {
        match server.recv_timeout(Duration::from_millis(200)) {
            Ok(Some(request)) => {
                if shutdown.load(Ordering::Relaxed) {
                    break;
                }
                handle_request(request, state);
            }
            Ok(None) => continue,
            Err(_) => break,
        }
    }
}
// ============================================================================
// HTTP Response, Security Guardrails & URL Helpers
// ============================================================================

/// Runs Web UI post-mutation auto-sync and captures any failure message instead of swallowing it.
fn run_web_auto_sync(ctx: &CliContext, enabled: bool) -> (bool, Option<String>) {
    if !enabled {
        return (false, None);
    }
    match seamless_sync_impl(ctx) {
        Ok(_) => (true, None),
        Err(err) => {
            let msg = match err.hint() {
                Some(hint) => format!("{err} ({hint})"),
                None => err.to_string(),
            };
            (false, Some(msg))
        }
    }
}

/// Attaches `synced` and optional `sync_error` onto a JSON payload object and appends
/// an `"Auto-sync failed: ..."` warning whenever auto-sync encountered an error.
fn attach_web_sync_fields(
    payload: &mut serde_json::Value,
    warnings: &mut Vec<String>,
    synced: bool,
    sync_error: Option<String>,
) {
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("synced".to_string(), serde_json::Value::Bool(synced));
        if let Some(ref err) = sync_error {
            obj.insert(
                "sync_error".to_string(),
                serde_json::Value::String(err.clone()),
            );
        }
    }
    if let Some(err) = sync_error {
        warnings.push(format!("Auto-sync failed: {err}"));
    }
}

struct HttpPayload {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
    extra_headers: Vec<(&'static str, String)>,
}
impl HttpPayload {
    fn json_envelope<T: Serialize>(status: u16, envelope: &JsonEnvelope<T>) -> Self {
        let body = serde_json::to_vec(envelope).unwrap_or_else(|_| {
            br#"{"ok":false,"warnings":[],"errors":[{"code":"E_INTERNAL","message":"JSON serialization failure"}],"next_actions":[]}"#.to_vec()
        });
        Self {
            status,
            content_type: "application/json; charset=utf-8",
            body,
            extra_headers: vec![
                ("Cache-Control", "no-store".to_string()),
                ("X-Content-Type-Options", "nosniff".to_string()),
                ("X-Frame-Options", "DENY".to_string()),
            ],
        }
    }
    fn ok<T: Serialize>(data: T) -> Self {
        Self::json_envelope(200, &JsonEnvelope::success(data))
    }
    fn ok_with_meta<T: Serialize>(
        data: T,
        warnings: Vec<String>,
        next_actions: Vec<String>,
    ) -> Self {
        let env = JsonEnvelope::success(data)
            .with_warnings(warnings)
            .with_next_actions(next_actions);
        Self::json_envelope(200, &env)
    }
    fn from_command_output(out: CommandOutput) -> Self {
        if let Some((_, errors)) = out.custom_failure {
            let status = errors
                .first()
                .map(|e| error_code_http_status(e.code))
                .unwrap_or(409);
            let env = JsonEnvelope {
                ok: false,
                data: Some(out.json_data),
                warnings: out.warnings,
                errors,
                next_actions: out.next_actions,
            };
            return Self::json_envelope(status, &env);
        }
        Self::ok_with_meta(out.json_data, out.warnings, out.next_actions)
    }
    fn from_error(err: &AppError) -> Self {
        let status = error_code_http_status(err.code());
        let mut env: JsonEnvelope<serde_json::Value> = JsonEnvelope::failure(err);
        if let Some(hint) = err.hint() {
            env.next_actions.push(hint.to_string());
        }
        Self::json_envelope(status, &env)
    }
    fn forbidden(message: impl Into<String>) -> Self {
        let detail = ErrorDetail::new(ErrorCode::E_INVALID_CONFIG, message)
            .with_hint("Reload the SkillScene Web UI from http://127.0.0.1 and retry.");
        let env: JsonEnvelope<serde_json::Value> = JsonEnvelope::failure_with_details(vec![detail]);
        Self::json_envelope(403, &env)
    }
    fn method_not_allowed(method: &Method, path: &str) -> Self {
        let detail = ErrorDetail::new(
            ErrorCode::E_INVALID_CONFIG,
            format!("HTTP method {} is not allowed for '{}'", method, path),
        );
        let env: JsonEnvelope<serde_json::Value> = JsonEnvelope::failure_with_details(vec![detail]);
        Self::json_envelope(405, &env)
    }
    fn static_asset(content_type: &'static str, body: Vec<u8>, csp: Option<&str>) -> Self {
        let mut headers = vec![
            ("Cache-Control", "no-store".to_string()),
            ("X-Content-Type-Options", "nosniff".to_string()),
            ("X-Frame-Options", "DENY".to_string()),
        ];
        if let Some(policy) = csp {
            headers.push(("Content-Security-Policy", policy.to_string()));
        }
        Self {
            status: 200,
            content_type,
            body,
            extra_headers: headers,
        }
    }
}
fn error_code_http_status(code: ErrorCode) -> u16 {
    match code {
        ErrorCode::E_NOT_FOUND => 404,
        ErrorCode::E_INVALID_CONFIG => 400,
        ErrorCode::E_TARGET_CONFLICT
        | ErrorCode::E_SHARED_DIR_IMPACT
        | ErrorCode::E_CAPABILITY_VIOLATION
        | ErrorCode::E_BUDGET_EXCEEDED
        | ErrorCode::E_TRACKED_FILE_MUTATION
        | ErrorCode::E_HELD_BACK_REMOVALS => 409,
        ErrorCode::E_IO | ErrorCode::E_INTERNAL => 500,
    }
}
fn respond_payload(request: Request, payload: HttpPayload) {
    let mut response =
        Response::from_data(payload.body).with_status_code(StatusCode(payload.status));
    if let Ok(ct) = Header::from_bytes("Content-Type", payload.content_type) {
        response = response.with_header(ct);
    }
    for (name, val) in payload.extra_headers {
        if let Ok(h) = Header::from_bytes(name.as_bytes(), val.as_bytes()) {
            response = response.with_header(h);
        }
    }
    let _ = request.respond(response);
}
fn find_header<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    request
        .headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str().trim())
}
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
fn is_allowed_host(host: &str, port: u16) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    lower == format!("127.0.0.1:{port}")
        || lower == format!("localhost:{port}")
        || lower == "127.0.0.1"
        || lower == "localhost"
}
fn is_allowed_origin(origin: &str, port: u16) -> bool {
    let lower = origin.trim().to_ascii_lowercase();
    lower == format!("http://127.0.0.1:{port}") || lower == format!("http://localhost:{port}")
}
fn is_mutating_method(method: &Method) -> bool {
    matches!(
        method,
        Method::Post | Method::Put | Method::Delete | Method::Patch
    )
}
fn verify_security(request: &Request, state: &ServerState) -> std::result::Result<(), HttpPayload> {
    // 1. Strict Host header check (DNS Rebinding protection)
    match find_header(request, "Host") {
        Some(host) if is_allowed_host(host, state.port) => {}
        Some(other) => {
            return Err(HttpPayload::forbidden(format!(
                "Rejected request with disallowed Host header '{}'; only 127.0.0.1 or localhost is permitted",
                other
            )));
        }
        None => {
            return Err(HttpPayload::forbidden(
                "Missing required Host header on local SkillScene UI server",
            ));
        }
    }
    // 2. CSRF token + Origin same-origin check on all mutating endpoints
    if is_mutating_method(request.method()) {
        if let Some(origin) = find_header(request, "Origin") {
            if !is_allowed_origin(origin, state.port) {
                return Err(HttpPayload::forbidden(format!(
                    "Rejected cross-origin mutation from Origin '{}'",
                    origin
                )));
            }
        }
        match find_header(request, "X-SkillScene-Token") {
            Some(tok) if constant_time_eq(tok.as_bytes(), state.csrf_token.as_bytes()) => {}
            _ => {
                return Err(HttpPayload::forbidden(
                    "Missing or invalid X-SkillScene-Token CSRF header",
                ));
            }
        }
    }
    Ok(())
}
fn percent_decode(raw: &str, plus_as_space: bool) -> Result<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'+' if plus_as_space => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(AppError::invalid_config(format!(
                        "Invalid percent-encoding in URL '{}'",
                        raw
                    )));
                }
                let hi = hex_nibble(bytes[i + 1]).ok_or_else(|| {
                    AppError::invalid_config(format!("Invalid percent-encoding in URL '{}'", raw))
                })?;
                let lo = hex_nibble(bytes[i + 2]).ok_or_else(|| {
                    AppError::invalid_config(format!("Invalid percent-encoding in URL '{}'", raw))
                })?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out)
        .map_err(|_| AppError::invalid_config("Invalid UTF-8 sequence in URL encoding"))
}
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
fn parse_url(raw_url: &str) -> Result<(Vec<String>, BTreeMap<String, String>)> {
    let (raw_path, raw_query) = match raw_url.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (raw_url, None),
    };

    let mut segments = Vec::new();
    for seg in raw_path.split('/') {
        if seg.is_empty() {
            continue;
        }
        segments.push(percent_decode(seg, false)?);
    }
    let mut query = BTreeMap::new();
    if let Some(q) = raw_query {
        for pair in q.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (k_raw, v_raw) = match pair.split_once('=') {
                Some((k, v)) => (k, v),
                None => (pair, ""),
            };
            let k = percent_decode(k_raw, true)?;
            let v = percent_decode(v_raw, true)?;
            query.insert(k, v);
        }
    }
    Ok((segments, query))
}
fn read_json_body<T: for<'de> Deserialize<'de>>(request: &mut Request) -> Result<T> {
    let mut buf = Vec::new();
    let reader = request.as_reader().take((MAX_BODY_BYTES + 1) as u64);
    let mut limited = reader;
    limited.read_to_end(&mut buf)?;
    if buf.len() > MAX_BODY_BYTES {
        return Err(AppError::invalid_config(format!(
            "Request body exceeds maximum allowed size ({} bytes)",
            MAX_BODY_BYTES
        )));
    }
    if buf.is_empty() {
        return serde_json::from_slice(b"{}").map_err(Into::into);
    }
    serde_json::from_slice(&buf)
        .map_err(|e| AppError::invalid_config(format!("Malformed JSON request body: {}", e)))
}
fn parse_single_scope(raw: Option<&str>) -> Result<SingleScopeArg> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("global") => Ok(SingleScopeArg::Global),
        Some("project") => Ok(SingleScopeArg::Project),
        Some(other) => Err(AppError::invalid_config(format!(
            "Invalid scope '{}'; expected 'global' or 'project'",
            other
        ))),
    }
}
fn parse_scope_arg(raw: Option<&str>) -> Result<ScopeArg> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("all") => Ok(ScopeArg::All),
        Some("global") => Ok(ScopeArg::Global),
        Some("project") => Ok(ScopeArg::Project),
        Some(other) => Err(AppError::invalid_config(format!(
            "Invalid scope '{}'; expected 'global', 'project', or 'all'",
            other
        ))),
    }
}
fn clean_opt_string(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}
// ============================================================================
// Request Dispatcher
// ============================================================================

fn handle_request(mut request: Request, state: &ServerState) {
    if let Err(err_payload) = verify_security(&request, state) {
        respond_payload(request, err_payload);
        return;
    }
    let method = request.method().clone();
    let raw_url = request.url().to_string();

    let (segments, query) = match parse_url(&raw_url) {
        Ok(parsed) => parsed,
        Err(err) => {
            respond_payload(request, HttpPayload::from_error(&err));
            return;
        }
    };

    let seg_refs: Vec<&str> = segments.iter().map(String::as_str).collect();
    let is_shutdown_req = method == Method::Post && seg_refs == ["api", "shutdown"];
    let mutating = is_mutating_method(&method);
    let payload = match dispatch(&mut request, &method, &seg_refs, &query, state) {
        Ok(p) => p,
        Err(err) => HttpPayload::from_error(&err),
    };
    let should_shutdown = is_shutdown_req && payload.status == 200;
    if mutating && !should_shutdown {
        state.invalidate_cache();
    }
    respond_payload(request, payload);
    if should_shutdown {
        state.trigger_shutdown();
    }
}
fn dispatch(
    request: &mut Request,
    method: &Method,
    segments: &[&str],
    query: &BTreeMap<String, String>,
    state: &ServerState,
) -> Result<HttpPayload> {
    let ctx = &state.ctx;

    // ---- Static Embedded Frontend Assets ----
    match (method, segments) {
        (Method::Get, []) | (Method::Get, ["index.html"]) => {
            let rendered = INDEX_HTML.replace(CSRF_PLACEHOLDER, &state.csrf_token);
            return Ok(HttpPayload::static_asset(
                "text/html; charset=utf-8",
                rendered.into_bytes(),
                Some("default-src 'self'; style-src 'self' 'unsafe-inline'; script-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'"),
            ));
        }
        (Method::Get, ["assets", "app.css"]) | (Method::Get, ["styles.css"]) => {
            return Ok(HttpPayload::static_asset(
                "text/css; charset=utf-8",
                STYLES_CSS.as_bytes().to_vec(),
                None,
            ));
        }
        (Method::Get, ["assets", "app.js"]) | (Method::Get, ["app.js"]) => {
            return Ok(HttpPayload::static_asset(
                "application/javascript; charset=utf-8",
                APP_JS.as_bytes().to_vec(),
                None,
            ));
        }
        _ => {}
    }
    // ---- JSON API Endpoints ----
    match (method, segments) {
        // 1. Fast Bootstrap, Overview, Live Sync Status, 1-Click Sync & System Helpers
        (Method::Get, ["api", "bootstrap"]) => api_bootstrap(ctx, state),
        (Method::Get, ["api", "overview"]) => api_overview(ctx, query, state),
        (Method::Get, ["api", "sync-status"]) => api_sync_status(ctx, state),
        (Method::Post, ["api", "sync"]) => api_seamless_sync(ctx),
        (Method::Post, ["api", "shutdown"]) => Ok(HttpPayload::ok(serde_json::json!({
            "shutting_down": true,
            "pid": std::process::id(),
            "port": state.port,
        }))),
        (Method::Post, ["api", "system", "pick-folder"]) => api_system_pick_folder(request),

        // 2. Central Library (+ Manual Create, Direct Edit, Many-to-Many Placement)
        (Method::Get, ["api", "library"]) => api_library_list(ctx),
        (Method::Post, ["api", "library", "scan"]) => {
            let out = handle_lib(ctx, LibCommand::Scan)?;
            Ok(HttpPayload::from_command_output(out))
        }
        (Method::Post, ["api", "library", "inspect-source"]) => {
            let body: InspectSourceBody = read_json_body(request)?;
            api_library_inspect_source(ctx, body)
        }
        (Method::Post, ["api", "library", "adopt"]) => {
            let body: AdoptBody = read_json_body(request)?;
            let out = handle_lib(
                ctx,
                LibCommand::Adopt {
                    target: body.target,
                    id: clean_opt_string(body.id),
                    overwrite: body.overwrite,
                },
            )?;
            Ok(HttpPayload::from_command_output(out))
        }
        (Method::Post, ["api", "library", "adopt-batch"]) => {
            let body: AdoptBatchBody = read_json_body(request)?;
            api_library_adopt_batch(ctx, body)
        }
        (Method::Post, ["api", "library", "create"]) => {
            let body: CreateManualSkillBody = read_json_body(request)?;
            api_library_create_manual(ctx, body)
        }
        (Method::Post, ["api", "library", "add"]) => {
            let body: AddSkillBody = read_json_body(request)?;
            let out = handle_lib(
                ctx,
                LibCommand::Add {
                    source: body.source,
                    id: clean_opt_string(body.id),
                    subpath: clean_opt_string(body.subpath),
                    git_ref: clean_opt_string(body.git_ref),
                    overwrite: body.overwrite,
                    batch: false,
                },
            )?;
            Ok(HttpPayload::from_command_output(out))
        }
        (Method::Post, ["api", "library", "add-batch"]) => {
            let body: AddBatchBody = read_json_body(request)?;
            api_library_add_batch(ctx, body)
        }
        (Method::Get, ["api", "library", skill_id])
            if !matches!(
                *skill_id,
                "scan"
                    | "adopt"
                    | "adopt-batch"
                    | "add"
                    | "add-batch"
                    | "inspect-source"
                    | "create"
            ) =>
        {
            api_library_detail(ctx, skill_id)
        }
        (Method::Get, ["api", "library", skill_id, "file"]) => {
            api_library_raw_file(ctx, skill_id, query)
        }
        (Method::Put, ["api", "library", skill_id, "content"]) => {
            let body: EditSkillContentBody = read_json_body(request)?;
            api_library_edit_content(ctx, skill_id, body)
        }
        (Method::Put, ["api", "library", skill_id, "placement"]) => {
            let body: PlacementBody = read_json_body(request)?;
            api_library_set_placement(ctx, skill_id, body)
        }
        (Method::Put, ["api", "library", skill_id, "note"]) => {
            let body: NoteBody = read_json_body(request)?;
            api_library_set_note(ctx, skill_id, body.note)
        }
        (Method::Post, ["api", "library", skill_id, "detach-source"]) => {
            api_library_detach_source(ctx, skill_id)
        }
        (Method::Delete, ["api", "library", skill_id]) => {
            let prune_refs = query
                .get("prune_refs")
                .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            let auto_sync = query
                .get("auto_sync")
                .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            let mut out = handle_lib(
                ctx,
                LibCommand::Remove {
                    id: (*skill_id).to_string(),
                    prune_refs,
                },
            )?;
            let (synced, sync_error) = run_web_auto_sync(ctx, auto_sync);
            attach_web_sync_fields(&mut out.json_data, &mut out.warnings, synced, sync_error);
            Ok(HttpPayload::from_command_output(out))
        }
        // 3. Config & Direct Tier 0
        (Method::Get, ["api", "config"]) => api_config(ctx),
        (Method::Put, ["api", "config", "scene-subdir-policy"]) => {
            let body: SetGlobalForceSceneSubdirBody = read_json_body(request)?;
            api_config_set_scene_subdir_policy(ctx, body)
        }
        (Method::Post, ["api", "direct", "promote"]) => {
            let body: PromoteBody = read_json_body(request)?;
            api_direct_promote(ctx, body)
        }
        (Method::Post, ["api", "direct", "demote"]) => {
            let body: DemoteBody = read_json_body(request)?;
            api_direct_demote(ctx, body)
        }
        // 4. Scenes Orchestration, Exclusive Delete & Live Preview
        (Method::Post, ["api", "scenes"]) => {
            let body: CreateSceneBody = read_json_body(request)?;
            api_scene_create(ctx, body)
        }
        (Method::Put, ["api", "scenes", scene_id]) => {
            let body: EditSceneBody = read_json_body(request)?;
            api_scene_edit(ctx, scene_id, body)
        }
        (Method::Put, ["api", "scenes", scene_id, "enabled"]) => {
            let body: ToggleEnabledBody = read_json_body(request)?;
            api_scene_set_enabled(ctx, scene_id, body)
        }
        (Method::Put, ["api", "scenes", scene_id, "force-subdir"]) => {
            let body: SetSceneForceSubdirBody = read_json_body(request)?;
            api_scene_set_force_subdir(ctx, scene_id, body)
        }
        (Method::Get, ["api", "scenes", scene_id, "delete-info"]) => {
            let scope = parse_single_scope(query.get("scope").map(String::as_str))?;
            let info = compute_scene_delete_info(ctx, scene_id, scope)?;
            Ok(HttpPayload::ok(info))
        }
        (Method::Delete, ["api", "scenes", scene_id]) => {
            let scope = parse_single_scope(query.get("scope").map(String::as_str))?;
            let delete_exclusive = query
                .get("delete_exclusive_skills")
                .or_else(|| query.get("with_skills"))
                .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            let auto_sync = query
                .get("auto_sync")
                .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            let (res, mut warnings) = delete_scene_impl(ctx, scene_id, scope, delete_exclusive)?;
            let (synced, sync_error) = run_web_auto_sync(ctx, auto_sync);
            let mut payload = serde_json::to_value(&res)?;
            attach_web_sync_fields(&mut payload, &mut warnings, synced, sync_error);
            Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
        }
        (Method::Post, ["api", "scenes", scene_id, "skills"]) => {
            let body: AddSceneSkillBody = read_json_body(request)?;
            api_scene_add_skill(ctx, scene_id, body)
        }
        (Method::Put, ["api", "scenes", scene_id, "skills", skill_id, "enabled"]) => {
            let body: ToggleEnabledBody = read_json_body(request)?;
            api_scene_member_set_enabled(ctx, scene_id, skill_id, body)
        }
        (Method::Put, ["api", "scenes", scene_id, "skills", skill_id, "placement"]) => {
            let body: SetSceneMemberPlacementBody = read_json_body(request)?;
            api_scene_member_set_placement(ctx, scene_id, skill_id, body)
        }
        (Method::Delete, ["api", "scenes", scene_id, "skills", skill_id]) => {
            let scope = parse_single_scope(query.get("scope").map(String::as_str))?;
            let (snapshot_id, warnings) =
                remove_skill_from_scene_impl(ctx, scene_id, skill_id, scope)?;
            let payload = serde_json::json!({
                "scope": scope.as_str(),
                "scene_id": scene_id,
                "skill_id": skill_id,
                "snapshot_id": snapshot_id,
            });
            Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
        }
        (Method::Get, ["api", "scenes", scene_id, "preview"]) => {
            api_scene_preview(ctx, scene_id, query)
        }
        // 5. Project Strategy, Compile, Clean, Snapshots & Undo
        (Method::Post, ["api", "project", "strategy"]) => {
            let body: ProjectStrategyBody = read_json_body(request)?;
            let (res, warnings) =
                set_project_strategy_impl(ctx, body.git_strategy, body.agents_md)?;
            Ok(HttpPayload::ok_with_meta(res, warnings, Vec::new()))
        }
        (Method::Post, ["api", "compile"]) => {
            let body: CompileBody = read_json_body(request)?;
            let scope = parse_scope_arg(body.scope.as_deref())?;
            let out = handle_compile(
                ctx,
                CompileArgs {
                    scope,
                    targets: body.targets.unwrap_or_default(),
                    dry_run: body.dry_run.unwrap_or(true),
                    check: body.check.unwrap_or(false),
                    force: body.force.unwrap_or(false),
                    shared: body.shared.unwrap_or(false),
                    allow_downgrade: body.allow_downgrade.unwrap_or(false),
                    write_lockfile: body.write_lockfile.unwrap_or(false),
                    takeover: body.takeover,
                },
            )?;
            Ok(HttpPayload::from_command_output(out))
        }
        (Method::Post, ["api", "clean"]) => {
            let body: CleanBody = read_json_body(request)?;
            let scope = parse_scope_arg(body.scope.as_deref())?;
            let out = handle_clean(
                ctx,
                CleanArgs {
                    scope,
                    targets: body.targets.unwrap_or_default(),
                    dry_run: body.dry_run.unwrap_or(true),
                    force: body.force.unwrap_or(false),
                    shared: body.shared.unwrap_or(false),
                },
            )?;
            Ok(HttpPayload::from_command_output(out))
        }
        (Method::Get, ["api", "snapshots"]) => {
            let limit = query
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(30)
                .clamp(1, 200);
            ctx.paths.ensure_layout()?;
            let db = StateDb::open(&ctx.paths.state_db())?;
            let snapshots = list_snapshots(&db, Some(limit))?;
            Ok(HttpPayload::ok(serde_json::json!({
                "snapshots": snapshots,
            })))
        }
        (Method::Post, ["api", "undo"]) => {
            let body: UndoBody = read_json_body(request)?;
            let (report, warnings) = run_undo_impl(
                ctx,
                clean_opt_string(body.snapshot_id).as_deref(),
                body.dry_run.unwrap_or(false),
                body.force.unwrap_or(false),
                body.shared.unwrap_or(false),
                body.allow_downgrade.unwrap_or(false),
            )?;
            Ok(HttpPayload::ok_with_meta(report, warnings, Vec::new()))
        }
        // 6. AI Tools Registry, Detection, Custom Tools & Targets
        (Method::Get, ["api", "tools"]) => api_tools_list(ctx, query, state),
        (Method::Put, ["api", "tools", "targets"]) => {
            let body: SetTargetsBody = read_json_body(request)?;
            api_tools_set_targets(ctx, body)
        }
        (Method::Post, ["api", "tools", "custom"]) => {
            let body: AddCustomToolBody = read_json_body(request)?;
            api_tools_add_custom(ctx, body)
        }
        (Method::Delete, ["api", "tools", "custom", key]) => api_tools_remove_custom(ctx, key),

        // 7. skills.sh Marketplace Discovery & 1-Click Install
        (Method::Get, ["api", "discover", "popular"]) => api_discover_popular(ctx, query, state),
        (Method::Get, ["api", "discover", "search"]) => api_discover_search(ctx, query, state),
        (Method::Get, ["api", "discover", "preview"]) => api_discover_preview(ctx, query, state),
        (Method::Post, ["api", "discover", "install"]) => {
            let body: DiscoverInstallBody = read_json_body(request)?;
            api_discover_install(ctx, body)
        }
        // 8. Skill Updates (Fast Check, Status, Single & Batch Update)
        (Method::Get, ["api", "updates", "status"]) => api_updates_status(ctx),
        (Method::Post, ["api", "updates", "check"]) => {
            let body: CheckUpdatesBody = read_json_body(request)?;
            api_updates_check(ctx, body)
        }
        (Method::Post, ["api", "updates", "apply"]) => {
            let body: ApplyUpdatesBody = read_json_body(request)?;
            api_updates_apply(ctx, body)
        }
        // 9. App Settings, Self-Update, Background Schedule, Multilingual Management Skill & Subdirectory Placement
        (Method::Get, ["api", "settings"]) => api_settings_get(ctx),
        (Method::Put, ["api", "settings"]) => {
            let body: UpdateSettingsBody = read_json_body(request)?;
            api_settings_put(ctx, body)
        }
        (Method::Get, ["api", "self-update", "check"]) => api_self_update_check(ctx, query),
        (Method::Post, ["api", "self-update", "apply"]) => {
            let _: serde_json::Value = read_json_body(request)?;
            api_self_update_apply(ctx)
        }
        (Method::Get, ["api", "schedule"]) => api_schedule_get(ctx),
        (Method::Put, ["api", "schedule"]) => {
            let body: UpdateScheduleBody = read_json_body(request)?;
            api_schedule_put(ctx, body)
        }
        (Method::Post, ["api", "schedule", "run-now"]) => {
            let body: ScheduleRunNowBody = read_json_body(request)?;
            api_schedule_run_now(ctx, body)
        }
        (Method::Get, ["api", "meta-skill", "preview"]) => api_meta_skill_preview(query),
        (Method::Post, ["api", "meta-skill", "sync-language"]) => {
            let body: SyncMetaLangBody = read_json_body(request)?;
            api_meta_skill_sync_lang(ctx, body)
        }
        (Method::Get, ["api", "project", "subdirs"]) => api_project_subdirs_get(ctx),
        (Method::Put, ["api", "project", "subdirs"]) => {
            let body: SetProjectSubdirsBody = read_json_body(request)?;
            api_project_subdirs_put(ctx, body)
        }
        // 10. Tier 2 Search Playground
        (Method::Get, ["api", "search"]) => api_search(ctx, query),
        (Method::Get, ["api", "load", skill_id]) => api_load(ctx, skill_id, query),

        // Fallback
        (_, ["api", ..]) => {
            if matches!(
                segments,
                ["api", "overview"]
                    | ["api", "sync-status"]
                    | ["api", "system", "pick-folder"]
                    | ["api", "library"]
                    | ["api", "library", "scan"]
                    | ["api", "library", "inspect-source"]
                    | ["api", "library", "adopt"]
                    | ["api", "library", "adopt-batch"]
                    | ["api", "library", "add"]
                    | ["api", "library", "add-batch"]
                    | ["api", "config"]
                    | ["api", "tools"]
                    | ["api", "tools", "targets"]
                    | ["api", "tools", "custom"]
                    | ["api", "snapshots"]
                    | ["api", "search"]
                    | ["api", "compile"]
                    | ["api", "clean"]
                    | ["api", "undo"]
            ) {
                Ok(HttpPayload::method_not_allowed(
                    method,
                    &format!("/{}", segments.join("/")),
                ))
            } else {
                Err(AppError::not_found(format!(
                    "Unknown API endpoint: {} /{}",
                    method,
                    segments.join("/")
                )))
            }
        }
        _ => Err(AppError::not_found(format!(
            "Not found: /{}",
            segments.join("/")
        ))),
    }
}
// ============================================================================
// Request DTOs & Endpoint Implementations
// ============================================================================

#[derive(Debug, Deserialize)]
struct AdoptBody {
    target: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    overwrite: bool,
}
#[derive(Debug, Deserialize)]
struct AdoptBatchBody {
    #[serde(default)]
    targets: Vec<String>,
    #[serde(default)]
    overwrite: bool,
}
#[derive(Debug, Deserialize)]
struct SetTargetsBody {
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    targets: Vec<String>,
}
#[derive(Debug, Deserialize)]
struct AddCustomToolBody {
    key: String,
    display_name: String,
    global_skills_dir: String,
    #[serde(default)]
    project_skills_dir: Option<String>,
    #[serde(default)]
    category: Option<ToolCategory>,
    #[serde(default)]
    supports_symlink: Option<bool>,
}
#[derive(Debug, Deserialize)]
struct AddSkillBody {
    source: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    subpath: Option<String>,
    #[serde(default)]
    git_ref: Option<String>,
    #[serde(default)]
    overwrite: bool,
}
#[derive(Debug, Deserialize)]
struct InspectSourceBody {
    source: String,
    #[serde(default)]
    subpath: Option<String>,
    #[serde(default)]
    git_ref: Option<String>,
}
fn default_true_bool() -> bool {
    true
}
#[derive(Debug, Deserialize)]
struct AddBatchBody {
    source: String,
    #[serde(default)]
    subpaths: Vec<String>,
    #[serde(default)]
    git_ref: Option<String>,
    #[serde(default)]
    overwrite: bool,
    #[serde(default = "default_true_bool")]
    skip_existing: bool,
}
#[derive(Debug, Deserialize)]
struct NoteBody {
    #[serde(default)]
    note: Option<String>,
}
#[derive(Debug, Deserialize)]
struct PromoteBody {
    skill_id: String,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    scene: Option<String>,
    #[serde(default)]
    keep_scenes: bool,
}
#[derive(Debug, Deserialize)]
struct CreateManualSkillBody {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    raw_skill_md: Option<String>,
    #[serde(default)]
    overwrite: bool,
    #[serde(default = "default_true_bool")]
    enable_direct: bool,
    #[serde(default)]
    scenes: Vec<String>,
    #[serde(default = "default_true_bool")]
    auto_sync: bool,
}
#[derive(Debug, Deserialize)]
struct EditSkillContentBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    raw_skill_md: Option<String>,
    #[serde(default)]
    resource_path: Option<String>,
    #[serde(default)]
    resource_content: Option<String>,
    #[serde(default = "default_true_bool")]
    auto_sync: bool,
}
#[derive(Debug, Deserialize)]
struct PlacementBody {
    #[serde(default)]
    direct: Option<bool>,
    #[serde(default)]
    scenes: Option<Vec<String>>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default = "default_true_bool")]
    auto_sync: bool,
}
#[derive(Debug, Deserialize)]
struct DiscoverInstallBody {
    source: String,
    skill_id: String,
    #[serde(default = "default_true_bool")]
    overwrite: bool,
    #[serde(default = "default_true_bool")]
    enable_direct: bool,
    #[serde(default)]
    scenes: Vec<String>,
    #[serde(default = "default_true_bool")]
    auto_sync: bool,
}
#[derive(Debug, Deserialize)]
struct CheckUpdatesBody {
    #[serde(default)]
    auto_apply_if_enabled: bool,
}
#[derive(Debug, Deserialize)]
struct ApplyUpdatesBody {
    #[serde(default)]
    skill_ids: Option<Vec<String>>,
    #[serde(default = "default_true_bool")]
    allow_removals: bool,
    #[serde(default = "default_true_bool")]
    auto_sync: bool,
}
#[derive(Debug, Deserialize)]
struct UpdateSettingsBody {
    #[serde(default)]
    ui_lang: Option<String>,
    #[serde(default)]
    meta_skill_lang: Option<String>,
    #[serde(default)]
    auto_sync: Option<bool>,
    #[serde(default)]
    auto_check_updates: Option<bool>,
    #[serde(default)]
    auto_update: Option<bool>,
    #[serde(default)]
    update_interval_hours: Option<u32>,
    #[serde(default)]
    github_mirror: Option<String>,
    #[serde(default)]
    theme: Option<String>,
}
#[derive(Debug, Deserialize)]
struct UpdateScheduleBody {
    enabled: bool,
    #[serde(default)]
    interval_hours: Option<u32>,
    #[serde(default)]
    allow_removals: bool,
}
#[derive(Debug, Default, Deserialize)]
struct ScheduleRunNowBody {
    #[serde(default)]
    allow_removals: bool,
}
#[derive(Debug, Deserialize)]
struct SyncMetaLangBody {
    lang: String,
    #[serde(default = "default_true_bool")]
    auto_sync: bool,
}
#[derive(Debug, Deserialize)]
struct SetProjectSubdirsBody {
    subdir_mode: SubdirMode,
    #[serde(default)]
    rules: Vec<SubdirPlacementRule>,
    #[serde(default = "default_true_bool")]
    auto_sync: bool,
}
#[derive(Debug, Deserialize)]
struct DemoteBody {
    skill_id: String,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    scene: Option<String>,
}
#[derive(Debug, Deserialize)]
struct ToggleEnabledBody {
    enabled: bool,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default = "default_true_bool")]
    auto_sync: bool,
}
#[derive(Debug, Deserialize)]
struct SetGlobalForceSceneSubdirBody {
    force_scene_subdir: bool,
    #[serde(default = "default_true_bool")]
    auto_sync: bool,
}
#[derive(Debug, Deserialize)]
struct SetSceneForceSubdirBody {
    #[serde(default)]
    force_subdir: Option<bool>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default = "default_true_bool")]
    auto_sync: bool,
}
#[derive(Debug, Deserialize)]
struct SetSceneMemberPlacementBody {
    mode: String,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default = "default_true_bool")]
    auto_sync: bool,
}
#[derive(Debug, Deserialize)]
struct CreateSceneBody {
    id: String,
    description: String,
    #[serde(default)]
    mode: TriggerMode,
    #[serde(default)]
    not_for: Option<String>,
    #[serde(default)]
    scope: Option<String>,
}
#[derive(Debug, Deserialize)]
struct EditSceneBody {
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    mode: Option<TriggerMode>,
    #[serde(default)]
    not_for: Option<String>,
    #[serde(default)]
    clear_not_for: bool,
    #[serde(default)]
    scope: Option<String>,
}
#[derive(Debug, Deserialize)]
struct AddSceneSkillBody {
    skill_id: String,
    #[serde(default)]
    use_when: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    mount: SceneMountMode,
    #[serde(default)]
    scope: Option<String>,
}
#[derive(Debug, Deserialize)]
struct ProjectStrategyBody {
    git_strategy: GitStrategy,
    #[serde(default)]
    agents_md: Option<AgentsMdMode>,
}
#[derive(Debug, Deserialize)]
struct CompileBody {
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    targets: Option<Vec<String>>,
    #[serde(default)]
    dry_run: Option<bool>,
    #[serde(default)]
    check: Option<bool>,
    #[serde(default)]
    force: Option<bool>,
    #[serde(default)]
    shared: Option<bool>,
    #[serde(default)]
    allow_downgrade: Option<bool>,
    #[serde(default)]
    write_lockfile: Option<bool>,
    #[serde(default)]
    takeover: bool,
}
#[derive(Debug, Deserialize)]
struct CleanBody {
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    targets: Option<Vec<String>>,
    #[serde(default)]
    dry_run: Option<bool>,
    #[serde(default)]
    force: Option<bool>,
    #[serde(default)]
    shared: Option<bool>,
}
#[derive(Debug, Deserialize)]
struct UndoBody {
    #[serde(default)]
    snapshot_id: Option<String>,
    #[serde(default)]
    dry_run: Option<bool>,
    #[serde(default)]
    force: Option<bool>,
    #[serde(default)]
    shared: Option<bool>,
    #[serde(default)]
    allow_downgrade: Option<bool>,
}
#[derive(Debug, Serialize)]
struct OverviewCounts {
    library_total: usize,
    tier0_count: usize,
    tier0_stub_count: usize,
    tier1_scene_count: usize,
    tier2_pool_count: usize,
}
#[derive(Debug, Serialize)]
struct EnrichedHostBudget {
    #[serde(flatten)]
    base: HostBudgetSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_scene_body_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_scene_body_limit_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    antigravity_tokens_est: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    antigravity_tokens_budget: Option<usize>,
}
#[derive(Debug, Serialize)]
struct OverviewResponse {
    project_root: String,
    has_project: bool,
    home: String,
    version: String,
    can_pick_folder: bool,
    counts: OverviewCounts,
    status: StatusReport,
    doctor: DoctorReport,
    audit: AuditReport,
    host_budgets: Vec<EnrichedHostBudget>,
}
fn get_cached_tools_list(
    ctx: &CliContext,
    state: &ServerState,
) -> Result<crate::cli::commands::ToolsListOutput> {
    let cur_gen = state.current_gen();
    if let Ok(guard) = state.cache.read() {
        if let Some((gen, ts, ref cached)) = guard.tools {
            if gen == cur_gen && ts.elapsed().as_secs() < TOOLS_CACHE_TTL_SECS {
                return Ok(cached.clone());
            }
        }
    }
    let fresh = list_tools_impl(ctx, None, false)?;
    if let Ok(mut guard) = state.cache.write() {
        guard.tools = Some((cur_gen, Instant::now(), fresh.clone()));
    }
    Ok(fresh)
}
/// Blazing-fast unified startup payload (< 15ms): reads SQLite + YAML configs + cached tools
/// with ZERO per-skill disk hashing and ZERO temp-dir materializations!
fn api_bootstrap(ctx: &CliContext, state: &ServerState) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let db = StateDb::open(&ctx.paths.state_db())?;
    let settings = db.get_app_settings()?;
    let records = list_skills(&db, &ListSkillsFilter::default())?;
    let update_statuses = db.list_skill_update_statuses()?;

    let scenes_yaml_path = ctx.paths.scenes_yaml();
    let mut global_cfg = GlobalConfig::load_or_default(&scenes_yaml_path)?;
    let tools_list = get_cached_tools_list(ctx, state)?;

    // Beginner-friendly zero-config: if scenes.yaml does not exist yet, auto-pick detected tools
    if !scenes_yaml_path.is_file() {
        let detected_core: Vec<ToolTarget> = tools_list
            .tools
            .iter()
            .filter(|t| t.detected)
            .take(5)
            .filter_map(|t| ToolTarget::parse(&t.key).ok())
            .collect();
        if !detected_core.is_empty() {
            global_cfg.defaults.targets = detected_core;
        }
    }
    let has_project = ctx.project_root.join(".skillscene.yaml").is_file();
    let (project_cfg, has_local_override) = if has_project {
        match ProjectConfig::load_with_local(&ctx.project_root) {
            Ok(loaded) => (Some(loaded.config), loaded.has_local_override),
            Err(_) => (None, false),
        }
    } else {
        (None, false)
    };

    let skill_by_id: BTreeMap<&str, &SkillRecord> =
        records.iter().map(|r| (r.id.as_str(), r)).collect();

    // Build fast enriched library list (pure SQLite + YAML, zero filesystem walks!)
    let mut library_items = Vec::with_capacity(records.len());
    for rec in &records {
        let is_pure = rec.capabilities.is_empty()
            || (rec.capabilities.len() == 1
                && rec.capabilities[0] == SkillCapability::PureKnowledge);
        let mounts = compute_skill_mounts(&rec.id, is_pure, &global_cfg, project_cfg.as_ref());
        let upd = update_statuses.get(&rec.id);
        let script_files: Vec<String> = rec
            .resource_files
            .iter()
            .filter(|f| f.starts_with("scripts/"))
            .cloned()
            .collect();
        library_items.push(serde_json::json!({
            "id": rec.id,
            "name": rec.name,
            "description": rec.description,
            "source_type": rec.source_type,
            "source_uri": rec.source_uri,
            "resolved_commit": rec.resolved_commit,
            "content_sha256": rec.content_sha256,
            "capabilities": rec.capabilities,
            "body_bytes": rec.body_bytes,
            "body_preview": rec.body_preview,
            "resource_files": rec.resource_files,
            "script_files": script_files,
            "installed_at": rec.installed_at,
            "updated_at": rec.updated_at,
            "note": rec.note,
            "note_updated_at": rec.note_updated_at,
            "mounts": mounts,
            "update_status": upd,
        }));
    }
    // Build Layer 1 Active summary (ALL active direct skills + ALL active scenes!)
    let mut layer1_direct = Vec::new();
    let mut total_desc_chars = 0usize;
    let mut total_desc_bytes = 0usize;
    let global_direct_set: BTreeSet<&str> =
        global_cfg.direct.iter().map(|d| d.id.as_str()).collect();

    for entry in &global_cfg.direct {
        let rec = skill_by_id.get(entry.id.as_str()).copied();
        let desc = rec.map(|r| r.description.as_str()).unwrap_or("");
        total_desc_chars += desc.chars().count();
        total_desc_bytes += desc.len();
        let in_scenes: Vec<String> = global_cfg
            .scenes
            .iter()
            .filter(|(_, sc)| sc.skills.iter().any(|m| m.id == entry.id))
            .map(|(sid, _)| sid.clone())
            .collect();
        layer1_direct.push(serde_json::json!({
            "id": entry.id,
            "name": rec.map(|r| r.name.as_str()).unwrap_or(entry.id.as_str()),
            "description": desc,
            "scope": "global",
            "reason": entry.reason,
            "in_scenes": in_scenes,
            "note": rec.and_then(|r| r.note.as_deref()),
            "update_available": update_statuses.get(&entry.id).is_some_and(|u| u.update_available),
        }));
    }
    if let Some(ref proj) = project_cfg {
        for entry in &proj.direct.add {
            if proj.direct.exclude.iter().any(|e| e == &entry.id) {
                continue;
            }
            let rec = skill_by_id.get(entry.id.as_str()).copied();
            let desc = rec.map(|r| r.description.as_str()).unwrap_or("");
            total_desc_chars += desc.chars().count();
            total_desc_bytes += desc.len();
            layer1_direct.push(serde_json::json!({
                "id": entry.id,
                "name": rec.map(|r| r.name.as_str()).unwrap_or(entry.id.as_str()),
                "description": desc,
                "scope": "project",
                "reason": entry.reason,
                "in_scenes": Vec::<String>::new(),
                "note": rec.and_then(|r| r.note.as_deref()),
                "update_available": update_statuses.get(&entry.id).is_some_and(|u| u.update_available),
            }));
        }
    }
    // Count occurrences of each skill across scenes + direct to compute exclusive counts
    let mut scene_membership_count: BTreeMap<&str, usize> = BTreeMap::new();
    for sc in global_cfg.scenes.values() {
        for m in &sc.skills {
            *scene_membership_count.entry(m.id.as_str()).or_insert(0) += 1;
        }
    }
    if let Some(ref proj) = project_cfg {
        for patch in proj.scenes.values() {
            for m in &patch.add {
                *scene_membership_count.entry(m.id.as_str()).or_insert(0) += 1;
            }
        }
    }
    let mut layer1_scenes = Vec::new();
    let mut enabled_scene_count = 0usize;
    let global_force_scene_subdir = global_cfg.defaults.force_scene_subdir;
    for (scene_id, sc) in &global_cfg.scenes {
        let desc = sc.trigger.description.trim();
        let effective_force_subdir = sc.force_subdir.unwrap_or(global_force_scene_subdir);
        if sc.enabled {
            enabled_scene_count += 1;
            total_desc_chars += desc.chars().count();
            total_desc_bytes += desc.len();
        }
        let mut exclusive_count = 0usize;
        let mut enabled_member_count = 0usize;
        let mut scene_outdated_count = 0usize;
        let mut updatable_skill_ids = Vec::new();
        let members: Vec<serde_json::Value> = sc
            .skills
            .iter()
            .map(|m| {
                if m.enabled {
                    enabled_member_count += 1;
                }
                let is_direct = global_direct_set.contains(m.id.as_str());
                let is_exclusive = !is_direct
                    && scene_membership_count
                        .get(m.id.as_str())
                        .copied()
                        .unwrap_or(0)
                        <= 1;
                if is_exclusive {
                    exclusive_count += 1;
                }
                let rec = skill_by_id.get(m.id.as_str()).copied();
                let has_scripts = rec
                    .is_some_and(|r| r.capabilities.iter().any(|c| c.blocks_tier1()));
                let placement_mode = if m.mount == SceneMountMode::Stub {
                    "stub"
                } else if m.force_subdir {
                    "force_subdir"
                } else {
                    "auto"
                };
                let resolved_placement = if is_direct {
                    "standalone"
                } else if m.mount == SceneMountMode::Stub {
                    "stub"
                } else if !has_scripts || m.force_subdir || effective_force_subdir {
                    "subdir"
                } else {
                    "stub"
                };
                let upd_avail = update_statuses
                    .get(&m.id)
                    .is_some_and(|u| u.update_available);
                if upd_avail {
                    scene_outdated_count += 1;
                }
                let src_type = rec.map(|r| r.source_type.as_str()).unwrap_or("local");
                if src_type == "git" || src_type == "local" {
                    updatable_skill_ids.push(m.id.clone());
                }
                serde_json::json!({
                    "id": m.id,
                    "name": rec.map(|r| r.name.as_str()).unwrap_or(m.id.as_str()),
                    "description": rec.map(|r| r.description.as_str()).unwrap_or(""),
                    "enabled": m.enabled,
                    "role": m.role,
                    "use_when": m.use_when,
                    "note": m.note,
                    "mount": m.mount,
                    "force_subdir": m.force_subdir,
                    "has_scripts": has_scripts,
                    "placement_mode": placement_mode,
                    "resolved_placement": resolved_placement,
                    "source_type": src_type,
                    "update_available": upd_avail,
                    "also_in_layer1": is_direct,
                    "is_exclusive": is_exclusive,
                })
            })
            .collect();
        layer1_scenes.push(serde_json::json!({
            "scene_id": scene_id,
            "artifact_name": format!("scene-{scene_id}"),
            "scope": "global",
            "enabled": sc.enabled,
            "force_subdir": sc.force_subdir,
            "effective_force_subdir": effective_force_subdir,
            "mode": sc.trigger.mode,
            "description": desc,
            "not_for": sc.trigger.not_for,
            "member_count": sc.skills.len(),
            "enabled_member_count": enabled_member_count,
            "exclusive_skill_count": exclusive_count,
            "outdated_count": scene_outdated_count,
            "updatable_skill_ids": updatable_skill_ids,
            "members": members,
        }));
    }
    let outdated_count = update_statuses
        .values()
        .filter(|u| u.update_available)
        .count();

    let supported_langs: Vec<serde_json::Value> = supported_meta_skill_langs()
        .iter()
        .map(|(code, label)| serde_json::json!({ "code": code, "label": label }))
        .collect();

    let (subdir_mode, subdir_rules) = match &project_cfg {
        Some(p) => (p.subdir_mode, p.subdirectories.clone()),
        None => (SubdirMode::Auto, Vec::new()),
    };
    let cli_update = get_cached_cli_update_status(&db, env!("CARGO_PKG_VERSION"));
    let schedule = get_schedule_status(ctx).ok();

    let payload = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "home": ctx.paths.home().to_string_lossy(),
        "project_root": ctx.project_root.to_string_lossy(),
        "has_project": has_project,
        "has_local_override": has_local_override,
        "can_pick_folder": cfg!(target_os = "macos"),
        "force_scene_subdir": global_force_scene_subdir,
        "settings": settings,
        "cli_update": cli_update,
        "schedule": schedule,
        "supported_langs": supported_langs,
        "library": library_items,
        "layer1": {
            "direct_skills": layer1_direct,
            "scenes": layer1_scenes,
            "total_entries": layer1_direct.len() + enabled_scene_count,
            "description_chars": total_desc_chars,
            "description_bytes": total_desc_bytes,
        },
        "config": {
            "global": global_cfg,
            "project": project_cfg,
        },
        "tools": tools_list,
        "updates_summary": {
            "outdated_count": outdated_count,
            "last_checked_at": settings.last_update_check_at,
        },
        "subdirs": {
            "subdir_mode": subdir_mode,
            "rules": subdir_rules,
        },
    });
    Ok(HttpPayload::ok(payload))
}
fn aggregate_host_budgets(
    status: &StatusReport,
    max_scene_body_bytes: usize,
    max_scene_body_limit_bytes: usize,
) -> Vec<EnrichedHostBudget> {
    let mut by_tool: BTreeMap<String, HostBudgetSummary> = BTreeMap::new();
    let mut tool_order: Vec<String> = Vec::new();

    for sec in [&status.global, &status.project].into_iter().flatten() {
        for hb in &sec.host_budgets {
            if let Some(existing) = by_tool.get_mut(&hb.tool) {
                existing.tier0_count += hb.tier0_count;
                existing.tier0_stub_count += hb.tier0_stub_count;
                existing.tier1_scene_count += hb.tier1_scene_count;
                existing.deployed_count += hb.deployed_count;
                existing.description_chars += hb.description_chars;
                existing.description_bytes += hb.description_bytes;
                existing.stub_description_bytes += hb.stub_description_bytes;
                existing.codex_over_256b_count += hb.codex_over_256b_count;
                existing.stub_noise_exceeded = existing.stub_noise_exceeded
                    || existing.tier0_count + existing.tier0_stub_count
                        > existing.max_stub_entries_warn;
                let used = if existing.reference_unit == "B" {
                    existing.description_bytes
                } else {
                    existing.description_chars
                };
                existing.utilization_pct = if existing.reference_budget == 0 {
                    0.0
                } else {
                    ((used as f64 / existing.reference_budget as f64) * 1000.0).round() / 10.0
                };
            } else {
                tool_order.push(hb.tool.clone());
                by_tool.insert(hb.tool.clone(), hb.clone());
            }
        }
    }
    tool_order
        .into_iter()
        .filter_map(|key| by_tool.remove(&key))
        .map(|hb| {
            let is_antigravity = hb.tool == "antigravity";
            let antigravity_tokens_est = if is_antigravity {
                Some((hb.description_chars + max_scene_body_bytes).div_ceil(4))
            } else {
                None
            };
            EnrichedHostBudget {
                base: hb,
                max_scene_body_bytes: is_antigravity.then_some(max_scene_body_bytes),
                max_scene_body_limit_bytes: is_antigravity.then_some(max_scene_body_limit_bytes),
                antigravity_tokens_est,
                antigravity_tokens_budget: is_antigravity.then_some(ANTIGRAVITY_TOKENS_BUDGET),
            }
        })
        .collect()
}
fn api_overview(
    ctx: &CliContext,
    query: &BTreeMap<String, String>,
    state: &ServerState,
) -> Result<HttpPayload> {
    let scope_arg = parse_scope_arg(query.get("scope").map(String::as_str))?;
    let scope: CompileScope = scope_arg.into();
    let scope_key = scope.as_str().to_string();
    let cur_gen = state.current_gen();

    if let Ok(guard) = state.cache.read() {
        if let Some((gen, ts, ref cached_val, ref cached_warns)) = guard.overview.get(&scope_key) {
            if *gen == cur_gen && ts.elapsed().as_secs() < SYNC_CACHE_TTL_SECS {
                return Ok(HttpPayload::ok_with_meta(
                    cached_val,
                    cached_warns.clone(),
                    Vec::new(),
                ));
            }
        }
    }
    let bundle = compute_health_bundle(ctx, scope)?;

    let mut tier0_count = 0usize;
    let mut tier0_stub_count = 0usize;
    let mut tier1_scene_count = 0usize;
    for sec in [&bundle.status.global, &bundle.status.project]
        .into_iter()
        .flatten()
    {
        tier0_count += sec.declared_direct.len();
        tier0_stub_count += sec.tier0_stub_count;
        tier1_scene_count += sec.declared_scenes.len();
    }
    let host_budgets = aggregate_host_budgets(
        &bundle.status,
        bundle.max_scene_body_bytes,
        bundle.max_scene_body_limit_bytes,
    );

    let has_project = ctx.project_root.join(".skillscene.yaml").is_file();
    let payload = OverviewResponse {
        project_root: ctx.project_root.to_string_lossy().into_owned(),
        has_project,
        home: bundle.status.home.clone(),
        version: bundle.status.version.clone(),
        can_pick_folder: cfg!(target_os = "macos"),
        counts: OverviewCounts {
            library_total: bundle.status.library_total,
            tier0_count,
            tier0_stub_count,
            tier1_scene_count,
            tier2_pool_count: bundle.status.tier2_pool_count,
        },
        status: bundle.status,
        doctor: bundle.doctor,
        audit: bundle.audit,
        host_budgets,
    };

    if let Ok(val) = serde_json::to_value(&payload) {
        if state.current_gen() == cur_gen {
            if let Ok(mut guard) = state.cache.write() {
                guard.overview.insert(
                    scope_key,
                    (cur_gen, Instant::now(), val, bundle.warnings.clone()),
                );
                // Warm sync_status cache only when clean; when out-of-sync let /api/sync-status
                // populate full drift_items and affected_tools/scopes.
                if bundle.in_sync {
                    let sync_val = serde_json::json!({
                        "in_sync": true,
                        "pending_changes": 0,
                        "drift_count": 0,
                        "affected_tools": Vec::<String>::new(),
                        "affected_scopes": Vec::<String>::new(),
                    });
                    guard.sync_status = Some((cur_gen, Instant::now(), sync_val, Vec::new()));
                }
            }
        }
    }
    Ok(HttpPayload::ok_with_meta(
        payload,
        bundle.warnings,
        Vec::new(),
    ))
}
#[derive(Debug, Serialize)]
struct SyncStatusDriftItem {
    kind: String,
    path: String,
    detail: String,
}
#[derive(Debug, Serialize)]
struct SyncStatusResponse {
    in_sync: bool,
    pending_changes: usize,
    drift_count: usize,
    affected_tools: Vec<String>,
    affected_scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    drift_items: Vec<SyncStatusDriftItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    check_error: Option<String>,
}
fn infer_tool_from_path(path_str: &str) -> Option<&'static str> {
    if path_str.contains("/.claude/") || path_str.contains("\\.claude\\") {
        Some("claude-code")
    } else if path_str.contains("/.codex/") || path_str.contains("\\.codex\\") {
        Some("codex")
    } else if path_str.contains("/.gemini/config/") || path_str.contains("\\.gemini\\config\\") {
        Some("antigravity")
    } else if path_str.contains("/.cursor/") || path_str.contains("\\.cursor\\") {
        Some("grok-build")
    } else if path_str.contains("/.gemini/skills/") || path_str.contains("\\.gemini\\skills\\") {
        Some("gemini-cli")
    } else if path_str.contains("/.agents/") || path_str.contains("\\.agents\\") {
        Some("shared-agents")
    } else {
        None
    }
}
const MAX_SYNC_STATUS_DRIFT_ITEMS: usize = 30;
fn api_sync_status(ctx: &CliContext, state: &ServerState) -> Result<HttpPayload> {
    let initial_gen = state.current_gen();
    if let Ok(guard) = state.cache.read() {
        if let Some((gen, ts, ref cached_val, ref cached_warns)) = guard.sync_status {
            if gen == initial_gen && ts.elapsed().as_secs() < SYNC_CACHE_TTL_SECS {
                return Ok(HttpPayload::ok_with_meta(
                    cached_val,
                    cached_warns.clone(),
                    Vec::new(),
                ));
            }
        }
    }
    // Singleflight concurrent sync-status checks on cold cache to avoid redundant full-tree hashing.
    let _singleflight = state
        .sync_status_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let cur_gen = state.current_gen();
    if let Ok(guard) = state.cache.read() {
        if let Some((gen, ts, ref cached_val, ref cached_warns)) = guard.sync_status {
            if gen == cur_gen && ts.elapsed().as_secs() < SYNC_CACHE_TTL_SECS {
                return Ok(HttpPayload::ok_with_meta(
                    cached_val,
                    cached_warns.clone(),
                    Vec::new(),
                ));
            }
        }
    }
    ctx.paths.ensure_layout()?;
    let mut db = StateDb::open(&ctx.paths.state_db())?;
    let has_project = ctx.project_root.join(".skillscene.yaml").is_file();
    let scope = if has_project {
        CompileScope::All
    } else {
        CompileScope::Global
    };
    let project_root = has_project.then(|| ctx.project_root.clone());

    let opts = CompileOptions {
        scope,
        project_root,
        user_home: ctx.user_home.clone(),
        targets: None,
        dry_run: true,
        check: true,
        force: false,
        shared: true,
        allow_downgrade: true,
        write_lockfile: false,
        takeover: false,
    };

    match compile(&ctx.paths, &mut db, &opts) {
        Ok(report) => {
            let mut affected_tools: BTreeSet<String> = BTreeSet::new();
            let mut affected_scopes: BTreeSet<String> = BTreeSet::new();
            let mut changed_actions = 0usize;
            let mut seen_drift_paths: BTreeSet<String> = BTreeSet::new();
            let mut drift_items: Vec<SyncStatusDriftItem> = Vec::new();

            let proj_prefix = ctx.project_root.to_string_lossy();
            for d in &report.drift {
                if let Some(tool) = infer_tool_from_path(&d.path) {
                    if tool != "shared-agents" {
                        affected_tools.insert(tool.to_string());
                    }
                }
                if has_project
                    && (d.kind == "agents_md_drift"
                        || d.kind == "git_exclude_drift"
                        || d.kind == "lockfile_drift"
                        || (!proj_prefix.is_empty() && d.path.starts_with(proj_prefix.as_ref())))
                {
                    affected_scopes.insert("project".to_string());
                } else {
                    affected_scopes.insert("global".to_string());
                }
                seen_drift_paths.insert(d.path.clone());
                if drift_items.len() < MAX_SYNC_STATUS_DRIFT_ITEMS {
                    drift_items.push(SyncStatusDriftItem {
                        kind: d.kind.clone(),
                        path: d.path.clone(),
                        detail: d.detail.clone(),
                    });
                }
            }
            for act in &report.actions {
                if act.action != "unchanged" {
                    changed_actions += 1;
                    affected_scopes.insert(act.scope.as_str().to_string());
                    if act.owner_tools.is_empty() {
                        affected_tools.insert(act.primary_tool.as_str().to_string());
                    } else {
                        for t in &act.owner_tools {
                            affected_tools.insert(t.as_str().to_string());
                        }
                    }
                    let path_str = act.target_path.to_string_lossy().into_owned();
                    if seen_drift_paths.insert(path_str.clone())
                        && drift_items.len() < MAX_SYNC_STATUS_DRIFT_ITEMS
                    {
                        drift_items.push(SyncStatusDriftItem {
                            kind: act.action.clone(),
                            path: path_str,
                            detail: format!(
                                "Pending {} for '{}' ({})",
                                act.action,
                                act.artifact_name,
                                act.primary_tool.as_str()
                            ),
                        });
                    }
                }
            }
            let drift_count = report.drift.len();
            let pending_changes = drift_count.max(changed_actions);
            let in_sync = report.in_sync && pending_changes == 0;

            let payload = SyncStatusResponse {
                in_sync,
                pending_changes,
                drift_count,
                affected_tools: affected_tools.into_iter().collect(),
                affected_scopes: affected_scopes.into_iter().collect(),
                drift_items,
                check_error: None,
            };
            if state.current_gen() == cur_gen {
                if let Ok(val) = serde_json::to_value(&payload) {
                    if let Ok(mut guard) = state.cache.write() {
                        guard.sync_status =
                            Some((cur_gen, Instant::now(), val, report.warnings.clone()));
                    }
                }
            }
            Ok(HttpPayload::ok_with_meta(
                payload,
                report.warnings,
                Vec::new(),
            ))
        }
        Err(err) => {
            let err_msg = match err.hint() {
                Some(hint) => format!("{err} ({hint})"),
                None => err.to_string(),
            };
            let payload = SyncStatusResponse {
                in_sync: false,
                pending_changes: 0,
                drift_count: 0,
                affected_tools: Vec::new(),
                affected_scopes: Vec::new(),
                drift_items: Vec::new(),
                check_error: Some(err_msg.clone()),
            };
            Ok(HttpPayload::ok_with_meta(
                payload,
                vec![err_msg],
                Vec::new(),
            ))
        }
    }
}
fn api_seamless_sync(ctx: &CliContext) -> Result<HttpPayload> {
    let report = seamless_sync_impl(ctx)?;
    let warnings = report.warnings.clone();
    Ok(HttpPayload::ok_with_meta(report, warnings, Vec::new()))
}
#[derive(Debug, Serialize)]
struct BatchAdoptFailure {
    target: String,
    error: String,
}
fn api_system_pick_folder(request: &mut Request) -> Result<HttpPayload> {
    let _: serde_json::Value = read_json_body(request)?;

    #[cfg(target_os = "macos")]
    {
        let output = Command::new("osascript")
            .args([
                "-e",
                "POSIX path of (choose folder with prompt \"选择要导入的技能文件夹\")",
            ])
            .output()
            .map_err(|e| AppError::io_msg(format!("Failed to invoke macOS folder picker: {e}")))?;

        if output.status.success() {
            let raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let cleaned = if raw == "/" {
                raw
            } else {
                raw.trim_end_matches('/').to_string()
            };
            return Ok(HttpPayload::ok(serde_json::json!({
                "supported": true,
                "cancelled": false,
                "path": cleaned,
            })));
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("-128") || stderr.contains("User canceled") {
            return Ok(HttpPayload::ok(serde_json::json!({
                "supported": true,
                "cancelled": true,
                "path": serde_json::Value::Null,
            })));
        }
        Err(AppError::io_msg(format!(
            "Folder picker failed: {}",
            stderr.trim()
        )))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(HttpPayload::ok(serde_json::json!({
            "supported": false,
            "cancelled": false,
            "path": serde_json::Value::Null,
        })))
    }
}
fn api_library_inspect_source(ctx: &CliContext, body: InspectSourceBody) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let db = StateDb::open(&ctx.paths.state_db())?;
    let report = inspect_source(
        &ctx.paths,
        &ctx.user_home,
        &db,
        &body.source,
        clean_opt_string(body.subpath).as_deref(),
        clean_opt_string(body.git_ref).as_deref(),
    )?;
    let warnings = report.warnings.clone();
    Ok(HttpPayload::ok_with_meta(&report, warnings, Vec::new()))
}
fn api_library_add_batch(ctx: &CliContext, body: AddBatchBody) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let _lock = ProcessLock::acquire_exclusive(&ctx.paths.process_lock_file())?;
    let mut db = StateDb::open(&ctx.paths.state_db())?;
    let res = add_skills_batch(
        &ctx.paths,
        &ctx.user_home,
        &mut db,
        BatchAddOptions {
            source: body.source,
            subpaths: body.subpaths,
            base_subpath: None,
            git_ref: clean_opt_string(body.git_ref),
            overwrite: body.overwrite,
            skip_existing: body.skip_existing,
        },
    )?;
    let warnings = res.warnings.clone();
    Ok(HttpPayload::ok_with_meta(&res, warnings, Vec::new()))
}
fn api_library_adopt_batch(ctx: &CliContext, body: AdoptBatchBody) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let _lock = ProcessLock::acquire_exclusive(&ctx.paths.process_lock_file())?;
    let mut db = StateDb::open(&ctx.paths.state_db())?;

    let mut adopted = Vec::new();
    let mut failed = Vec::new();
    let mut warnings = Vec::new();
    let mut cached_scan: Option<crate::store::ScanReport> = None;

    for raw_target in body.targets {
        let target = raw_target.trim().to_string();
        if target.is_empty() {
            continue;
        }
        let candidate = PathBuf::from(&target);
        let resolved = if candidate.is_dir() {
            Ok(candidate)
        } else {
            if cached_scan.is_none() {
                let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
                let roots = tool_roots_for_home(&ctx.user_home, &global_cfg.custom_tools);
                cached_scan = Some(scan_tools(&ctx.paths, &db, &roots)?);
            }
            let scan = cached_scan.as_ref().expect("populated");
            let matches: Vec<_> = scan
                .discovered
                .iter()
                .filter(|s| s.suggested_id == target || s.name == target)
                .collect();
            match matches.len() {
                0 => Err(format!(
                    "No local skill directory or discovered skill matching '{}' was found",
                    target
                )),
                1 => Ok(matches[0].canonical_path.clone()),
                _ => Err(format!(
                    "Multiple discovered skills match '{}'; pass an explicit path",
                    target
                )),
            }
        };

        match resolved {
            Ok(dir) => match adopt_skill(&ctx.paths, &mut db, &dir, None, body.overwrite) {
                Ok(res) => {
                    warnings.extend(res.warnings.clone());
                    adopted.push(res);
                }
                Err(err) => {
                    failed.push(BatchAdoptFailure {
                        target,
                        error: err.to_string(),
                    });
                }
            },
            Err(error) => {
                failed.push(BatchAdoptFailure { target, error });
            }
        }
    }
    Ok(HttpPayload::ok_with_meta(
        serde_json::json!({
            "adopted": adopted,
            "failed": failed,
        }),
        warnings,
        Vec::new(),
    ))
}
#[derive(Debug, Serialize)]
struct SkillSceneMountRef {
    scene_id: String,
    scope: String,
    mount: SceneMountMode,
    resolved_mode: String,
}
#[derive(Debug, Serialize)]
struct SkillMountsInfo {
    direct_scopes: Vec<String>,
    scenes: Vec<SkillSceneMountRef>,
}
#[derive(Debug, Serialize)]
struct LibrarySkillItem {
    #[serde(flatten)]
    record: crate::store::SkillRecord,
    script_files: Vec<String>,
    mounts: SkillMountsInfo,
}
fn resolve_member_mount_mode(
    is_pure: bool,
    is_direct: bool,
    mount: SceneMountMode,
    policy: Option<Tier1CapabilityPolicy>,
) -> &'static str {
    if is_direct {
        return "direct_reference";
    }
    match mount {
        SceneMountMode::Stub => "stub",
        SceneMountMode::Inline => {
            if !is_pure && policy.is_some() {
                "blocked"
            } else {
                "inline"
            }
        }
        SceneMountMode::Auto => {
            if is_pure {
                "inline"
            } else {
                match policy {
                    Some(Tier1CapabilityPolicy::Stub) => "stub",
                    Some(Tier1CapabilityPolicy::Block) => "blocked",
                    None => "inline",
                }
            }
        }
    }
}
fn compute_skill_mounts(
    skill_id: &str,
    is_pure: bool,
    global_cfg: &GlobalConfig,
    project_cfg: Option<&ProjectConfig>,
) -> SkillMountsInfo {
    let mut direct_scopes = Vec::new();
    let mut scenes = Vec::new();
    let policy = global_cfg.defaults.budget_guard.effective_tier1_policy();

    let is_global_direct = global_cfg.direct.iter().any(|d| d.id == skill_id);
    if is_global_direct {
        direct_scopes.push("global".to_string());
    }
    for (scene_id, sc) in &global_cfg.scenes {
        if let Some(member) = sc.skills.iter().find(|m| m.id == skill_id) {
            let resolved_mode =
                resolve_member_mount_mode(is_pure, is_global_direct, member.mount, policy);
            scenes.push(SkillSceneMountRef {
                scene_id: scene_id.clone(),
                scope: "global".to_string(),
                mount: member.mount,
                resolved_mode: resolved_mode.to_string(),
            });
        }
    }
    if let Some(proj) = project_cfg {
        let is_proj_direct = proj.direct.add.iter().any(|d| d.id == skill_id)
            && !proj.direct.exclude.iter().any(|ex| ex == skill_id);
        if is_proj_direct {
            direct_scopes.push("project".to_string());
        }
        for (scene_id, patch) in &proj.scenes {
            if let Some(member) = patch.add.iter().find(|m| m.id == skill_id) {
                let resolved_mode =
                    resolve_member_mount_mode(is_pure, is_proj_direct, member.mount, policy);
                scenes.push(SkillSceneMountRef {
                    scene_id: scene_id.clone(),
                    scope: "project".to_string(),
                    mount: member.mount,
                    resolved_mode: resolved_mode.to_string(),
                });
            }
        }
    }
    SkillMountsInfo {
        direct_scopes,
        scenes,
    }
}
fn api_library_list(ctx: &CliContext) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let db = StateDb::open(&ctx.paths.state_db())?;
    let records = list_skills(&db, &ListSkillsFilter::default())?;
    let update_statuses = db.list_skill_update_statuses()?;
    let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let project_cfg = if ctx.project_root.join(".skillscene.yaml").is_file() {
        ProjectConfig::load_with_local(&ctx.project_root)
            .ok()
            .map(|l| l.config)
    } else {
        None
    };

    let items: Vec<serde_json::Value> = records
        .into_iter()
        .map(|rec| {
            let is_pure = rec.capabilities.is_empty()
                || (rec.capabilities.len() == 1
                    && rec.capabilities[0] == SkillCapability::PureKnowledge);
            let script_files: Vec<String> = rec
                .resource_files
                .iter()
                .filter(|f| f.starts_with("scripts/"))
                .cloned()
                .collect();
            let mounts = compute_skill_mounts(&rec.id, is_pure, &global_cfg, project_cfg.as_ref());
            let upd = update_statuses.get(&rec.id).cloned();
            let mut val = serde_json::to_value(LibrarySkillItem {
                record: rec,
                script_files,
                mounts,
            })
            .unwrap_or_default();
            if let Some(obj) = val.as_object_mut() {
                obj.insert(
                    "update_status".to_string(),
                    serde_json::to_value(upd).unwrap_or(serde_json::Value::Null),
                );
            }
            val
        })
        .collect();

    Ok(HttpPayload::ok(serde_json::json!({
        "total": items.len(),
        "skills": items,
    })))
}
fn api_library_create_manual(ctx: &CliContext, body: CreateManualSkillBody) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let installed = {
        let _lock = ProcessLock::acquire_exclusive(&ctx.paths.process_lock_file())?;
        let mut db = StateDb::open(&ctx.paths.state_db())?;
        create_manual_skill(
            &ctx.paths,
            &mut db,
            CreateManualSkillInput {
                id: clean_opt_string(body.id),
                name: body.name,
                description: body.description,
                body: body.body,
                raw_skill_md: body.raw_skill_md,
                overwrite: body.overwrite,
            },
        )?
    };

    let skill_id = installed.record.id.clone();
    if body.enable_direct || !body.scenes.is_empty() {
        let _ = set_skill_placement_impl(
            ctx,
            &skill_id,
            Some(body.enable_direct),
            if body.scenes.is_empty() {
                None
            } else {
                Some(body.scenes)
            },
            SingleScopeArg::Global,
        )?;
    }
    let (synced, sync_error) = run_web_auto_sync(ctx, body.auto_sync);
    let mut warnings = Vec::new();
    let mut payload = serde_json::json!({
        "record": installed.record,
    });
    attach_web_sync_fields(&mut payload, &mut warnings, synced, sync_error);

    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn api_library_edit_content(
    ctx: &CliContext,
    skill_id: &str,
    body: EditSkillContentBody,
) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let res_edit = body
        .resource_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .zip(body.resource_content.as_deref());

    let updated = {
        let _lock = ProcessLock::acquire_exclusive(&ctx.paths.process_lock_file())?;
        let mut db = StateDb::open(&ctx.paths.state_db())?;
        edit_skill_content(
            &ctx.paths,
            &mut db,
            skill_id,
            body.name.as_deref(),
            body.description.as_deref(),
            body.body.as_deref(),
            body.raw_skill_md.as_deref(),
            res_edit,
        )?
    };

    let (synced, sync_error) = run_web_auto_sync(ctx, body.auto_sync);
    let mut warnings = Vec::new();
    let mut payload = serde_json::json!({
        "record": updated.record,
    });
    attach_web_sync_fields(&mut payload, &mut warnings, synced, sync_error);

    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn api_library_set_placement(
    ctx: &CliContext,
    skill_id: &str,
    body: PlacementBody,
) -> Result<HttpPayload> {
    let scope = parse_single_scope(body.scope.as_deref())?;
    let res = set_skill_placement_impl(ctx, skill_id, body.direct, body.scenes, scope)?;
    let (synced, sync_error) = run_web_auto_sync(ctx, body.auto_sync);
    let mut warnings = res.warnings.clone();
    let mut payload = serde_json::json!({
        "placement": res,
    });
    attach_web_sync_fields(&mut payload, &mut warnings, synced, sync_error);
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn api_library_detail(ctx: &CliContext, skill_id: &str) -> Result<HttpPayload> {
    validate_skill_id(skill_id)?;
    ctx.paths.ensure_layout()?;
    let db = StateDb::open(&ctx.paths.state_db())?;
    let record = db
        .get_skill(skill_id)?
        .ok_or_else(|| AppError::not_found(format!("Skill '{}' not found in library", skill_id)))?;
    let skill_dir = ctx.paths.skill_dir(skill_id);
    if !skill_dir.is_dir() {
        return Err(AppError::not_found(format!(
            "Skill directory missing for '{}': {}",
            skill_id,
            skill_dir.display()
        )));
    }
    let (analysis, warnings) = scan_skill_dir_lenient(&skill_dir)?;
    let raw_skill_md = find_skill_md_file(&skill_dir)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    let (parsed, _) = parse_skill_md_lenient(&raw_skill_md);

    let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let project_cfg = if ctx.project_root.join(".skillscene.yaml").is_file() {
        ProjectConfig::load_with_local(&ctx.project_root)
            .ok()
            .map(|l| l.config)
    } else {
        None
    };
    let is_pure = analysis.capabilities.is_empty()
        || (analysis.capabilities.len() == 1
            && analysis.capabilities[0] == SkillCapability::PureKnowledge);
    let mounts = compute_skill_mounts(skill_id, is_pure, &global_cfg, project_cfg.as_ref());

    let file_entries: Vec<serde_json::Value> = analysis
        .resource_files
        .iter()
        .map(|rel| {
            let full = skill_dir.join(rel);
            let size_bytes = std::fs::metadata(&full).map(|m| m.len()).unwrap_or(0);
            let (kind, editable) = classify_skill_file_kind(rel);
            serde_json::json!({
                "path": rel,
                "size_bytes": size_bytes,
                "kind": kind,
                "editable": editable,
            })
        })
        .collect();

    let payload = serde_json::json!({
        "record": record,
        "analysis": analysis,
        "raw_skill_md": raw_skill_md,
        "body": parsed.body,
        "frontmatter": parsed.frontmatter,
        "note": record.note,
        "note_updated_at": record.note_updated_at,
        "script_files": analysis.script_files,
        "resource_files": analysis.resource_files,
        "file_entries": file_entries,
        "mounts": mounts,
        "skill_root": skill_dir.canonicalize().unwrap_or(skill_dir).to_string_lossy().into_owned(),
    });
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn classify_skill_file_kind(rel_path: &str) -> (&'static str, bool) {
    let lower = rel_path.to_ascii_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    if !lower.contains('.') {
        let base = lower.rsplit('/').next().unwrap_or(&lower);
        if matches!(
            base,
            "license" | "makefile" | "dockerfile" | "readme" | "changelog" | "authors" | "notice"
        ) {
            return ("text", true);
        }
        return ("binary", false);
    }
    match ext {
        "md" | "mdx" | "markdown" => ("markdown", true),
        "txt" | "json" | "jsonc" | "yaml" | "yml" | "toml" | "xml" | "csv" | "tsv" | "ini"
        | "cfg" | "conf" | "env" | "gitignore" | "editorconfig" | "sh" | "bash" | "zsh"
        | "fish" | "ps1" | "bat" | "cmd" | "py" | "rb" | "pl" | "lua" | "js" | "jsx" | "mjs"
        | "cjs" | "ts" | "tsx" | "mts" | "cts" | "rs" | "go" | "java" | "kt" | "swift" | "c"
        | "h" | "cpp" | "hpp" | "cs" | "php" | "css" | "scss" | "less" | "html" | "htm" | "sql"
        | "graphql" | "gql" | "proto" | "ink" | "gd" | "ron" | "nix" => ("text", true),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "ico" | "bmp" | "avif" => {
            ("image", false)
        }
        "ttf" | "otf" | "woff" | "woff2" => ("font", false),
        _ => ("binary", false),
    }
}
fn raw_file_content_type(rel_path: &str) -> &'static str {
    let lower = rel_path.to_ascii_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "pdf" => "application/pdf",
        "json" => "application/json; charset=utf-8",
        "md" | "txt" | "yaml" | "yml" | "toml" | "xml" | "csv" | "js" | "ts" | "py" | "sh"
        | "rs" | "css" | "html" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
fn api_library_raw_file(
    ctx: &CliContext,
    skill_id: &str,
    query: &BTreeMap<String, String>,
) -> Result<HttpPayload> {
    validate_skill_id(skill_id)?;
    let rel = query
        .get("path")
        .or_else(|| query.get("resource"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::invalid_config("Missing required 'path' query parameter"))?;

    if rel.starts_with('/') || rel.starts_with('\\') || rel.contains("..") {
        return Err(AppError::invalid_config(
            "Invalid relative file path inside skill directory",
        ));
    }

    let skill_dir = ctx.paths.skill_dir(skill_id);
    if !skill_dir.is_dir() {
        return Err(AppError::not_found(format!(
            "Skill '{}' not found in library",
            skill_id
        )));
    }
    let canonical_root = skill_dir.canonicalize()?;
    let target = skill_dir.join(rel);
    if !target.is_file() {
        return Err(AppError::not_found(format!(
            "Resource '{}' not found in skill '{}'",
            rel, skill_id
        )));
    }
    let canonical_target = target.canonicalize()?;
    if !canonical_target.starts_with(&canonical_root) {
        return Err(AppError::invalid_config(
            "Resource path escapes skill root directory",
        ));
    }
    let meta = std::fs::metadata(&canonical_target)?;
    const MAX_RAW_FILE_BYTES: u64 = 25 * 1024 * 1024;
    if meta.len() > MAX_RAW_FILE_BYTES {
        return Err(AppError::invalid_config(
            "File exceeds 25 MB preview limit",
        ));
    }
    let bytes = std::fs::read(&canonical_target)?;
    let content_type = raw_file_content_type(rel);
    let csp = if content_type == "image/svg+xml" {
        Some("sandbox; default-src 'none'; style-src 'unsafe-inline'")
    } else {
        None
    };
    Ok(HttpPayload::static_asset(content_type, bytes, csp))
}
fn api_library_detach_source(ctx: &CliContext, skill_id: &str) -> Result<HttpPayload> {
    validate_skill_id(skill_id)?;
    ctx.paths.ensure_layout()?;
    let _lock = ProcessLock::acquire_exclusive(&ctx.paths.process_lock_file())?;
    let db = StateDb::open(&ctx.paths.state_db())?;
    let record = db.detach_skill_source(skill_id)?;
    Ok(HttpPayload::ok(serde_json::json!({
        "skill_id": skill_id,
        "record": record,
    })))
}
fn api_library_set_note(
    ctx: &CliContext,
    skill_id: &str,
    note: Option<String>,
) -> Result<HttpPayload> {
    validate_skill_id(skill_id)?;
    ctx.paths.ensure_layout()?;
    let _lock = ProcessLock::acquire_exclusive(&ctx.paths.process_lock_file())?;
    let db = StateDb::open(&ctx.paths.state_db())?;
    let res = set_skill_note(&db, skill_id, note.as_deref().unwrap_or(""))?;
    Ok(HttpPayload::ok(res))
}
fn api_config(ctx: &CliContext) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let global = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let has_project = ctx.project_root.join(".skillscene.yaml").is_file();
    let (project, has_local_override, warnings) = if has_project {
        match ProjectConfig::load_with_local(&ctx.project_root) {
            Ok(loaded) => (
                Some(loaded.config),
                loaded.has_local_override,
                loaded.warnings,
            ),
            Err(err) => (
                None,
                false,
                vec![format!("Project config could not be loaded: {}", err)],
            ),
        }
    } else {
        (None, false, Vec::new())
    };

    let registry = ToolRegistry::with_custom(&global.custom_tools);
    let available_tools: Vec<serde_json::Value> = registry
        .list_with_detection(&ctx.user_home, None, false)
        .into_iter()
        .map(|a| {
            let global_display =
                if a.global_skills_dir.starts_with('/') || a.global_skills_dir.starts_with("~/") {
                    a.global_skills_dir.clone()
                } else {
                    format!("~/{}", a.global_skills_dir)
                };
            serde_json::json!({
                "key": a.key,
                "display_name": a.display_name,
                "category": a.category,
                "is_custom": a.is_custom,
                "detected": a.detected,
                "global_rel_dir": global_display,
                "project_native_rel_dir": a.project_skills_dir.unwrap_or_default(),
                "supports_shared_agents_dir": a.supports_shared_agents_dir,
                "supports_symlink": a.supports_symlink,
            })
        })
        .collect();

    let payload = serde_json::json!({
        "project_root": ctx.project_root.to_string_lossy().into_owned(),
        "has_project": has_project,
        "has_local_override": has_local_override,
        "global": global,
        "project": project,
        "available_tools": available_tools,
    });
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn api_tools_list(
    ctx: &CliContext,
    query: &BTreeMap<String, String>,
    state: &ServerState,
) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let category = match query
        .get("category")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
    {
        Some(raw) => Some(raw.parse::<ToolCategory>()?),
        None => None,
    };
    let detected_only = query
        .get("detected")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    if category.is_none() && !detected_only {
        let out = get_cached_tools_list(ctx, state)?;
        return Ok(HttpPayload::ok(out));
    }
    let out = list_tools_impl(ctx, category, detected_only)?;
    Ok(HttpPayload::ok(out))
}
fn api_discover_popular(
    ctx: &CliContext,
    query: &BTreeMap<String, String>,
    state: &ServerState,
) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let page = query
        .get("page")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let db = StateDb::open(&ctx.paths.state_db())?;
    let installed: BTreeSet<String> = list_skills(&db, &ListSkillsFilter::default())?
        .into_iter()
        .map(|s| s.id)
        .collect();

    let mut data = if let Ok(guard) = state.cache.read() {
        guard
            .discover_popular
            .get(&page)
            .filter(|(ts, _)| ts.elapsed().as_secs() < DISCOVER_POPULAR_TTL_SECS)
            .map(|(_, p)| p.clone())
    } else {
        None
    };

    if data.is_none() {
        let fetched = fetch_skillssh_popular(page, &installed)?;
        if let Ok(mut guard) = state.cache.write() {
            guard
                .discover_popular
                .insert(page, (Instant::now(), fetched.clone()));
        }
        data = Some(fetched);
    }
    let mut page_data = data.expect("populated");
    for item in &mut page_data.skills {
        item.installed = installed.contains(&item.skill_id) || installed.contains(&item.name);
    }
    Ok(HttpPayload::ok(page_data))
}
fn api_discover_search(
    ctx: &CliContext,
    query: &BTreeMap<String, String>,
    state: &ServerState,
) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let q = query.get("q").map(String::as_str).unwrap_or("").trim();
    if q.is_empty() {
        return api_discover_popular(ctx, query, state);
    }
    let limit = query
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(30)
        .clamp(1, 60);
    let cache_key = format!("{}::{}", q.to_ascii_lowercase(), limit);

    let db = StateDb::open(&ctx.paths.state_db())?;
    let installed: BTreeSet<String> = list_skills(&db, &ListSkillsFilter::default())?
        .into_iter()
        .map(|s| s.id)
        .collect();

    let mut data = if let Ok(guard) = state.cache.read() {
        guard
            .discover_search
            .get(&cache_key)
            .filter(|(ts, _)| ts.elapsed().as_secs() < DISCOVER_SEARCH_TTL_SECS)
            .map(|(_, p)| p.clone())
    } else {
        None
    };

    if data.is_none() {
        let fetched = search_skillssh(q, limit, &installed)?;
        if let Ok(mut guard) = state.cache.write() {
            guard
                .discover_search
                .insert(cache_key, (Instant::now(), fetched.clone()));
        }
        data = Some(fetched);
    }
    let mut page_data = data.expect("populated");
    for item in &mut page_data.skills {
        item.installed = installed.contains(&item.skill_id) || installed.contains(&item.name);
    }
    Ok(HttpPayload::ok(page_data))
}
fn api_discover_preview(
    ctx: &CliContext,
    query: &BTreeMap<String, String>,
    state: &ServerState,
) -> Result<HttpPayload> {
    let source = query.get("source").map(String::as_str).unwrap_or("").trim();
    let skill_id = query
        .get("skill_id")
        .or_else(|| query.get("skillId"))
        .map(String::as_str)
        .unwrap_or("")
        .trim();

    // 1. Instant local store preview if already installed on disk (< 1ms)
    if !skill_id.is_empty() && validate_skill_id(skill_id).is_ok() {
        let local_dir = ctx.paths.skill_dir(skill_id);
        if let Some(skill_md_path) = find_skill_md_file(&local_dir) {
            if let Ok(raw_md) = std::fs::read_to_string(skill_md_path) {
                let (parsed, _) = parse_skill_md_lenient(&raw_md);
                let repo_url = crate::store::resolve_skillssh_repo_url(source)
                    .unwrap_or_else(|_| format!("https://github.com/{source}"));
                return Ok(HttpPayload::ok(RemoteSkillPreview {
                    source: source.to_string(),
                    skill_id: skill_id.to_string(),
                    repo_url,
                    subpath: None,
                    name: parsed
                        .frontmatter
                        .name
                        .unwrap_or_else(|| skill_id.to_string()),
                    description: parsed.frontmatter.description.unwrap_or_default(),
                    body: parsed.body,
                    raw_skill_md: raw_md,
                }));
            }
        }
    }

    // 2. Check in-memory preview cache (10 min TTL)
    let cache_key = format!("{}::{}", source.to_ascii_lowercase(), skill_id.to_ascii_lowercase());
    if let Ok(guard) = state.cache.read() {
        if let Some((ts, ref cached)) = guard.discover_preview.get(&cache_key) {
            if ts.elapsed().as_secs() < DISCOVER_PREVIEW_TTL_SECS {
                return Ok(HttpPayload::ok(cached));
            }
        }
    }

    // 3. Fetch remote preview (honoring configured GitHub mirror + parallel raw probe + sparse git fallback)
    let db_mirror = StateDb::open(&ctx.paths.state_db())
        .ok()
        .and_then(|db| db.get_app_settings().ok())
        .and_then(|s| s.github_mirror);
    let mirror = resolve_github_mirror(db_mirror.as_deref());
    let preview = fetch_skillssh_preview_with_mirror(source, skill_id, mirror.as_deref())?;
    if let Ok(mut guard) = state.cache.write() {
        guard
            .discover_preview
            .insert(cache_key, (Instant::now(), preview.clone()));
    }
    Ok(HttpPayload::ok(preview))
}
fn api_discover_install(ctx: &CliContext, body: DiscoverInstallBody) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let installed = {
        let _lock = ProcessLock::acquire_exclusive(&ctx.paths.process_lock_file())?;
        let mut db = StateDb::open(&ctx.paths.state_db())?;
        install_from_skillssh(
            &ctx.paths,
            &mut db,
            &body.source,
            &body.skill_id,
            body.overwrite,
        )?
    };

    let skill_id = installed.record.id.clone();
    if body.enable_direct || !body.scenes.is_empty() {
        let _ = set_skill_placement_impl(
            ctx,
            &skill_id,
            Some(body.enable_direct),
            if body.scenes.is_empty() {
                None
            } else {
                Some(body.scenes)
            },
            SingleScopeArg::Global,
        )?;
    }
    let (synced, sync_error) = run_web_auto_sync(ctx, body.auto_sync);
    let mut warnings = Vec::new();
    let mut payload = serde_json::json!({
        "record": installed.record,
    });
    attach_web_sync_fields(&mut payload, &mut warnings, synced, sync_error);

    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn api_updates_status(ctx: &CliContext) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let db = StateDb::open(&ctx.paths.state_db())?;
    let settings = db.get_app_settings()?;
    let statuses: Vec<SkillUpdateStatusRecord> =
        db.list_skill_update_statuses()?.into_values().collect();
    let outdated_count = statuses.iter().filter(|s| s.update_available).count();
    Ok(HttpPayload::ok(serde_json::json!({
        "last_checked_at": settings.last_update_check_at,
        "outdated_count": outdated_count,
        "statuses": statuses,
    })))
}
fn api_updates_check(ctx: &CliContext, body: CheckUpdatesBody) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let db = StateDb::open(&ctx.paths.state_db())?;
    let report = check_all_skill_updates(&ctx.paths, &db)?;
    let settings = db.get_app_settings()?;

    let mut auto_applied = None;
    let mut synced = false;
    let mut sync_error = None;
    if body.auto_apply_if_enabled && settings.auto_update && report.outdated_count > 0 {
        let outdated_ids: Vec<String> = report
            .skills
            .iter()
            .filter(|s| s.update_available)
            .map(|s| s.skill_id.clone())
            .collect();
        let batch = {
            let _lock = ProcessLock::acquire_exclusive(&ctx.paths.process_lock_file())?;
            let mut wdb = StateDb::open(&ctx.paths.state_db())?;
            apply_skill_updates_batch(&ctx.paths, &mut wdb, Some(&outdated_ids), true)?
        };
        if !batch.updated.is_empty() && settings.auto_sync {
            let (ok, err) = run_web_auto_sync(ctx, true);
            synced = ok;
            sync_error = err;
        }
        auto_applied = Some(batch);
    }
    let mut warnings = Vec::new();
    let mut payload = serde_json::json!({
        "report": report,
        "auto_applied": auto_applied,
    });
    attach_web_sync_fields(&mut payload, &mut warnings, synced, sync_error);
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn api_updates_apply(ctx: &CliContext, body: ApplyUpdatesBody) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let batch = {
        let _lock = ProcessLock::acquire_exclusive(&ctx.paths.process_lock_file())?;
        let mut db = StateDb::open(&ctx.paths.state_db())?;
        apply_skill_updates_batch(
            &ctx.paths,
            &mut db,
            body.skill_ids.as_deref(),
            body.allow_removals,
        )?
    };
    let (synced, sync_error) = run_web_auto_sync(ctx, body.auto_sync && !batch.updated.is_empty());
    let mut warnings = batch.warnings.clone();
    let mut payload = serde_json::json!({
        "result": batch,
    });
    attach_web_sync_fields(&mut payload, &mut warnings, synced, sync_error);
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn api_settings_get(ctx: &CliContext) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let db = StateDb::open(&ctx.paths.state_db())?;
    let settings = db.get_app_settings()?;
    Ok(HttpPayload::ok(settings))
}
fn api_settings_put(ctx: &CliContext, body: UpdateSettingsBody) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let db = StateDb::open(&ctx.paths.state_db())?;
    let mut settings: AppSettings = db.get_app_settings()?;
    if let Some(lang) = body.ui_lang {
        settings.ui_lang = lang;
    }
    if let Some(ml) = body.meta_skill_lang {
        settings.meta_skill_lang = ml;
    }
    if let Some(v) = body.auto_sync {
        settings.auto_sync = v;
    }
    if let Some(v) = body.auto_check_updates {
        settings.auto_check_updates = v;
    }
    if let Some(v) = body.auto_update {
        settings.auto_update = v;
    }
    if let Some(hours) = body.update_interval_hours {
        settings.update_interval_hours = validate_update_interval_hours(hours)?;
    }
    if let Some(raw_mirror) = body.github_mirror {
        settings.github_mirror = validate_github_mirror(&raw_mirror)?;
    }
    if let Some(theme) = body.theme {
        settings.theme = theme;
    }
    db.save_app_settings(&settings)?;
    Ok(HttpPayload::ok(settings))
}
fn api_self_update_check(
    ctx: &CliContext,
    query: &BTreeMap<String, String>,
) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let force = query
        .get("force")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let db = StateDb::open(&ctx.paths.state_db())?;
    let status = check_cli_update_cached(
        &db,
        env!("CARGO_PKG_VERSION"),
        &UpgradeEndpoints::default(),
        force,
    )?;
    Ok(HttpPayload::ok(status))
}
fn api_self_update_apply(ctx: &CliContext) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let target = detect_release_target()?;
    let (report, warnings, next_actions) = execute_upgrade(
        ctx,
        &UpgradeArgs {
            check: false,
            version: None,
            force: false,
            no_meta_skill: false,
        },
        env!("CARGO_PKG_VERSION"),
        target,
        &UpgradeEndpoints::default(),
    )?;
    Ok(HttpPayload::ok_with_meta(report, warnings, next_actions))
}
fn api_schedule_get(ctx: &CliContext) -> Result<HttpPayload> {
    let status = get_schedule_status(ctx)?;
    Ok(HttpPayload::ok(status))
}
fn api_schedule_put(ctx: &CliContext, body: UpdateScheduleBody) -> Result<HttpPayload> {
    let status = if body.enabled {
        enable_schedule(ctx, body.interval_hours, body.allow_removals)?
    } else {
        disable_schedule(ctx)?
    };
    Ok(HttpPayload::ok(status))
}
fn api_schedule_run_now(ctx: &CliContext, body: ScheduleRunNowBody) -> Result<HttpPayload> {
    let report = run_background_update_cycle(
        ctx,
        &UpgradeEndpoints::default(),
        body.allow_removals,
        true,
        true,
    )?;
    let mut warnings = Vec::new();
    if let Some(ref err) = report.sync_error {
        warnings.push(format!("Auto-sync failed: {err}"));
    }
    Ok(HttpPayload::ok_with_meta(report, warnings, Vec::new()))
}
fn api_meta_skill_preview(query: &BTreeMap<String, String>) -> Result<HttpPayload> {
    let lang = query.get("lang").map(String::as_str).unwrap_or("zh-CN");
    let (code, content) = bundled_meta_skill_for_lang(lang);
    Ok(HttpPayload::ok(serde_json::json!({
        "lang": code,
        "content": content,
    })))
}
fn api_meta_skill_sync_lang(ctx: &CliContext, body: SyncMetaLangBody) -> Result<HttpPayload> {
    let (norm_lang, synced, sync_error) = set_meta_skill_lang_impl(ctx, &body.lang, body.auto_sync)?;
    let mut warnings = Vec::new();
    let mut payload = serde_json::json!({
        "lang": norm_lang,
    });
    attach_web_sync_fields(&mut payload, &mut warnings, synced, sync_error);
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn api_project_subdirs_get(ctx: &CliContext) -> Result<HttpPayload> {
    let info = discover_project_subdirs_impl(ctx)?;
    Ok(HttpPayload::ok(info))
}
fn api_project_subdirs_put(ctx: &CliContext, body: SetProjectSubdirsBody) -> Result<HttpPayload> {
    let (info, mut warnings) = set_project_subdirs_impl(ctx, body.subdir_mode, body.rules)?;
    let (synced, sync_error) = run_web_auto_sync(ctx, body.auto_sync);
    let mut payload = serde_json::json!({
        "subdirs": info,
    });
    attach_web_sync_fields(&mut payload, &mut warnings, synced, sync_error);
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn api_tools_set_targets(ctx: &CliContext, body: SetTargetsBody) -> Result<HttpPayload> {
    let scope = parse_single_scope(body.scope.as_deref())?;
    let mut parsed_targets = Vec::with_capacity(body.targets.len());
    for raw in body.targets {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        parsed_targets.push(ToolTarget::parse(trimmed)?);
    }
    let out = set_targets_impl(ctx, &parsed_targets, scope)?;
    Ok(HttpPayload::ok(out))
}
fn api_tools_add_custom(ctx: &CliContext, body: AddCustomToolBody) -> Result<HttpPayload> {
    let cfg = CustomToolConfig {
        display_name: body.display_name.trim().to_string(),
        global_skills_dir: body.global_skills_dir.trim().to_string(),
        project_skills_dir: clean_opt_string(body.project_skills_dir),
        category: body.category.unwrap_or(ToolCategory::Custom),
        supports_symlink: body.supports_symlink.unwrap_or(true),
    };
    let out = add_custom_tool_impl(ctx, body.key.trim(), cfg)?;
    Ok(HttpPayload::ok(out))
}
fn api_tools_remove_custom(ctx: &CliContext, key: &str) -> Result<HttpPayload> {
    let (out, warnings) = remove_custom_tool_impl(ctx, key.trim())?;
    Ok(HttpPayload::ok_with_meta(out, warnings, Vec::new()))
}
fn api_direct_promote(ctx: &CliContext, body: PromoteBody) -> Result<HttpPayload> {
    let scope = parse_single_scope(body.scope.as_deref())?;
    let (to, scene) = match body.to.as_deref().map(str::trim) {
        None | Some("") | Some("tier0") => (PromoteTierArg::Tier0, clean_opt_string(body.scene)),
        Some("tier1") => (PromoteTierArg::Tier1, clean_opt_string(body.scene)),
        Some(rest) if rest.starts_with("scene:") => (
            PromoteTierArg::Tier1,
            clean_opt_string(Some(rest.trim_start_matches("scene:").to_string())),
        ),
        Some(other) => {
            return Err(AppError::invalid_config(format!(
                "Invalid promote target '{}'; expected 'tier0', 'tier1', or 'scene:<id>'",
                other
            )));
        }
    };

    let res = promote_skill_impl(
        ctx,
        body.skill_id.trim(),
        to,
        scope,
        clean_opt_string(body.reason),
        scene,
        body.keep_scenes,
    )?;
    let warnings = res.warnings.clone();
    Ok(HttpPayload::ok_with_meta(res, warnings, Vec::new()))
}
fn api_direct_demote(ctx: &CliContext, body: DemoteBody) -> Result<HttpPayload> {
    let scope = parse_single_scope(body.scope.as_deref())?;
    let (to, scene) = match body.to.as_deref().map(str::trim) {
        None | Some("") | Some("tier2") => (DemoteTierArg::Tier2, clean_opt_string(body.scene)),
        Some("tier1") => (DemoteTierArg::Tier1, clean_opt_string(body.scene)),
        Some(rest) if rest.starts_with("scene:") => (
            DemoteTierArg::Tier1,
            clean_opt_string(Some(rest.trim_start_matches("scene:").to_string())),
        ),
        Some(other) => {
            return Err(AppError::invalid_config(format!(
                "Invalid demote target '{}'; expected 'tier2', 'tier1', or 'scene:<id>'",
                other
            )));
        }
    };

    let res = demote_skill_impl(ctx, body.skill_id.trim(), to, scope, scene)?;
    let warnings = res.warnings.clone();
    Ok(HttpPayload::ok_with_meta(res, warnings, Vec::new()))
}
fn api_scene_create(ctx: &CliContext, body: CreateSceneBody) -> Result<HttpPayload> {
    let scope = parse_single_scope(body.scope.as_deref())?;
    let trigger = SceneTrigger {
        mode: body.mode,
        description: body.description.trim().to_string(),
        not_for: clean_opt_string(body.not_for),
    };
    let (snapshot_id, warnings) = create_scene_impl(ctx, body.id.trim(), trigger, scope)?;
    let payload = serde_json::json!({
        "scope": scope.as_str(),
        "scene_id": body.id.trim(),
        "snapshot_id": snapshot_id,
    });
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn api_scene_edit(ctx: &CliContext, scene_id: &str, body: EditSceneBody) -> Result<HttpPayload> {
    let scope = parse_single_scope(body.scope.as_deref())?;
    let (not_for, clear_not_for) = if body.clear_not_for {
        (None, true)
    } else if let Some(ref nf) = body.not_for {
        if nf.trim().is_empty() {
            (None, true)
        } else {
            (Some(nf.trim().to_string()), false)
        }
    } else {
        (None, false)
    };

    let (snapshot_id, warnings) = edit_scene_impl(
        ctx,
        scene_id,
        body.description,
        body.mode,
        not_for,
        clear_not_for,
        scope,
    )?;
    let payload = serde_json::json!({
        "scope": scope.as_str(),
        "scene_id": scene_id,
        "snapshot_id": snapshot_id,
    });
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn api_scene_set_enabled(
    ctx: &CliContext,
    scene_id: &str,
    body: ToggleEnabledBody,
) -> Result<HttpPayload> {
    let scope = parse_single_scope(body.scope.as_deref())?;
    let (snapshot_id, mut warnings) = set_scene_enabled_impl(ctx, scene_id, body.enabled, scope)?;
    let (synced, sync_error) = run_web_auto_sync(ctx, body.auto_sync);
    let mut payload = serde_json::json!({
        "scope": scope.as_str(),
        "scene_id": scene_id,
        "enabled": body.enabled,
        "snapshot_id": snapshot_id,
    });
    attach_web_sync_fields(&mut payload, &mut warnings, synced, sync_error);
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn api_scene_member_set_enabled(
    ctx: &CliContext,
    scene_id: &str,
    skill_id: &str,
    body: ToggleEnabledBody,
) -> Result<HttpPayload> {
    let scope = parse_single_scope(body.scope.as_deref())?;
    let (snapshot_id, mut warnings) =
        set_scene_member_enabled_impl(ctx, scene_id, skill_id, body.enabled, scope)?;
    let (synced, sync_error) = run_web_auto_sync(ctx, body.auto_sync);
    let mut payload = serde_json::json!({
        "scope": scope.as_str(),
        "scene_id": scene_id,
        "skill_id": skill_id,
        "enabled": body.enabled,
        "snapshot_id": snapshot_id,
    });
    attach_web_sync_fields(&mut payload, &mut warnings, synced, sync_error);
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn api_config_set_scene_subdir_policy(
    ctx: &CliContext,
    body: SetGlobalForceSceneSubdirBody,
) -> Result<HttpPayload> {
    let (snapshot_id, mut warnings) =
        set_global_force_scene_subdir_impl(ctx, body.force_scene_subdir)?;
    let (synced, sync_error) = run_web_auto_sync(ctx, body.auto_sync);
    let mut payload = serde_json::json!({
        "force_scene_subdir": body.force_scene_subdir,
        "snapshot_id": snapshot_id,
    });
    attach_web_sync_fields(&mut payload, &mut warnings, synced, sync_error);
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn api_scene_set_force_subdir(
    ctx: &CliContext,
    scene_id: &str,
    body: SetSceneForceSubdirBody,
) -> Result<HttpPayload> {
    let scope = parse_single_scope(body.scope.as_deref())?;
    let (snapshot_id, mut warnings) =
        set_scene_force_subdir_impl(ctx, scene_id, body.force_subdir, scope)?;
    let (synced, sync_error) = run_web_auto_sync(ctx, body.auto_sync);
    let mut payload = serde_json::json!({
        "scope": scope.as_str(),
        "scene_id": scene_id,
        "force_subdir": body.force_subdir,
        "snapshot_id": snapshot_id,
    });
    attach_web_sync_fields(&mut payload, &mut warnings, synced, sync_error);
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn api_scene_member_set_placement(
    ctx: &CliContext,
    scene_id: &str,
    skill_id: &str,
    body: SetSceneMemberPlacementBody,
) -> Result<HttpPayload> {
    let scope = parse_single_scope(body.scope.as_deref())?;
    let (snapshot_id, mut warnings) =
        set_scene_member_placement_impl(ctx, scene_id, skill_id, &body.mode, scope)?;
    let (synced, sync_error) = run_web_auto_sync(ctx, body.auto_sync);
    let mut payload = serde_json::json!({
        "scope": scope.as_str(),
        "scene_id": scene_id,
        "skill_id": skill_id,
        "mode": body.mode,
        "snapshot_id": snapshot_id,
    });
    attach_web_sync_fields(&mut payload, &mut warnings, synced, sync_error);
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn api_scene_add_skill(
    ctx: &CliContext,
    scene_id: &str,
    body: AddSceneSkillBody,
) -> Result<HttpPayload> {
    let scope = parse_single_scope(body.scope.as_deref())?;
    let entry = SceneSkillEntry {
        id: body.skill_id.trim().to_string(),
        enabled: true,
        force_subdir: false,
        role: clean_opt_string(body.role),
        use_when: clean_opt_string(body.use_when),
        note: clean_opt_string(body.note),
        mount: body.mount,
    };
    let (snapshot_id, warnings) = add_skill_to_scene_impl(ctx, scene_id, entry, scope)?;
    let payload = serde_json::json!({
        "scope": scope.as_str(),
        "scene_id": scene_id,
        "skill_id": body.skill_id.trim(),
        "snapshot_id": snapshot_id,
    });
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
#[derive(Debug, Serialize)]
struct WebScenePreview {
    #[serde(flatten)]
    preview: ScenePreview,
    /// Convenience aliases kept in sync with `rendered_skill_md` & `entry_body_bytes`.
    skill_md: String,
    body_bytes: usize,
    stub_entries: Vec<serde_json::Value>,
}
fn api_scene_preview(
    ctx: &CliContext,
    scene_id: &str,
    query: &BTreeMap<String, String>,
) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let db = StateDb::open(&ctx.paths.state_db())?;
    let scope: CompileScope =
        parse_scope_arg(query.get("scope").map(String::as_str).or(Some("global")))?.into();
    let target = match query
        .get("target")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(raw.parse::<ToolTarget>()?),
        None => None,
    };
    let allow_downgrade = query
        .get("allow_downgrade")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let project_root = if scope.includes_project()
        && (scope == CompileScope::Project || ctx.project_root.join(".skillscene.yaml").is_file())
    {
        Some(ctx.project_root.as_path())
    } else {
        None
    };

    let prev = preview_scene(
        &ctx.paths,
        &db,
        &ScenePreviewRequest {
            scene_id,
            scope,
            project_root,
            user_home: &ctx.user_home,
            target,
            allow_downgrade,
        },
    )?;

    let warnings = prev.warnings.clone();
    let skill_md = prev.rendered_skill_md.clone();
    let body_bytes = prev.entry_body_bytes;
    let stub_entries: Vec<serde_json::Value> = prev
        .members
        .iter()
        .filter(|m| m.resolved_mount.as_str() == "stub")
        .map(|m| {
            serde_json::json!({
                "skill_id": m.skill_id,
                "artifact_name": m.skill_id,
                "stub_description": m.stub_description,
            })
        })
        .collect();

    let payload = WebScenePreview {
        preview: prev,
        skill_md,
        body_bytes,
        stub_entries,
    };
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}
fn api_search(ctx: &CliContext, query: &BTreeMap<String, String>) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let db = StateDb::open(&ctx.paths.state_db())?;
    let _ = sync_index(&ctx.paths, &db);
    let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let q = query.get("q").map(String::as_str).unwrap_or("");
    let scene = query
        .get("scene")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let limit = query
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(10)
        .clamp(1, 50);

    let hits = find(&db, Some(&global_cfg), q, scene, limit)?;
    let payload = serde_json::json!({
        "query": q,
        "total": hits.len(),
        "hits": hits,
    });
    Ok(HttpPayload::ok(payload))
}
fn api_load(
    ctx: &CliContext,
    skill_id: &str,
    query: &BTreeMap<String, String>,
) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let db = StateDb::open(&ctx.paths.state_db())?;
    let resource = query
        .get("resource")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let proj_opt = if ctx.project_root.join(".skillscene.yaml").is_file() {
        Some(ctx.project_root.as_path())
    } else {
        None
    };
    let result = load(&ctx.paths, &db, skill_id, resource, proj_opt)?;
    Ok(HttpPayload::ok(result))
}
// ============================================================================
// End-to-End HTTP Integration Tests (100% TempDir & 127.0.0.1:0 Isolated)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::net::TcpStream;
    use std::path::Path;
    use std::time::Duration;
    use tempfile::TempDir;

    struct RawHttpResponse {
        status: u16,
        headers: BTreeMap<String, String>,
        body: String,
    }
    impl RawHttpResponse {
        fn json(&self) -> serde_json::Value {
            serde_json::from_str(&self.body)
                .unwrap_or_else(|e| panic!("Expected JSON body, got error {e}: {}", self.body))
        }
    }
    fn http_request(
        port: u16,
        method: &str,
        path: &str,
        extra_headers: &[(&str, &str)],
        body: Option<&str>,
    ) -> RawHttpResponse {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        let has_host = extra_headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("Host"));
        let body_bytes = body.unwrap_or("").as_bytes();

        let mut req = format!("{method} {path} HTTP/1.1\r\n");
        if !has_host {
            req.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
        }
        req.push_str("Connection: close\r\n");
        if body.is_some() {
            req.push_str("Content-Type: application/json\r\n");
            req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
        }
        for (k, v) in extra_headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");

        stream.write_all(req.as_bytes()).unwrap();
        if !body_bytes.is_empty() {
            stream.write_all(body_bytes).unwrap();
        }
        stream.flush().unwrap();

        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        let header_end = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .unwrap_or_else(|| panic!("Malformed HTTP response ({} bytes)", raw.len()));
        let head = std::str::from_utf8(&raw[..header_end]).expect("utf8 http headers");
        let raw_body_bytes = &raw[header_end + 4..];

        let mut lines = head.split("\r\n");
        let status_line = lines.next().unwrap();
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .expect("status code")
            .parse()
            .expect("numeric status");

        let mut headers = BTreeMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let body_bytes = if headers
            .get("transfer-encoding")
            .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
        {
            decode_chunked_bytes(raw_body_bytes)
        } else {
            raw_body_bytes.to_vec()
        };
        let body = String::from_utf8_lossy(&body_bytes).into_owned();

        RawHttpResponse {
            status,
            headers,
            body,
        }
    }
    fn decode_chunked_bytes(input: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut rest = input;
        while let Some(crlf_pos) = rest.windows(2).position(|w| w == b"\r\n") {
            let size_hex = std::str::from_utf8(&rest[..crlf_pos]).unwrap_or("0");
            let size_hex = size_hex.split(';').next().unwrap_or("0").trim();
            let size = usize::from_str_radix(size_hex, 16).unwrap_or(0);
            let after_size = &rest[crlf_pos + 2..];
            if size == 0 {
                break;
            }
            if after_size.len() < size {
                out.extend_from_slice(after_size);
                break;
            }
            out.extend_from_slice(&after_size[..size]);
            rest = after_size[size..]
                .strip_prefix(b"\r\n")
                .unwrap_or(&after_size[size..]);
        }
        out
    }
    fn create_test_skill(dir: &Path, name: &str, frontmatter: &str, body: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\n{frontmatter}\n---\n{body}\n"),
        )
        .unwrap();
    }
    fn isolated_ctx(tmp: &TempDir) -> CliContext {
        let home = tmp.path().join("ss-home");
        let user_home = tmp.path().join("user-home");
        let project_root = tmp.path().join("workspace");
        fs::create_dir_all(&user_home).unwrap();
        fs::create_dir_all(&project_root).unwrap();
        CliContext {
            paths: crate::store::SkillScenePaths::from_home(home),
            user_home,
            project_root,
            json: true,
            no_sync: true,
        }
    }
    #[test]
    fn static_assets_and_security_guardrails_enforced() {
        let tmp = TempDir::new().unwrap();
        let ctx = isolated_ctx(&tmp);
        let server = start_server(ctx, 0).expect("start server");
        let port = server.port();
        let token = server.csrf_token().to_string();

        // 1. GET /, /styles.css, /app.js return 200 with injected CSRF token & Cache-Control: no-store
        let idx = http_request(port, "GET", "/", &[], None);
        assert_eq!(idx.status, 200);
        assert_eq!(
            idx.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        assert!(!idx.body.contains(CSRF_PLACEHOLDER));
        assert!(idx.body.contains(&token));

        let css = http_request(port, "GET", "/assets/app.css", &[], None);
        assert_eq!(css.status, 200);
        assert!(css
            .headers
            .get("content-type")
            .unwrap()
            .contains("text/css"));
        assert!(css.body.contains("--color-canvas"));

        let js = http_request(port, "GET", "/assets/app.js", &[], None);
        assert_eq!(js.status, 200);
        assert!(js
            .headers
            .get("content-type")
            .unwrap()
            .contains("javascript"));
        assert!(js.body.contains("X-SkillScene-Token"));

        // 2. Missing X-SkillScene-Token on POST -> 403
        let no_tok = http_request(
            port,
            "POST",
            "/api/scenes",
            &[],
            Some(r#"{"id":"x","description":"y"}"#),
        );
        assert_eq!(no_tok.status, 403);
        assert_eq!(no_tok.json()["ok"], false);

        // 3. Wrong X-SkillScene-Token on POST -> 403
        let bad_tok = http_request(
            port,
            "POST",
            "/api/scenes",
            &[("X-SkillScene-Token", "deadbeef")],
            Some(r#"{"id":"x","description":"y"}"#),
        );
        assert_eq!(bad_tok.status, 403);

        // 4. Evil Origin even with valid CSRF token -> 403
        let evil_origin = http_request(
            port,
            "POST",
            "/api/scenes",
            &[
                ("X-SkillScene-Token", token.as_str()),
                ("Origin", "https://evil.example"),
            ],
            Some(r#"{"id":"x","description":"y"}"#),
        );
        assert_eq!(evil_origin.status, 403);

        // 5. Evil Host header (DNS Rebinding) even on GET -> 403
        let evil_host = http_request(
            port,
            "GET",
            "/api/overview",
            &[("Host", "evil.example:17320")],
            None,
        );
        assert_eq!(evil_host.status, 403);

        server.stop();
    }
    #[test]
    fn full_http_business_loop_with_stub_preview_compile_search_and_undo() {
        let tmp = TempDir::new().unwrap();
        let ctx = isolated_ctx(&tmp);
        let user_home = ctx.user_home.clone();

        // Prepare two source skills in TempDir:
        // (1) Pure knowledge skill with an extra reference resource
        let pure_src = tmp.path().join("src-react-craft");
        create_test_skill(
            &pure_src,
            "react-craft",
            "description: React component composition and hooks guidelines.",
            "# React Craft\n\nPrefer derived state over effects.",
        );
        fs::create_dir_all(pure_src.join("references")).unwrap();
        fs::write(
            pure_src.join("references/hooks.md"),
            "# Hooks Guide\nKeep effects pure.\n",
        )
        .unwrap();

        // (2) Scripted + context:fork skill (should resolve to Tier 0-Stub inside a scene)
        let script_src = tmp.path().join("src-deploy-helper");
        create_test_skill(
            &script_src,
            "deploy-helper",
            "description: Automated release checker.\ncontext: fork\nallowed-tools: Read, Bash(git:*)",
            "# Deploy Helper\n\nRun scripts/check.sh before tagging.",
        );
        fs::create_dir_all(script_src.join("scripts")).unwrap();
        fs::write(script_src.join("scripts/check.sh"), "#!/bin/sh\necho ok\n").unwrap();

        let server = start_server(ctx, 0).expect("start server");
        let port = server.port();
        let token = server.csrf_token().to_string();
        let origin = format!("http://127.0.0.1:{port}");
        let auth_headers = [
            ("X-SkillScene-Token", token.as_str()),
            ("Origin", origin.as_str()),
        ];

        // 1. Initial GET /api/overview
        let ov0 = http_request(port, "GET", "/api/overview?scope=all", &[], None);
        assert_eq!(ov0.status, 200);
        let ov0_json = ov0.json();
        assert_eq!(ov0_json["ok"], true);
        assert_eq!(ov0_json["data"]["counts"]["library_total"], 0);

        // 2. POST /api/library/add (both pure & scripted skills)
        let add1_body = serde_json::json!({
            "source": pure_src.to_string_lossy(),
            "id": "react-craft"
        })
        .to_string();
        let add1 = http_request(
            port,
            "POST",
            "/api/library/add",
            &auth_headers,
            Some(&add1_body),
        );
        assert_eq!(add1.status, 200, "add1 failed: {}", add1.body);
        assert_eq!(add1.json()["data"]["record"]["id"], "react-craft");

        let add2_body = serde_json::json!({
            "source": script_src.to_string_lossy(),
            "id": "deploy-helper"
        })
        .to_string();
        let add2 = http_request(
            port,
            "POST",
            "/api/library/add",
            &auth_headers,
            Some(&add2_body),
        );
        assert_eq!(add2.status, 200, "add2 failed: {}", add2.body);
        assert_eq!(
            add2.json()["data"]["record"]["risk_level"],
            "scripts_unreviewed"
        );

        // 3. GET /api/library/:id detail check
        let detail = http_request(port, "GET", "/api/library/deploy-helper", &[], None);
        assert_eq!(detail.status, 200);
        let detail_json = detail.json();
        assert!(detail_json["data"]["raw_skill_md"]
            .as_str()
            .unwrap()
            .contains("context: fork"));

        // 4. POST /api/scenes -> create frontend-suite
        let create_scene = http_request(
            port,
            "POST",
            "/api/scenes",
            &auth_headers,
            Some(
                r#"{"id":"frontend-suite","description":"Frontend React and release engineering workflows.","mode":"explicit"}"#,
            ),
        );
        assert_eq!(
            create_scene.status, 200,
            "create scene failed: {}",
            create_scene.body
        );

        // 6. POST /api/scenes/:id/skills -> add both skills with mount: auto
        let add_m1 = http_request(
            port,
            "POST",
            "/api/scenes/frontend-suite/skills",
            &auth_headers,
            Some(r#"{"skill_id":"react-craft","mount":"auto","use_when":"Building React UI"}"#),
        );
        assert_eq!(add_m1.status, 200, "add_m1 failed: {}", add_m1.body);

        let add_m2 = http_request(
            port,
            "POST",
            "/api/scenes/frontend-suite/skills",
            &auth_headers,
            Some(
                r#"{"skill_id":"deploy-helper","mount":"auto","use_when":"Running pre-release checks"}"#,
            ),
        );
        assert_eq!(add_m2.status, 200, "add_m2 failed: {}", add_m2.body);

        // 7. GET /api/scenes/:id/preview -> verifies Inline + Tier 0-Stub resolution & SKILL.md
        let prev = http_request(
            port,
            "GET",
            "/api/scenes/frontend-suite/preview?scope=global",
            &[],
            None,
        );
        assert_eq!(prev.status, 200, "preview failed: {}", prev.body);
        let prev_json = prev.json();
        assert_eq!(prev_json["data"]["inline_count"], 1);
        assert_eq!(prev_json["data"]["stub_count"], 1);
        assert!(prev_json["data"]["rendered_skill_md"]
            .as_str()
            .unwrap()
            .contains("[Native Stub]"));
        assert_eq!(
            prev_json["data"]["stub_entries"].as_array().unwrap().len(),
            1
        );
        assert_eq!(
            prev_json["data"]["stub_entries"][0]["skill_id"],
            "deploy-helper"
        );

        // 8. POST /api/compile (dry-run then apply)
        let dry = http_request(
            port,
            "POST",
            "/api/compile",
            &auth_headers,
            Some(r#"{"scope":"global","targets":["claude-code"],"dry_run":true}"#),
        );
        assert_eq!(dry.status, 200, "dry compile failed: {}", dry.body);
        assert_eq!(dry.json()["data"]["dry_run"], true);

        let apply = http_request(
            port,
            "POST",
            "/api/compile",
            &auth_headers,
            Some(r#"{"scope":"global","targets":["claude-code"],"dry_run":false}"#),
        );
        assert_eq!(apply.status, 200, "apply compile failed: {}", apply.body);
        assert_eq!(apply.json()["data"]["dry_run"], false);
        assert!(user_home
            .join(".claude/skills/scene-frontend-suite/SKILL.md")
            .is_file());
        let stub_md = fs::read_to_string(user_home.join(".claude/skills/deploy-helper/SKILL.md"))
            .expect("tier0-stub deployed");
        assert!(stub_md.contains("Via scene-frontend-suite"));
        assert!(stub_md.contains("context: fork"));

        // 9. GET /api/search & GET /api/load/:id (+ resource)
        let search = http_request(port, "GET", "/api/search?q=react&limit=5", &[], None);
        assert_eq!(search.status, 200, "search failed: {}", search.body);
        let hits = search.json()["data"]["hits"].as_array().unwrap().clone();
        assert!(!hits.is_empty());
        assert_eq!(hits[0]["id"], "react-craft");

        let loaded = http_request(port, "GET", "/api/load/react-craft", &[], None);
        assert_eq!(loaded.status, 200, "load failed: {}", loaded.body);
        let loaded_json = loaded.json();
        assert_eq!(loaded_json["data"]["kind"], "skill");
        assert!(loaded_json["data"]["instructions"]
            .as_str()
            .unwrap()
            .contains("SKILL_ROOT:"));

        let res = http_request(
            port,
            "GET",
            "/api/load/react-craft?resource=references%2Fhooks.md",
            &[],
            None,
        );
        assert_eq!(res.status, 200, "load resource failed: {}", res.body);
        let res_json = res.json();
        assert_eq!(res_json["data"]["kind"], "resource");
        assert!(res_json["data"]["content"]
            .as_str()
            .unwrap()
            .contains("Keep effects pure"));

        // 10. Overview reflects 4-tier counts and observed Tier 2 load telemetry
        let ov1 = http_request(port, "GET", "/api/overview?scope=all", &[], None);
        assert_eq!(ov1.status, 200);
        let ov1_json = ov1.json();
        assert_eq!(ov1_json["data"]["counts"]["library_total"], 2);
        assert_eq!(ov1_json["data"]["counts"]["tier0_stub_count"], 1);
        assert_eq!(ov1_json["data"]["counts"]["tier1_scene_count"], 1);
        assert!(
            ov1_json["data"]["audit"]["tier2_observed"]["active_count"]
                .as_u64()
                .unwrap()
                >= 1
        );

        // 11. Mutate scene, list snapshots, then POST /api/undo to revert
        let edit = http_request(
            port,
            "PUT",
            "/api/scenes/frontend-suite",
            &auth_headers,
            Some(r#"{"description":"Temporarily mutated description."}"#),
        );
        assert_eq!(edit.status, 200, "edit failed: {}", edit.body);

        let snaps = http_request(port, "GET", "/api/snapshots", &[], None);
        assert_eq!(snaps.status, 200);
        let snap_list = snaps.json()["data"]["snapshots"]
            .as_array()
            .unwrap()
            .clone();
        assert!(!snap_list.is_empty());

        let undo = http_request(port, "POST", "/api/undo", &auth_headers, Some("{}"));
        assert_eq!(undo.status, 200, "undo failed: {}", undo.body);
        assert_eq!(undo.json()["ok"], true);

        let cfg_after = http_request(port, "GET", "/api/config", &[], None);
        assert_eq!(cfg_after.status, 200);
        assert_eq!(
            cfg_after.json()["data"]["global"]["scenes"]["frontend-suite"]["trigger"]
                ["description"],
            "Frontend React and release engineering workflows."
        );

        server.stop();
    }
    #[test]
    fn http_scan_adopt_promote_demote_strategy_shared_gate_clean_and_delete() {
        let tmp = TempDir::new().unwrap();
        let ctx = isolated_ctx(&tmp);
        let user_home = ctx.user_home.clone();
        let project_root = ctx.project_root.clone();

        // Seed an unmanaged local skill under isolated ~/.claude/skills/ for scan & adopt
        let local_claude_skill = user_home.join(".claude/skills/perf-checklist");
        create_test_skill(
            &local_claude_skill,
            "perf-checklist",
            "description: Profiling and latency checklist.",
            "# Perf Checklist\nMeasure first.",
        );

        // Seed a minimal project `.skillscene.yaml` targeting codex + antigravity (shared `.agents/skills`)
        fs::write(
            project_root.join(".skillscene.yaml"),
            "version: 1\nproject: web-demo\ngit_strategy: local-exclude\ntargets:\n  - codex\n  - antigravity\nagents_md: off\n",
        )
        .unwrap();

        let server = start_server(ctx, 0).expect("start server");
        let port = server.port();
        let token = server.csrf_token().to_string();
        let origin = format!("http://127.0.0.1:{port}");
        let auth_headers = [
            ("X-SkillScene-Token", token.as_str()),
            ("Origin", origin.as_str()),
        ];

        // 1. Scan & Adopt
        let scan = http_request(port, "POST", "/api/library/scan", &auth_headers, Some("{}"));
        assert_eq!(scan.status, 200, "scan failed: {}", scan.body);
        assert_eq!(
            scan.json()["data"]["discovered"][0]["suggested_id"],
            "perf-checklist"
        );

        let adopt = http_request(
            port,
            "POST",
            "/api/library/adopt",
            &auth_headers,
            Some(r#"{"target":"perf-checklist"}"#),
        );
        assert_eq!(adopt.status, 200, "adopt failed: {}", adopt.body);
        assert_eq!(adopt.json()["data"]["record"]["id"], "perf-checklist");

        // 2. Promote to Tier 0 (project) -> compile without shared triggers 409 E_SHARED_DIR_IMPACT
        let promo = http_request(
            port,
            "POST",
            "/api/direct/promote",
            &auth_headers,
            Some(r#"{"skill_id":"perf-checklist","scope":"project","reason":"always-on"}"#),
        );
        assert_eq!(promo.status, 200, "promote failed: {}", promo.body);

        let blocked = http_request(
            port,
            "POST",
            "/api/compile",
            &auth_headers,
            Some(r#"{"scope":"project","dry_run":false,"shared":false}"#),
        );
        assert_eq!(
            blocked.status, 409,
            "expected 409 shared gate: {}",
            blocked.body
        );
        assert_eq!(blocked.json()["errors"][0]["code"], "E_SHARED_DIR_IMPACT");

        // Confirm --shared succeeds and writes to .agents/skills/perf-checklist
        let applied = http_request(
            port,
            "POST",
            "/api/compile",
            &auth_headers,
            Some(r#"{"scope":"project","dry_run":false,"shared":true}"#),
        );
        assert_eq!(
            applied.status, 200,
            "shared compile failed: {}",
            applied.body
        );
        assert!(project_root
            .join(".agents/skills/perf-checklist/SKILL.md")
            .is_file());

        // 3. Project strategy switch
        let strat = http_request(
            port,
            "POST",
            "/api/project/strategy",
            &auth_headers,
            Some(r#"{"git_strategy":"repo-committed","agents_md":"managed-block"}"#),
        );
        assert_eq!(strat.status, 200, "strategy failed: {}", strat.body);
        assert_eq!(strat.json()["data"]["git_strategy"], "repo-committed");
        assert_eq!(strat.json()["data"]["agents_md"], "managed-block");

        // 4. Clean project with shared=true
        let cleaned = http_request(
            port,
            "POST",
            "/api/clean",
            &auth_headers,
            Some(r#"{"scope":"project","dry_run":false,"shared":true}"#),
        );
        assert_eq!(cleaned.status, 200, "clean failed: {}", cleaned.body);

        // 5. Demote to tier2, scene member delete, scene delete, and library delete
        let demote = http_request(
            port,
            "POST",
            "/api/direct/demote",
            &auth_headers,
            Some(r#"{"skill_id":"perf-checklist","scope":"project","to":"tier2"}"#),
        );
        assert_eq!(demote.status, 200, "demote failed: {}", demote.body);

        let sc = http_request(
            port,
            "POST",
            "/api/scenes",
            &auth_headers,
            Some(r#"{"id":"perf-ops","description":"Performance diagnostics.","mode":"explicit"}"#),
        );
        assert_eq!(sc.status, 200);
        let add_mem = http_request(
            port,
            "POST",
            "/api/scenes/perf-ops/skills",
            &auth_headers,
            Some(r#"{"skill_id":"perf-checklist","mount":"inline"}"#),
        );
        assert_eq!(add_mem.status, 200);
        let del_mem = http_request(
            port,
            "DELETE",
            "/api/scenes/perf-ops/skills/perf-checklist",
            &auth_headers,
            None,
        );
        assert_eq!(del_mem.status, 200);
        let del_scene = http_request(port, "DELETE", "/api/scenes/perf-ops", &auth_headers, None);
        assert_eq!(del_scene.status, 200);
        let del_lib = http_request(
            port,
            "DELETE",
            "/api/library/perf-checklist",
            &auth_headers,
            None,
        );
        assert_eq!(del_lib.status, 200);

        server.stop();
    }
    #[test]
    fn http_takeover_dry_run_shared_gate_apply_and_preserves_dot_system() {
        let tmp = TempDir::new().unwrap();
        let ctx = isolated_ctx(&tmp);
        let user_home = ctx.user_home.clone();

        // Prepare one managed skill to deploy
        let managed_src = tmp.path().join("src-core-rust");
        create_test_skill(
            &managed_src,
            "core-rust",
            "description: Core Rust systems rules.",
            "# Core Rust\nUse explicit error handling.",
        );

        // Seed isolated ~/.codex/skills/ with `.system`, a legacy `.skills-manager` symlink, and an unmanaged real dir
        let codex_skills = user_home.join(".codex/skills");
        let dot_system_file = codex_skills.join(".system/builtin/SKILL.md");
        fs::create_dir_all(dot_system_file.parent().unwrap()).unwrap();
        fs::write(&dot_system_file, "# Builtin Codex System Skill\n").unwrap();

        let unmanaged_dir = codex_skills.join("unmanaged-local");
        create_test_skill(
            &unmanaged_dir,
            "unmanaged-local",
            "description: Unmanaged local skill.",
            "# Unmanaged\n",
        );

        let fake_old_mgr = tmp.path().join(".skills-manager/skills/legacy-mgr-skill");
        create_test_skill(
            &fake_old_mgr,
            "legacy-mgr-skill",
            "description: Old manager skill.",
            "# Legacy\n",
        );
        #[cfg(unix)]
        std::os::unix::fs::symlink(&fake_old_mgr, codex_skills.join("legacy-mgr-skill")).unwrap();

        // Also seed global ~/.agents/skills/ with an unmanaged entry so shared-dir gate is exercised
        let global_agents = user_home.join(".agents/skills");
        let shared_unmanaged = global_agents.join("shared-legacy-dir");
        create_test_skill(
            &shared_unmanaged,
            "shared-legacy-dir",
            "description: Legacy shared skill.",
            "# Shared Legacy\n",
        );

        let server = start_server(ctx, 0).expect("start server");
        let port = server.port();
        let token = server.csrf_token().to_string();
        let origin = format!("http://127.0.0.1:{port}");
        let auth_headers = [
            ("X-SkillScene-Token", token.as_str()),
            ("Origin", origin.as_str()),
        ];

        // Add & promote core-rust to global Tier 0
        let add_body = serde_json::json!({
            "source": managed_src.to_string_lossy(),
            "id": "core-rust"
        })
        .to_string();
        assert_eq!(
            http_request(
                port,
                "POST",
                "/api/library/add",
                &auth_headers,
                Some(&add_body)
            )
            .status,
            200
        );
        assert_eq!(
            http_request(
                port,
                "POST",
                "/api/direct/promote",
                &auth_headers,
                Some(r#"{"skill_id":"core-rust","scope":"global"}"#),
            )
            .status,
            200
        );

        // 1. Dry-run takeover previews removals without touching disk
        let dry = http_request(
            port,
            "POST",
            "/api/compile",
            &auth_headers,
            Some(r#"{"scope":"global","targets":["codex"],"dry_run":true,"takeover":true}"#),
        );
        assert_eq!(dry.status, 200, "takeover dry-run failed: {}", dry.body);
        let dry_json = dry.json();
        let removed_preview = dry_json["data"]["takeover_removed"].as_array().unwrap();
        let names: Vec<&str> = removed_preview
            .iter()
            .filter_map(|x| x["entry_name"].as_str())
            .collect();
        assert!(names.contains(&"unmanaged-local"), "names={names:?}");
        assert!(names.contains(&"shared-legacy-dir"), "names={names:?}");
        #[cfg(unix)]
        assert!(names.contains(&"legacy-mgr-skill"), "names={names:?}");
        assert!(!names.contains(&".system"), ".system must never be touched");
        assert!(unmanaged_dir.is_dir(), "dry-run must not delete disk files");
        assert!(
            shared_unmanaged.is_dir(),
            "dry-run must not delete shared dir"
        );

        // 2. Non-dry-run takeover without shared=true hits 409 E_SHARED_DIR_IMPACT
        let blocked = http_request(
            port,
            "POST",
            "/api/compile",
            &auth_headers,
            Some(
                r#"{"scope":"global","targets":["codex"],"dry_run":false,"takeover":true,"shared":false}"#,
            ),
        );
        assert_eq!(
            blocked.status, 409,
            "expected 409 shared gate: {}",
            blocked.body
        );
        assert_eq!(blocked.json()["errors"][0]["code"], "E_SHARED_DIR_IMPACT");

        // 3. Non-dry-run takeover with shared=true applies cleanly, backs up real dirs, preserves `.system`
        let applied = http_request(
            port,
            "POST",
            "/api/compile",
            &auth_headers,
            Some(
                r#"{"scope":"global","targets":["codex"],"dry_run":false,"takeover":true,"shared":true}"#,
            ),
        );
        assert_eq!(
            applied.status, 200,
            "takeover apply failed: {}",
            applied.body
        );
        let app_json = applied.json();
        let applied_removed = app_json["data"]["takeover_removed"].as_array().unwrap();
        let backup_entry = applied_removed
            .iter()
            .find(|x| x["entry_name"] == "unmanaged-local")
            .expect("unmanaged-local removed");
        let backup_path = backup_entry["backup_path"]
            .as_str()
            .expect("real directory must have backup_path");
        assert!(Path::new(backup_path).join("SKILL.md").is_file());

        assert!(!unmanaged_dir.exists());
        assert!(!shared_unmanaged.exists());
        #[cfg(unix)]
        assert!(fs::symlink_metadata(codex_skills.join("legacy-mgr-skill")).is_err());
        assert!(
            dot_system_file.is_file(),
            ".system must remain completely intact"
        );
        assert!(codex_skills.join("core-rust/SKILL.md").is_file());

        server.stop();
    }
    #[test]
    fn http_delete_library_with_prune_refs_and_subsequent_compile() {
        let tmp = TempDir::new().unwrap();
        let ctx = isolated_ctx(&tmp);
        let project_root = ctx.project_root.clone();

        let keep_src = tmp.path().join("src-keep-skill");
        create_test_skill(
            &keep_src,
            "keep-skill",
            "description: Skill to keep.",
            "# Keep Skill\n",
        );
        let drop_src = tmp.path().join("src-drop-skill");
        create_test_skill(
            &drop_src,
            "drop-skill",
            "description: Skill to delete with prune_refs.",
            "# Drop Skill\n",
        );

        fs::write(
            project_root.join(".skillscene.yaml"),
            "version: 1\nproject: prune-demo\ngit_strategy: local-exclude\ntargets:\n  - claude-code\nagents_md: off\n",
        )
        .unwrap();

        let server = start_server(ctx, 0).expect("start server");
        let port = server.port();
        let token = server.csrf_token().to_string();
        let origin = format!("http://127.0.0.1:{port}");
        let auth_headers = [
            ("X-SkillScene-Token", token.as_str()),
            ("Origin", origin.as_str()),
        ];

        for (src, id) in [(&keep_src, "keep-skill"), (&drop_src, "drop-skill")] {
            let body = serde_json::json!({
                "source": src.to_string_lossy(),
                "id": id
            })
            .to_string();
            assert_eq!(
                http_request(port, "POST", "/api/library/add", &auth_headers, Some(&body)).status,
                200
            );
        }
        // Reference drop-skill in global direct, global scene, and project direct
        assert_eq!(
            http_request(
                port,
                "POST",
                "/api/direct/promote",
                &auth_headers,
                Some(r#"{"skill_id":"drop-skill","scope":"global"}"#),
            )
            .status,
            200
        );
        assert_eq!(
            http_request(
                port,
                "POST",
                "/api/direct/promote",
                &auth_headers,
                Some(r#"{"skill_id":"drop-skill","scope":"project"}"#),
            )
            .status,
            200
        );
        assert_eq!(
            http_request(
                port,
                "POST",
                "/api/scenes",
                &auth_headers,
                Some(r#"{"id":"dev-suite","description":"Dev suite scene.","mode":"explicit"}"#),
            )
            .status,
            200
        );
        for id in ["keep-skill", "drop-skill"] {
            let body = serde_json::json!({ "skill_id": id, "mount": "auto" }).to_string();
            assert_eq!(
                http_request(
                    port,
                    "POST",
                    "/api/scenes/dev-suite/skills",
                    &auth_headers,
                    Some(&body),
                )
                .status,
                200
            );
        }
        // Delete drop-skill with prune_refs=true
        let del = http_request(
            port,
            "DELETE",
            "/api/library/drop-skill?prune_refs=true",
            &auth_headers,
            None,
        );
        assert_eq!(
            del.status, 200,
            "delete with prune_refs failed: {}",
            del.body
        );
        let del_json = del.json();
        assert_eq!(del_json["data"]["removed"], "drop-skill");
        assert!(del_json["data"]["snapshot_id"].as_str().is_some());
        assert_eq!(del_json["data"]["pruned_from"]["global_direct"], true);
        assert_eq!(
            del_json["data"]["pruned_from"]["global_scenes"],
            serde_json::json!(["dev-suite"])
        );
        assert_eq!(del_json["data"]["pruned_from"]["project_direct"], true);

        // Subsequent compile succeeds immediately with zero missing-skill errors
        let comp = http_request(
            port,
            "POST",
            "/api/compile",
            &auth_headers,
            Some(r#"{"scope":"all","targets":["claude-code"],"dry_run":false,"takeover":false}"#),
        );
        assert_eq!(comp.status, 200, "post-prune compile failed: {}", comp.body);
        assert_eq!(comp.json()["ok"], true);

        server.stop();
    }
    #[test]
    fn http_skill_notes_crud_csrf_and_zero_disk_mutation() {
        let tmp = TempDir::new().unwrap();
        let ctx = isolated_ctx(&tmp);
        let store_dir = ctx.paths.store_dir();

        let src = tmp.path().join("src-noted-skill");
        create_test_skill(
            &src,
            "noted-skill",
            "description: Skill for testing local SQLite notes.",
            "# Noted Skill\nOriginal body must remain byte-for-byte intact.",
        );
        fs::create_dir_all(src.join("scripts")).unwrap();
        fs::write(src.join("scripts/check.sh"), "#!/bin/sh\necho ok\n").unwrap();

        let server = start_server(ctx, 0).expect("start server");
        let port = server.port();
        let token = server.csrf_token().to_string();
        let origin = format!("http://127.0.0.1:{port}");
        let auth_headers = [
            ("X-SkillScene-Token", token.as_str()),
            ("Origin", origin.as_str()),
        ];

        // 1. Add the skill, snapshot original SKILL.md bytes & content_sha256
        let add_body = serde_json::json!({
            "source": src.to_string_lossy(),
            "id": "noted-skill"
        })
        .to_string();
        assert_eq!(
            http_request(
                port,
                "POST",
                "/api/library/add",
                &auth_headers,
                Some(&add_body)
            )
            .status,
            200
        );

        let skill_md_path = store_dir.join("noted-skill/SKILL.md");
        let original_md = fs::read_to_string(&skill_md_path).unwrap();
        let before = http_request(port, "GET", "/api/library/noted-skill", &[], None).json();
        let original_sha = before["data"]["record"]["content_sha256"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(before["data"]["note"].is_null());

        // 2. PUT /api/library/:id/note without CSRF token -> 403
        let no_csrf = http_request(
            port,
            "PUT",
            "/api/library/noted-skill/note",
            &[],
            Some(r#"{"note":"should fail"}"#),
        );
        assert_eq!(no_csrf.status, 403);

        // 3. PUT /api/library/:id/note with valid CSRF token -> 200
        let set_note = http_request(
            port,
            "PUT",
            "/api/library/noted-skill/note",
            &auth_headers,
            Some(r#"{"note":"适用于发版前检查，不要在生产容器直接跑。"}"#),
        );
        assert_eq!(set_note.status, 200, "set note failed: {}", set_note.body);
        let set_json = set_note.json();
        assert_eq!(set_json["ok"], true);
        assert_eq!(set_json["data"]["skill_id"], "noted-skill");
        assert_eq!(
            set_json["data"]["note"],
            "适用于发版前检查，不要在生产容器直接跑。"
        );
        assert!(set_json["data"]["updated_at"].as_str().is_some());
        assert_eq!(set_json["data"]["cleared"], false);

        // 4. GET /api/library and GET /api/library/:id both return the note; disk & SHA unchanged
        let list_json = http_request(port, "GET", "/api/library", &[], None).json();
        let list_item = list_json["data"]["skills"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "noted-skill")
            .expect("noted-skill in list");
        assert_eq!(
            list_item["note"],
            "适用于发版前检查，不要在生产容器直接跑。"
        );
        assert!(list_item["note_updated_at"].as_str().is_some());
        assert_eq!(list_item["content_sha256"], original_sha);

        let detail_json = http_request(port, "GET", "/api/library/noted-skill", &[], None).json();
        assert_eq!(
            detail_json["data"]["note"],
            "适用于发版前检查，不要在生产容器直接跑。"
        );
        assert_eq!(
            detail_json["data"]["record"]["note"],
            "适用于发版前检查，不要在生产容器直接跑。"
        );
        assert!(detail_json["data"]["note_updated_at"].as_str().is_some());
        assert_eq!(
            detail_json["data"]["record"]["content_sha256"],
            original_sha
        );
        assert_eq!(fs::read_to_string(&skill_md_path).unwrap(), original_md);

        // 5. Clear note via whitespace/empty string -> cleared: true, note: null
        let cleared = http_request(
            port,
            "PUT",
            "/api/library/noted-skill/note",
            &auth_headers,
            Some(r#"{"note":"   "}"#),
        );
        assert_eq!(cleared.status, 200, "clear note failed: {}", cleared.body);
        let cleared_json = cleared.json();
        assert_eq!(cleared_json["data"]["cleared"], true);
        assert!(cleared_json["data"]["note"].is_null());
        assert!(cleared_json["data"]["updated_at"].is_null());

        let after_clear = http_request(port, "GET", "/api/library/noted-skill", &[], None).json();
        assert!(after_clear["data"]["note"].is_null());
        assert!(after_clear["data"]["note_updated_at"].is_null());

        // 6. Non-existent skill ID -> 404 E_NOT_FOUND
        let missing = http_request(
            port,
            "PUT",
            "/api/library/no-such-skill/note",
            &auth_headers,
            Some(r#"{"note":"hello"}"#),
        );
        assert_eq!(missing.status, 404, "expected 404: {}", missing.body);
        assert_eq!(missing.json()["errors"][0]["code"], "E_NOT_FOUND");

        server.stop();
    }
    #[test]
    fn http_sync_status_and_adopt_batch_endpoints() {
        let tmp = TempDir::new().unwrap();
        let ctx = isolated_ctx(&tmp);
        let user_home = ctx.user_home.clone();

        // Seed 2 discoverable local skills in isolated ~/.claude/skills/
        let sk1 = user_home.join(".claude/skills/alpha-guide");
        let sk2 = user_home.join(".claude/skills/beta-guide");
        create_test_skill(
            &sk1,
            "alpha-guide",
            "description: Alpha engineering principles.",
            "# Alpha Guide\n",
        );
        create_test_skill(
            &sk2,
            "beta-guide",
            "description: Beta design checklist.",
            "# Beta Guide\n",
        );

        let server = start_server(ctx, 0).expect("start server");
        let port = server.port();
        let token = server.csrf_token().to_string();
        let origin = format!("http://127.0.0.1:{port}");
        let auth_headers = [
            ("X-SkillScene-Token", token.as_str()),
            ("Origin", origin.as_str()),
        ];

        // 1. Initial sync-status: clean & in_sync
        let st0 = http_request(port, "GET", "/api/sync-status", &[], None);
        assert_eq!(st0.status, 200, "sync-status failed: {}", st0.body);
        assert_eq!(
            st0.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        let st0_json = st0.json();
        assert_eq!(st0_json["data"]["in_sync"], true);
        assert_eq!(st0_json["data"]["pending_changes"], 0);
        assert_eq!(st0_json["data"]["drift_count"], 0);

        // 2. adopt-batch without CSRF -> 403
        let no_csrf = http_request(
            port,
            "POST",
            "/api/library/adopt-batch",
            &[],
            Some(r#"{"targets":["alpha-guide"]}"#),
        );
        assert_eq!(no_csrf.status, 403);

        // 3. adopt-batch with 2 valid + 1 missing target -> adopted=2, failed=1
        let batch_body = serde_json::json!({
            "targets": [
                sk1.to_string_lossy(),
                "beta-guide",
                "nonexistent-skill-xyz"
            ]
        })
        .to_string();
        let batch = http_request(
            port,
            "POST",
            "/api/library/adopt-batch",
            &auth_headers,
            Some(&batch_body),
        );
        assert_eq!(batch.status, 200, "adopt-batch failed: {}", batch.body);
        let batch_json = batch.json();
        assert_eq!(batch_json["data"]["adopted"].as_array().unwrap().len(), 2);
        assert_eq!(batch_json["data"]["failed"].as_array().unwrap().len(), 1);
        assert_eq!(
            batch_json["data"]["failed"][0]["target"],
            "nonexistent-skill-xyz"
        );

        // 4. Promote beta-guide to global Tier 0 -> sync-status flips to pending_changes > 0
        assert_eq!(
            http_request(
                port,
                "POST",
                "/api/direct/promote",
                &auth_headers,
                Some(r#"{"skill_id":"beta-guide","scope":"global"}"#),
            )
            .status,
            200
        );

        let st1 = http_request(port, "GET", "/api/sync-status", &[], None).json();
        assert_eq!(st1["data"]["in_sync"], false);
        assert!(st1["data"]["pending_changes"].as_u64().unwrap() > 0);
        assert!(st1["data"]["drift_count"].as_u64().unwrap() > 0);
        assert!(!st1["data"]["affected_tools"].as_array().unwrap().is_empty());
        assert!(st1["data"]["affected_scopes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s == "global"));

        // 5. Compile global (with force=true since beta-guide already exists in ~/.claude/skills from seed) -> back to in_sync=true
        let comp = http_request(
            port,
            "POST",
            "/api/compile",
            &auth_headers,
            Some(r#"{"scope":"global","dry_run":false,"force":true,"shared":true}"#),
        );
        assert_eq!(comp.status, 200, "compile failed: {}", comp.body);

        let st2 = http_request(port, "GET", "/api/sync-status", &[], None).json();
        assert_eq!(st2["data"]["in_sync"], true);
        assert_eq!(st2["data"]["pending_changes"], 0);
        assert_eq!(st2["data"]["drift_count"], 0);

        server.stop();
    }
    #[test]
    fn http_tools_registry_detect_custom_and_targets_endpoints() {
        let tmp = TempDir::new().unwrap();
        let ctx = isolated_ctx(&tmp);
        let user_home = ctx.user_home.clone();

        // Seed only claude-code + openclaw footprints, plus an empty ~/.agents/skills dir
        // (empty ~/.agents must NOT trigger false detection on other shared-dir tools).
        std::fs::create_dir_all(user_home.join(".claude/skills")).unwrap();
        std::fs::create_dir_all(user_home.join(".openclaw")).unwrap();
        std::fs::create_dir_all(user_home.join(".agents/skills")).unwrap();

        let server = start_server(ctx, 0).expect("start server");
        let port = server.port();
        let token = server.csrf_token().to_string();
        let origin = format!("http://127.0.0.1:{port}");
        let auth_headers = [
            ("X-SkillScene-Token", token.as_str()),
            ("Origin", origin.as_str()),
        ];

        // 1. GET /api/tools lists >= 57 built-in tools and accurately detects exactly 2
        let all_res = http_request(port, "GET", "/api/tools", &[], None);
        assert_eq!(
            all_res.status, 200,
            "GET /api/tools failed: {}",
            all_res.body
        );
        assert_eq!(
            all_res.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        let all_json = all_res.json();
        let builtin_total = all_json["data"]["builtin_total"].as_u64().unwrap();
        assert!(
            builtin_total >= 57,
            "expected >= 57 builtin tools, got {}",
            builtin_total
        );
        assert_eq!(all_json["data"]["detected_count"], 2);
        assert_eq!(all_json["data"]["custom_total"], 0);

        // 2. Query filters: ?detected=true and ?category=assistant
        let det_json = http_request(port, "GET", "/api/tools?detected=true", &[], None).json();
        let det_keys: Vec<String> = det_json["data"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["key"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(det_keys.len(), 2);
        assert!(det_keys.contains(&"claude-code".to_string()));
        assert!(det_keys.contains(&"openclaw".to_string()));

        let asst_json =
            http_request(port, "GET", "/api/tools?category=assistant", &[], None).json();
        assert_eq!(asst_json["data"]["tools"].as_array().unwrap().len(), 7);

        // 3. Method not allowed on POST /api/tools
        let bad_method = http_request(port, "POST", "/api/tools", &auth_headers, Some("{}"));
        assert_eq!(bad_method.status, 405);

        // 4. Security guardrail: mutating endpoints without CSRF -> 403
        assert_eq!(
            http_request(
                port,
                "PUT",
                "/api/tools/targets",
                &[],
                Some(r#"{"scope":"global","targets":["claude-code"]}"#),
            )
            .status,
            403
        );
        assert_eq!(
            http_request(
                port,
                "POST",
                "/api/tools/custom",
                &[],
                Some(
                    r#"{"key":"my-agent","display_name":"My Agent","global_skills_dir":"~/.my-agent/skills"}"#
                ),
            )
            .status,
            403
        );
        assert_eq!(
            http_request(port, "DELETE", "/api/tools/custom/my-agent", &[], None).status,
            403
        );

        // 5. POST /api/tools/custom registers custom tool with snapshot
        let add_res = http_request(
            port,
            "POST",
            "/api/tools/custom",
            &auth_headers,
            Some(
                r#"{"key":"my-agent","display_name":"My Local Agent","global_skills_dir":"~/.my-agent/skills","project_skills_dir":".my-agent/skills","supports_symlink":false}"#,
            ),
        );
        assert_eq!(add_res.status, 200, "add custom failed: {}", add_res.body);
        let add_json = add_res.json();
        assert_eq!(add_json["data"]["key"], "my-agent");
        assert_eq!(add_json["data"]["tool"]["supports_symlink"], false);
        assert!(!add_json["data"]["snapshot_id"].as_str().unwrap().is_empty());

        let custom_list = http_request(port, "GET", "/api/tools?category=custom", &[], None).json();
        assert_eq!(custom_list["data"]["custom_total"], 1);
        assert_eq!(custom_list["data"]["tools"].as_array().unwrap().len(), 1);
        assert_eq!(custom_list["data"]["tools"][0]["key"], "my-agent");

        // 6. PUT /api/tools/targets normalizes alias ("cursor" -> "grok-build") & persists
        let targets_res = http_request(
            port,
            "PUT",
            "/api/tools/targets",
            &auth_headers,
            Some(r#"{"scope":"global","targets":["claude-code","cursor","my-agent"]}"#),
        );
        assert_eq!(
            targets_res.status, 200,
            "set targets failed: {}",
            targets_res.body
        );
        let targets_json = targets_res.json();
        assert_eq!(targets_json["data"]["scope"], "global");
        assert_eq!(
            targets_json["data"]["targets"],
            serde_json::json!(["claude-code", "grok-build", "my-agent"])
        );

        let after_set = http_request(port, "GET", "/api/tools", &[], None).json();
        assert_eq!(
            after_set["data"]["global_targets"],
            serde_json::json!(["claude-code", "grok-build", "my-agent"])
        );

        // 7. DELETE /api/tools/custom/my-agent removes custom tool & prunes global_targets
        let del_res = http_request(
            port,
            "DELETE",
            "/api/tools/custom/my-agent",
            &auth_headers,
            None,
        );
        assert_eq!(
            del_res.status, 200,
            "delete custom failed: {}",
            del_res.body
        );
        let del_json = del_res.json();
        assert_eq!(del_json["data"]["removed"], "my-agent");
        assert_eq!(del_json["data"]["removed_from_global_targets"], true);

        let after_del = http_request(port, "GET", "/api/tools", &[], None).json();
        assert_eq!(after_del["data"]["custom_total"], 0);
        assert_eq!(
            after_del["data"]["global_targets"],
            serde_json::json!(["claude-code", "grok-build"])
        );

        server.stop();
    }
    #[test]
    fn http_inspect_source_batch_add_pick_folder_csrf_and_traversal_guard() {
        let tmp = TempDir::new().unwrap();
        let ctx = isolated_ctx(&tmp);
        let user_home = ctx.user_home.clone();
        let server = start_server(ctx, 0).unwrap();
        let port = server.port();
        let token = server.csrf_token().to_string();
        let auth_headers = [("X-SkillScene-Token", token.as_str())];

        // 1. Overview exposes `can_pick_folder` matching target OS
        let overview = http_request(port, "GET", "/api/overview?scope=all", &[], None).json();
        assert_eq!(overview["ok"], true);
        assert_eq!(
            overview["data"]["can_pick_folder"],
            cfg!(target_os = "macos")
        );

        // 2. Security guardrails on new endpoints: missing CSRF -> 403, wrong method -> 405
        assert_eq!(
            http_request(port, "POST", "/api/system/pick-folder", &[], Some("{}")).status,
            403
        );
        assert_eq!(
            http_request(
                port,
                "POST",
                "/api/system/pick-folder",
                &[("X-SkillScene-Token", "wrong-token")],
                Some("{}"),
            )
            .status,
            403
        );
        assert_eq!(
            http_request(port, "GET", "/api/system/pick-folder", &[], None).status,
            405
        );
        assert_eq!(
            http_request(
                port,
                "POST",
                "/api/library/inspect-source",
                &[],
                Some(r#"{"source":"~/pack"}"#),
            )
            .status,
            403
        );
        assert_eq!(
            http_request(port, "GET", "/api/library/inspect-source", &[], None).status,
            405
        );
        assert_eq!(
            http_request(
                port,
                "POST",
                "/api/library/add-batch",
                &[],
                Some(r#"{"source":"~/pack"}"#),
            )
            .status,
            403
        );
        assert_eq!(
            http_request(port, "GET", "/api/library/add-batch", &[], None).status,
            405
        );

        // 3. Prepare multi-skill local folder under `user_home/pack`:
        //    - skills/brand-new (new, with nested references/sub/SKILL.md that must be pruned)
        //    - skills/already-synced (pre-installed with identical hash)
        //    - skills/has-update (pre-installed with older v1 content)
        //    - .git/ignored-skill (ignored)
        let pack = user_home.join("pack");
        create_test_skill(
            &pack.join("skills/brand-new"),
            "brand-new",
            "description: Fresh skill",
            "# Fresh",
        );
        create_test_skill(
            &pack.join("skills/brand-new/references/sub"),
            "nested-ref",
            "description: Must be pruned",
            "# Pruned",
        );
        create_test_skill(
            &pack.join("skills/already-synced"),
            "already-synced",
            "description: Identical skill",
            "# Same v1",
        );
        create_test_skill(
            &pack.join("skills/has-update"),
            "has-update",
            "description: Newer v2 skill",
            "# Updated v2",
        );
        create_test_skill(
            &pack.join(".git/ignored-skill"),
            "ignored-skill",
            "description: Inside .git",
            "# Ignored",
        );

        // Pre-install already-synced and older v1 of has-update
        let add_synced = http_request(
            port,
            "POST",
            "/api/library/add",
            &auth_headers,
            Some(r#"{"source":"~/pack/skills/already-synced"}"#),
        );
        assert_eq!(
            add_synced.status, 200,
            "pre-add failed: {}",
            add_synced.body
        );

        let old_v1 = tmp.path().join("old-has-update");
        create_test_skill(&old_v1, "has-update", "description: Older v1", "# Old v1");
        let add_old = http_request(
            port,
            "POST",
            "/api/library/add",
            &auth_headers,
            Some(&serde_json::json!({ "source": old_v1.to_string_lossy() }).to_string()),
        );
        assert_eq!(add_old.status, 200, "pre-add v1 failed: {}", add_old.body);

        // 4. POST /api/library/inspect-source with `~/pack`
        let inspect_res = http_request(
            port,
            "POST",
            "/api/library/inspect-source",
            &auth_headers,
            Some(r#"{"source":"~/pack"}"#),
        );
        assert_eq!(
            inspect_res.status, 200,
            "inspect-source failed: {}",
            inspect_res.body
        );
        let inspect_json = inspect_res.json();
        assert_eq!(inspect_json["ok"], true);
        assert_eq!(inspect_json["data"]["source_kind"], "local");
        assert_eq!(inspect_json["data"]["is_single_skill"], false);
        assert_eq!(inspect_json["data"]["total_found"], 3);
        assert_eq!(inspect_json["data"]["already_synced_count"], 1);
        assert_eq!(inspect_json["data"]["actionable_count"], 2);

        let skills = inspect_json["data"]["skills"].as_array().unwrap();
        assert_eq!(skills.len(), 3);
        let find_skill = |id: &str| {
            skills
                .iter()
                .find(|s| s["suggested_id"] == id)
                .expect("expected inspected skill")
        };
        assert_eq!(find_skill("brand-new")["already_in_store"], false);
        assert_eq!(find_skill("already-synced")["already_in_store"], true);
        assert_eq!(find_skill("already-synced")["store_sha256_matches"], true);
        assert_eq!(find_skill("has-update")["already_in_store"], true);
        assert_eq!(find_skill("has-update")["store_sha256_matches"], false);

        // 5. POST /api/library/add-batch rejects path traversal with 409 E_CAPABILITY_VIOLATION
        let trav = http_request(
            port,
            "POST",
            "/api/library/add-batch",
            &auth_headers,
            Some(r#"{"source":"~/pack","subpaths":["../old-has-update"]}"#),
        );
        assert_eq!(
            trav.status, 409,
            "expected 409 traversal block: {}",
            trav.body
        );
        assert_eq!(trav.json()["errors"][0]["code"], "E_CAPABILITY_VIOLATION");

        // 6. POST /api/library/add-batch imports selected subpaths (adds new, overwrites updated, skips synced)
        let batch_res = http_request(
            port,
            "POST",
            "/api/library/add-batch",
            &auth_headers,
            Some(
                r#"{"source":"~/pack","subpaths":["skills/brand-new","skills/already-synced","skills/has-update"],"overwrite":true,"skip_existing":true}"#,
            ),
        );
        assert_eq!(
            batch_res.status, 200,
            "add-batch failed: {}",
            batch_res.body
        );
        let batch_json = batch_res.json();
        assert_eq!(batch_json["ok"], true);
        assert_eq!(batch_json["data"]["source_kind"], "local");
        assert_eq!(batch_json["data"]["added"].as_array().unwrap().len(), 2);
        assert_eq!(batch_json["data"]["skipped"].as_array().unwrap().len(), 1);
        assert_eq!(
            batch_json["data"]["skipped"][0]["suggested_id"],
            "already-synced"
        );
        assert_eq!(
            batch_json["data"]["skipped"][0]["reason"],
            "already_in_store"
        );
        assert!(batch_json["data"]["failed"].as_array().unwrap().is_empty());

        // 7. Re-inspect shows all 3 synced, 0 actionable
        let reinspect = http_request(
            port,
            "POST",
            "/api/library/inspect-source",
            &auth_headers,
            Some(r#"{"source":"~/pack"}"#),
        )
        .json();
        assert_eq!(reinspect["data"]["total_found"], 3);
        assert_eq!(reinspect["data"]["already_synced_count"], 3);
        assert_eq!(reinspect["data"]["actionable_count"], 0);

        server.stop();
    }
    #[test]
    fn http_v2_bootstrap_manual_edit_many_to_many_exclusive_delete_subdirs_and_i18n() {
        let tmp = TempDir::new().unwrap();
        let ctx = isolated_ctx(&tmp);
        let project_root = ctx.project_root.clone();
        fs::create_dir_all(project_root.join("web-ui")).unwrap();
        fs::write(project_root.join("web-ui/package.json"), "{}").unwrap();

        let server = start_server(ctx, 0).expect("start server");
        let port = server.port();
        let token = server.csrf_token().to_string();
        let origin = format!("http://127.0.0.1:{port}");
        let auth = [
            ("X-SkillScene-Token", token.as_str()),
            ("Origin", origin.as_str()),
        ];

        // 1. Manually create two skills directly (no import/export)
        let c1 = http_request(
            port,
            "POST",
            "/api/library/create",
            &auth,
            Some(
                r##"{"id":"shared-skill","name":"Shared Skill","description":"Shared across scenes and Layer 1","body":"# Shared\nRules here","enable_direct":true,"auto_sync":false}"##,
            ),
        );
        assert_eq!(c1.status, 200, "create1: {}", c1.body);

        let c2 = http_request(
            port,
            "POST",
            "/api/library/create",
            &auth,
            Some(
                r##"{"id":"temp-test-skill","name":"Temp Test Skill","description":"Only for test scene","body":"# Temp\nTest only","enable_direct":false,"auto_sync":false}"##,
            ),
        );
        assert_eq!(c2.status, 200, "create2: {}", c2.body);

        // 2. Edit skill content directly
        let edit_c = http_request(
            port,
            "PUT",
            "/api/library/shared-skill/content",
            &auth,
            Some(
                r##"{"description":"Updated shared description","body":"# Shared v2\nUpdated body","auto_sync":false}"##,
            ),
        );
        assert_eq!(edit_c.status, 200, "edit content: {}", edit_c.body);
        assert_eq!(
            edit_c.json()["data"]["record"]["description"],
            "Updated shared description"
        );

        // 3. Create 2 scenes and place shared-skill in BOTH scenes AND Layer 1 simultaneously!
        assert_eq!(
            http_request(
                port,
                "POST",
                "/api/scenes",
                &auth,
                Some(r#"{"id":"scene-alpha","description":"Alpha testing scene"}"#)
            )
            .status,
            200
        );
        assert_eq!(
            http_request(
                port,
                "POST",
                "/api/scenes",
                &auth,
                Some(r#"{"id":"scene-beta","description":"Beta production scene"}"#)
            )
            .status,
            200
        );

        let place1 = http_request(
            port,
            "PUT",
            "/api/library/shared-skill/placement",
            &auth,
            Some(r#"{"direct":true,"scenes":["scene-alpha","scene-beta"],"auto_sync":false}"#),
        );
        assert_eq!(place1.status, 200, "place1: {}", place1.body);
        assert_eq!(place1.json()["data"]["placement"]["direct"], true);
        assert_eq!(
            place1.json()["data"]["placement"]["scenes"]
                .as_array()
                .unwrap()
                .len(),
            2
        );

        let place2 = http_request(
            port,
            "PUT",
            "/api/library/temp-test-skill/placement",
            &auth,
            Some(r#"{"direct":false,"scenes":["scene-alpha"],"auto_sync":false}"#),
        );
        assert_eq!(place2.status, 200, "place2: {}", place2.body);

        // 4. GET /api/bootstrap shows Layer 1 direct skills + both scenes + exclusive counts
        let boot = http_request(port, "GET", "/api/bootstrap", &[], None);
        assert_eq!(boot.status, 200, "bootstrap: {}", boot.body);
        let bj = boot.json();
        assert_eq!(
            bj["data"]["layer1"]["direct_skills"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(bj["data"]["layer1"]["scenes"].as_array().unwrap().len(), 2);

        // 5. Delete scene-alpha WITH exclusive skills -> temp-test-skill deleted, shared-skill preserved!
        let del_info = http_request(
            port,
            "GET",
            "/api/scenes/scene-alpha/delete-info",
            &[],
            None,
        );
        assert_eq!(del_info.status, 200);
        assert_eq!(
            del_info.json()["data"]["exclusive_skills"],
            serde_json::json!(["temp-test-skill"])
        );
        assert_eq!(
            del_info.json()["data"]["shared_skills"],
            serde_json::json!(["shared-skill"])
        );

        let del_sc = http_request(
            port,
            "DELETE",
            "/api/scenes/scene-alpha?delete_exclusive_skills=true&auto_sync=false",
            &auth,
            None,
        );
        assert_eq!(del_sc.status, 200, "del_sc: {}", del_sc.body);
        assert_eq!(
            del_sc.json()["data"]["deleted_skills"],
            serde_json::json!(["temp-test-skill"])
        );
        // temp-test-skill is gone from library; shared-skill still exists
        assert_eq!(
            http_request(port, "GET", "/api/library/temp-test-skill", &[], None).status,
            404
        );
        assert_eq!(
            http_request(port, "GET", "/api/library/shared-skill", &[], None).status,
            200
        );

        // 6. Subdirectory forced placement compiles directly into `<project>/web-ui/.claude/skills/`!
        let sub_put = http_request(
            port,
            "PUT",
            "/api/project/subdirs",
            &auth,
            Some(
                r#"{"subdir_mode":"force","rules":[{"path":"web-ui","mode":"force","skills":["shared-skill"],"scenes":["scene-beta"]}],"auto_sync":true}"#,
            ),
        );
        assert_eq!(sub_put.status, 200, "subdirs put: {}", sub_put.body);
        assert!(
            project_root
                .join("web-ui/.claude/skills/shared-skill/SKILL.md")
                .is_file(),
            "shared-skill should be compiled into forced subdirectory"
        );
        assert!(
            project_root
                .join("web-ui/.claude/skills/scene-scene-beta/SKILL.md")
                .is_file(),
            "scene-beta should be compiled into forced subdirectory"
        );

        // 7. Settings + multilingual meta-skill switching
        let meta_zh = http_request(port, "GET", "/api/meta-skill/preview?lang=zh-CN", &[], None);
        assert_eq!(meta_zh.status, 200);
        assert!(meta_zh.json()["data"]["content"]
            .as_str()
            .unwrap()
            .contains("简体中文"));

        let switch_en = http_request(
            port,
            "POST",
            "/api/meta-skill/sync-language",
            &auth,
            Some(r#"{"lang":"en","auto_sync":false}"#),
        );
        assert_eq!(switch_en.status, 200, "switch_en: {}", switch_en.body);
        assert_eq!(switch_en.json()["data"]["lang"], "en");

        let settings_put = http_request(
            port,
            "PUT",
            "/api/settings",
            &auth,
            Some(r#"{"ui_lang":"en","auto_update":true}"#),
        );
        assert_eq!(settings_put.status, 200);
        assert_eq!(settings_put.json()["data"]["ui_lang"], "en");
        assert_eq!(settings_put.json()["data"]["auto_update"], true);

        // 8. Scene & scene-member enable/disable toggles + raw binary file serving
        let create_toggle_sc = http_request(
            port,
            "POST",
            "/api/scenes",
            &auth,
            Some(r#"{"id":"toggle-lab","description":"Toggle testing scene."}"#),
        );
        assert_eq!(create_toggle_sc.status, 200);
        let add_to_toggle = http_request(
            port,
            "POST",
            "/api/scenes/toggle-lab/skills",
            &auth,
            Some(r#"{"skill_id":"shared-skill","scope":"global"}"#),
        );
        assert_eq!(add_to_toggle.status, 200);

        // Toggle member off -> reflected in bootstrap, kept in config
        let m_off = http_request(
            port,
            "PUT",
            "/api/scenes/toggle-lab/skills/shared-skill/enabled",
            &auth,
            Some(r#"{"enabled":false,"auto_sync":false}"#),
        );
        assert_eq!(m_off.status, 200, "m_off: {}", m_off.body);
        assert_eq!(m_off.json()["data"]["enabled"], false);

        // Toggle whole scene off -> enabled: false in bootstrap, skipped from active count
        let sc_off = http_request(
            port,
            "PUT",
            "/api/scenes/toggle-lab/enabled",
            &auth,
            Some(r#"{"enabled":false,"auto_sync":false}"#),
        );
        assert_eq!(sc_off.status, 200, "sc_off: {}", sc_off.body);
        assert_eq!(sc_off.json()["data"]["enabled"], false);

        let boot_toggled = http_request(port, "GET", "/api/bootstrap", &[], None).json();
        let sc_arr = boot_toggled["data"]["layer1"]["scenes"].as_array().unwrap();
        let tlab = sc_arr.iter().find(|s| s["scene_id"] == "toggle-lab").unwrap();
        assert_eq!(tlab["enabled"], false);
        assert_eq!(tlab["enabled_member_count"], 0);
        assert_eq!(tlab["members"][0]["enabled"], false);

        // Write a binary sample file into shared-skill and inspect file_entries + raw file endpoint
        let bin_dir = tmp.path().join("ss-home/store/shared-skill/assets");
        fs::create_dir_all(&bin_dir).unwrap();
        let png_sig: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        fs::write(bin_dir.join("sample.png"), png_sig).unwrap();

        let det = http_request(port, "GET", "/api/library/shared-skill", &[], None).json();
        let entries = det["data"]["file_entries"].as_array().unwrap();
        let png_entry = entries
            .iter()
            .find(|e| e["path"] == "assets/sample.png")
            .expect("png listed in file_entries");
        assert_eq!(png_entry["kind"], "image");
        assert_eq!(png_entry["size_bytes"], 8);

        let raw_png = http_request(
            port,
            "GET",
            "/api/library/shared-skill/file?path=assets%2Fsample.png",
            &[],
            None,
        );
        assert_eq!(raw_png.status, 200);
        assert_eq!(
            raw_png.headers.get("content-type").map(String::as_str),
            Some("image/png")
        );

        // Traversal attempt must be rejected with 400
        let bad_trav = http_request(
            port,
            "GET",
            "/api/library/shared-skill/file?path=..%2F..%2Fscenes.yaml",
            &[],
            None,
        );
        assert_eq!(bad_trav.status, 400);

        server.stop();
    }

    #[test]
    fn force_scene_subdir_3_level_controls_inline_scripted_skills_and_clean_stubs() {
        let tmp = TempDir::new().unwrap();
        let ctx = isolated_ctx(&tmp);
        let user_home = ctx.user_home.clone();

        // Create a scripted skill with scripts/check.sh
        let script_src = tmp.path().join("src-scripted-qa");
        create_test_skill(
            &script_src,
            "scripted-qa",
            "description: Automated QA runner with bundled script.",
            "# Scripted QA\n\nRun `scripts/check.sh` to validate.",
        );
        fs::create_dir_all(script_src.join("scripts")).unwrap();
        fs::write(script_src.join("scripts/check.sh"), "#!/bin/sh\necho qa-ok\n").unwrap();

        let server = start_server(ctx, 0).expect("start server");
        let port = server.port();
        let token = server.csrf_token().to_string();
        let origin = format!("http://127.0.0.1:{port}");
        let auth = [
            ("X-SkillScene-Token", token.as_str()),
            ("Origin", origin.as_str()),
        ];

        // Target claude-code only
        let set_tgt = http_request(
            port,
            "PUT",
            "/api/tools/targets",
            &auth,
            Some(r#"{"scope":"global","targets":["claude-code"]}"#),
        );
        assert_eq!(set_tgt.status, 200, "set_tgt: {}", set_tgt.body);

        // Add scripted skill to library and scene
        let add_sk = http_request(
            port,
            "POST",
            "/api/library/add",
            &auth,
            Some(&serde_json::json!({ "source": script_src.to_string_lossy() }).to_string()),
        );
        assert_eq!(add_sk.status, 200, "add_sk: {}", add_sk.body);

        let mk_sc = http_request(
            port,
            "POST",
            "/api/scenes",
            &auth,
            Some(r#"{"id":"qa-lab","description":"QA automation and testing workflows."}"#),
        );
        assert_eq!(mk_sc.status, 200);
        let add_mem = http_request(
            port,
            "POST",
            "/api/scenes/qa-lab/skills",
            &auth,
            Some(r#"{"skill_id":"scripted-qa","scope":"global"}"#),
        );
        assert_eq!(add_mem.status, 200);

        let claude_skills = user_home.join(".claude/skills");

        // 1. Default (Auto): scripted-qa deploys as outer Tier 0-Stub, NOT inside scene-qa-lab/references/
        let sync1 = http_request(port, "POST", "/api/sync", &auth, Some("{}"));
        assert_eq!(sync1.status, 200, "sync1: {}", sync1.body);
        assert!(
            claude_skills.join("scripted-qa/SKILL.md").is_file(),
            "Default auto mode should deploy scripted-qa as outer stub"
        );
        assert!(
            !claude_skills
                .join("scene-qa-lab/references/scripted-qa/scripts/check.sh")
                .is_file(),
            "Default auto mode should not inline scripted-qa into scene subdir"
        );

        let boot1 = http_request(port, "GET", "/api/bootstrap", &[], None).json();
        assert_eq!(boot1["data"]["force_scene_subdir"], false);
        let sc1 = boot1["data"]["layer1"]["scenes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["scene_id"] == "qa-lab")
            .unwrap();
        assert_eq!(sc1["effective_force_subdir"], false);
        assert_eq!(sc1["members"][0]["has_scripts"], true);
        assert_eq!(sc1["members"][0]["resolved_placement"], "stub");

        // 2. Per-scene force_subdir = true -> removes outer stub, inlines scripts + rewrites guide.md!
        let sc_force = http_request(
            port,
            "PUT",
            "/api/scenes/qa-lab/force-subdir",
            &auth,
            Some(r#"{"force_subdir":true,"auto_sync":true}"#),
        );
        assert_eq!(sc_force.status, 200, "sc_force: {}", sc_force.body);
        assert!(
            !claude_skills.join("scripted-qa").exists(),
            "Outer stub must be removed when scene forces subdir"
        );
        let inlined_script = claude_skills.join("scene-qa-lab/references/scripted-qa/scripts/check.sh");
        assert!(
            inlined_script.is_file(),
            "Bundled script must be materialized inside scene-qa-lab/references/scripted-qa/scripts/"
        );
        let guide = fs::read_to_string(
            claude_skills.join("scene-qa-lab/references/scripted-qa/guide.md"),
        )
        .unwrap();
        assert!(
            guide.contains("references/scripted-qa/scripts/check.sh"),
            "guide.md must rewrite script relative path: {guide}"
        );

        let boot2 = http_request(port, "GET", "/api/bootstrap", &[], None).json();
        let sc2 = boot2["data"]["layer1"]["scenes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["scene_id"] == "qa-lab")
            .unwrap();
        assert_eq!(sc2["force_subdir"], true);
        assert_eq!(sc2["effective_force_subdir"], true);
        assert_eq!(sc2["members"][0]["resolved_placement"], "subdir");

        // 3. Per-member explicit "stub" overrides scene force_subdir -> outer stub returns
        let mem_stub = http_request(
            port,
            "PUT",
            "/api/scenes/qa-lab/skills/scripted-qa/placement",
            &auth,
            Some(r#"{"mode":"stub","auto_sync":true}"#),
        );
        assert_eq!(mem_stub.status, 200, "mem_stub: {}", mem_stub.body);
        assert!(claude_skills.join("scripted-qa/SKILL.md").is_file());

        // 4. Reset scene to inherit (null) + member back to auto, then toggle Global default ON!
        let _ = http_request(
            port,
            "PUT",
            "/api/scenes/qa-lab/skills/scripted-qa/placement",
            &auth,
            Some(r#"{"mode":"auto","auto_sync":false}"#),
        );
        let _ = http_request(
            port,
            "PUT",
            "/api/scenes/qa-lab/force-subdir",
            &auth,
            Some(r#"{"force_subdir":null,"auto_sync":false}"#),
        );
        let global_on = http_request(
            port,
            "PUT",
            "/api/config/scene-subdir-policy",
            &auth,
            Some(r#"{"force_scene_subdir":true,"auto_sync":true}"#),
        );
        assert_eq!(global_on.status, 200, "global_on: {}", global_on.body);
        assert!(!claude_skills.join("scripted-qa").exists());
        assert!(inlined_script.is_file());

        // 5. Turn Global default OFF, then test per-member force_subdir!
        let _ = http_request(
            port,
            "PUT",
            "/api/config/scene-subdir-policy",
            &auth,
            Some(r#"{"force_scene_subdir":false,"auto_sync":true}"#),
        );
        assert!(claude_skills.join("scripted-qa/SKILL.md").is_file());
        let mem_force = http_request(
            port,
            "PUT",
            "/api/scenes/qa-lab/skills/scripted-qa/placement",
            &auth,
            Some(r#"{"mode":"force_subdir","auto_sync":true}"#),
        );
        assert_eq!(mem_force.status, 200, "mem_force: {}", mem_force.body);
        assert!(!claude_skills.join("scripted-qa").exists());
        assert!(inlined_script.is_file());

        server.stop();
    }

    #[test]
    fn http_auto_sync_surfaces_sync_error_and_warning_instead_of_swallowing() {
        let tmp = TempDir::new().unwrap();
        let ctx = isolated_ctx(&tmp);
        let user_home = ctx.user_home.clone();
        let sources = tmp.path().join("sources");

        let server = start_server(ctx.clone(), 0).expect("start server");
        let port = server.port();
        let token = server.csrf_token().to_string();
        let origin = format!("http://127.0.0.1:{port}");
        let auth = [
            ("X-SkillScene-Token", token.as_str()),
            ("Origin", origin.as_str()),
        ];

        // Configure claude-code target
        let _ = http_request(
            port,
            "PUT",
            "/api/tools/targets",
            &auth,
            Some(r#"{"scope":"global","targets":["claude-code"]}"#),
        );

        // Seed a scripted skill and add it to a scene with explicit `mount: inline` (triggers E_CAPABILITY_VIOLATION)
        let script_src = sources.join("broken-inline-skill");
        create_test_skill(
            &script_src,
            "broken-inline-skill",
            "description: Scripted skill forced inline to trigger compile error.",
            "Run scripts/run.sh.",
        );
        fs::create_dir_all(script_src.join("scripts")).unwrap();
        fs::write(script_src.join("scripts/run.sh"), "#!/bin/sh\necho hi\n").unwrap();

        let add_sk = http_request(
            port,
            "POST",
            "/api/library/add",
            &auth,
            Some(&serde_json::json!({ "source": script_src.to_string_lossy() }).to_string()),
        );
        assert_eq!(add_sk.status, 200);

        let mk_sc = http_request(
            port,
            "POST",
            "/api/scenes",
            &auth,
            Some(r#"{"id":"err-scene","description":"Scene with failing inline scripted skill."}"#),
        );
        assert_eq!(mk_sc.status, 200);

        let add_mem = http_request(
            port,
            "POST",
            "/api/scenes/err-scene/skills",
            &auth,
            Some(r#"{"skill_id":"broken-inline-skill","scope":"global","mount":"inline"}"#),
        );
        assert_eq!(add_mem.status, 200);

        // 1. Triggering auto_sync via content edit MUST surface `synced: false`, non-empty `sync_error`, and a warning
        let edit_res = http_request(
            port,
            "PUT",
            "/api/library/broken-inline-skill/content",
            &auth,
            Some(r#"{"description":"Updated description while inline is broken.","auto_sync":true}"#),
        );
        assert_eq!(edit_res.status, 200, "edit_res: {}", edit_res.body);
        let edit_json = edit_res.json();
        assert_eq!(edit_json["data"]["synced"], false);
        assert!(
            edit_json["data"]["sync_error"]
                .as_str()
                .unwrap_or("")
                .contains("E_CAPABILITY_VIOLATION"),
            "Expected sync_error with E_CAPABILITY_VIOLATION, got: {edit_json}"
        );
        assert!(
            edit_json["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap_or("").contains("E_CAPABILITY_VIOLATION")),
            "Expected warning describing sync error, got: {edit_json}"
        );

        // 2. Triggering auto_sync via `/api/updates/apply` MUST also surface `sync_error` instead of swallowing
        fs::write(
            script_src.join("scripts/run.sh"),
            "#!/bin/sh\necho hi-v2\n",
        )
        .unwrap();
        let upd_res = http_request(
            port,
            "POST",
            "/api/updates/apply",
            &auth,
            Some(r#"{"skill_ids":["broken-inline-skill"],"allow_removals":true,"auto_sync":true}"#),
        );
        assert_eq!(upd_res.status, 200, "upd_res: {}", upd_res.body);
        let upd_json = upd_res.json();
        assert_eq!(upd_json["data"]["synced"], false);
        assert!(
            upd_json["data"]["sync_error"]
                .as_str()
                .unwrap_or("")
                .contains("E_CAPABILITY_VIOLATION"),
            "Expected sync_error on updates/apply, got: {upd_json}"
        );

        // 3. DELETE with `auto_sync=false` must NOT secretly trigger CLI auto-sync
        let ok_src = sources.join("clean-temp");
        create_test_skill(
            &ok_src,
            "clean-temp",
            "description: Clean temp skill.",
            "Body.",
        );
        let _ = http_request(
            port,
            "POST",
            "/api/library/add",
            &auth,
            Some(&serde_json::json!({ "source": ok_src.to_string_lossy() }).to_string()),
        );
        let _ = http_request(
            port,
            "PUT",
            "/api/library/clean-temp/placement",
            &auth,
            Some(r#"{"direct":true,"auto_sync":false}"#),
        );
        assert!(!user_home.join(".claude/skills/clean-temp").exists());

        let del_res = http_request(
            port,
            "DELETE",
            "/api/library/clean-temp?prune_refs=true&auto_sync=false",
            &auth,
            None,
        );
        assert_eq!(del_res.status, 200);
        let del_json = del_res.json();
        assert_eq!(del_json["data"]["synced"], false);
        assert!(del_json["data"].get("sync_error").is_none());

        server.stop();
    }

    #[test]
    fn http_settings_mirror_interval_bootstrap_cli_update_and_schedule_status() {
        let tmp = TempDir::new().unwrap();
        let ctx = isolated_ctx(&tmp);
        let server = start_server(ctx.clone(), 0).expect("start server");
        let port = server.port();
        let token = server.csrf_token().to_string();
        let origin = format!("http://127.0.0.1:{port}");
        let auth = [
            ("X-SkillScene-Token", token.as_str()),
            ("Origin", origin.as_str()),
        ];

        // 1. Update github_mirror and update_interval_hours via PUT /api/settings
        let put1 = http_request(
            port,
            "PUT",
            "/api/settings",
            &auth,
            Some(r#"{"update_interval_hours":12,"github_mirror":"https://gh-proxy.com"}"#),
        );
        assert_eq!(put1.status, 200, "put1: {}", put1.body);
        let j1 = put1.json();
        assert_eq!(j1["data"]["update_interval_hours"], 12);
        assert_eq!(j1["data"]["github_mirror"], "https://gh-proxy.com/");

        // Clearing mirror with empty string returns null / omitted
        let put2 = http_request(
            port,
            "PUT",
            "/api/settings",
            &auth,
            Some(r#"{"github_mirror":""}"#),
        );
        assert_eq!(put2.status, 200);
        assert!(put2.json()["data"].get("github_mirror").is_none());

        // 2. Seed cached CLI version and confirm GET /api/bootstrap exposes `cli_update` & `schedule`
        {
            let db = StateDb::open(&ctx.paths.state_db()).unwrap();
            db.save_cli_update_cache(
                "9.9.9",
                "https://github.com/yjrhgvbn/skillscene/releases/tag/v9.9.9",
                &chrono::Utc::now().to_rfc3339(),
            )
            .unwrap();
        }
        let boot = http_request(port, "GET", "/api/bootstrap", &[], None);
        assert_eq!(boot.status, 200);
        let bj = boot.json();
        assert_eq!(bj["data"]["cli_update"]["update_available"], true);
        assert_eq!(bj["data"]["cli_update"]["latest_version"], "9.9.9");
        assert!(bj["data"]["schedule"]["backend"].as_str().is_some());

        // 3. GET /api/schedule returns current status cleanly
        let sched = http_request(port, "GET", "/api/schedule", &[], None);
        assert_eq!(sched.status, 200);
        assert_eq!(sched.json()["data"]["enabled"], false);

        server.stop();
    }

    #[test]
    fn http_sync_status_exposes_drift_items_and_check_error_and_handles_concurrency() {
        let tmp = TempDir::new().unwrap();
        let ctx = isolated_ctx(&tmp);
        let user_home = ctx.user_home.clone();

        // Seed 2 skills + 1 scene and compile cleanly
        let sk1 = tmp.path().join("seed-doc");
        let sk2 = tmp.path().join("seed-script");
        create_test_skill(
            &sk1,
            "seed-doc",
            "description: Pure doc skill.",
            "# Seed Doc\n",
        );
        create_test_skill(
            &sk2,
            "seed-script",
            "description: Scripted skill.",
            "# Seed Script\n",
        );
        fs::create_dir_all(sk2.join("scripts")).unwrap();
        fs::write(sk2.join("scripts/run.sh"), "#!/bin/sh\necho ok\n").unwrap();

        let server = start_server(ctx.clone(), 0).expect("start server");
        let port = server.port();
        let token = server.csrf_token().to_string();
        let origin = format!("http://127.0.0.1:{port}");
        let auth = [
            ("X-SkillScene-Token", token.as_str()),
            ("Origin", origin.as_str()),
        ];

        for (src, id) in [(&sk1, "seed-doc"), (&sk2, "seed-script")] {
            let add_body = serde_json::json!({
                "source": src.to_string_lossy(),
                "id": id,
                "overwrite": true
            })
            .to_string();
            let res = http_request(port, "POST", "/api/library/add", &auth, Some(&add_body));
            assert_eq!(res.status, 200, "add {id}: {}", res.body);
        }
        assert_eq!(
            http_request(
                port,
                "POST",
                "/api/scenes",
                &auth,
                Some(r#"{"id":"dev","description":"Dev scene","scope":"global"}"#),
            )
            .status,
            200
        );
        for id in ["seed-doc", "seed-script"] {
            assert_eq!(
                http_request(
                    port,
                    "POST",
                    "/api/scenes/dev/skills",
                    &auth,
                    Some(&format!(r#"{{"skill_id":"{id}","scope":"global"}}"#)),
                )
                .status,
                200
            );
        }
        assert_eq!(
            http_request(port, "POST", "/api/sync", &auth, Some("{}")).status,
            200
        );

        // 1. Concurrent GET /api/sync-status requests on cold cache must ALL report in_sync=true
        let mut handles = Vec::new();
        for idx in 0..6usize {
            handles.push(thread::spawn(move || {
                thread::sleep(Duration::from_millis((idx as u64) * 5));
                http_request(port, "GET", "/api/sync-status", &[], None)
            }));
        }
        for h in handles {
            let resp = h.join().unwrap();
            assert_eq!(resp.status, 200, "sync-status failed: {}", resp.body);
            let j = resp.json();
            assert_eq!(j["data"]["in_sync"], true, "unexpected false drift: {}", resp.body);
            assert_eq!(j["data"]["pending_changes"], 0);
            assert!(j["data"].get("check_error").is_none());
            assert!(j["data"].get("drift_items").is_none());
        }

        // 2. Real drift (tamper with deployed scene file) -> surfaces drift_items with kind/path/detail
        let scene_md = user_home.join(".claude/skills/scene-dev/SKILL.md");
        fs::write(&scene_md, "# tampered\n").unwrap();
        // Bump mutation_gen via harmless settings PUT so sync_status cache is invalidated
        assert_eq!(
            http_request(port, "PUT", "/api/settings", &auth, Some("{}")).status,
            200
        );
        let drift_res = http_request(port, "GET", "/api/sync-status", &[], None);
        assert_eq!(drift_res.status, 200);
        let dj = drift_res.json();
        assert_eq!(dj["data"]["in_sync"], false);
        assert!(dj["data"]["pending_changes"].as_u64().unwrap() > 0);
        assert!(dj["data"].get("check_error").is_none());
        let drift_items = dj["data"]["drift_items"]
            .as_array()
            .expect("drift_items must be present when out of sync");
        assert!(!drift_items.is_empty());
        assert_eq!(drift_items[0]["kind"], "modified_artifact");
        assert!(drift_items[0]["path"]
            .as_str()
            .unwrap()
            .contains("scene-dev"));
        assert!(!drift_items[0]["detail"].as_str().unwrap().is_empty());

        // 3. Internal check error (broken scenes.yaml referencing missing skill) -> surfaces check_error instead of fake pending_changes=1
        fs::write(
            ctx.paths.scenes_yaml(),
            "version: 1\ndefaults:\n  targets: [claude-code]\ndirect:\n  - id: missing-nonexistent-skill\nscenes: {}\n",
        )
        .unwrap();
        assert_eq!(
            http_request(port, "PUT", "/api/settings", &auth, Some("{}")).status,
            200
        );
        let err_res = http_request(port, "GET", "/api/sync-status", &[], None);
        assert_eq!(err_res.status, 200);
        let ej = err_res.json();
        assert_eq!(ej["data"]["in_sync"], false);
        assert_eq!(ej["data"]["pending_changes"], 0);
        assert_eq!(ej["data"]["drift_count"], 0);
        let check_err = ej["data"]["check_error"]
            .as_str()
            .expect("check_error must be populated on compile check failure");
        assert!(
            check_err.contains("missing-nonexistent-skill"),
            "unexpected check_error: {check_err}"
        );

        server.stop();
    }

    #[test]
    fn http_ui_server_graceful_shutdown_and_safe_restart_on_same_port() {
        let tmp = TempDir::new().unwrap();
        let ctx = isolated_ctx(&tmp);

        // 1. Start Server 1 on ephemeral port -> state file written
        let server1 = start_server(ctx.clone(), 0).expect("start server1");
        let port = server1.port();
        let state_file = ctx.paths.home().join(format!("ui-server-{port}.json"));
        assert!(
            state_file.is_file(),
            "expected UI server state file at {}",
            state_file.display()
        );

        // 2. POST /api/shutdown without CSRF token MUST be rejected with 403
        let unauth = http_request(port, "POST", "/api/shutdown", &[], Some("{}"));
        assert_eq!(unauth.status, 403);
        let still_alive = http_request(port, "GET", "/api/bootstrap", &[], None);
        assert_eq!(still_alive.status, 200);

        // 3. Starting Server 2 on the exact same port gracefully stops Server 1 and takes over
        let server2 = start_server(ctx.clone(), port)
            .expect("server2 should gracefully stop server1 and rebind the same port");
        assert_eq!(server2.port(), port);
        assert_ne!(server1.csrf_token(), server2.csrf_token());

        // Dropping Server 1 must NOT delete Server 2's state file
        drop(server1);
        assert!(
            state_file.is_file(),
            "dropping old server must not remove the new server's state file"
        );
        let boot2 = http_request(port, "GET", "/api/bootstrap", &[], None);
        assert_eq!(boot2.status, 200, "server2 bootstrap failed: {}", boot2.body);

        // 4. Stopping Server 2 cleans up the state file cleanly
        server2.stop();
        assert!(
            !state_file.exists(),
            "stopping active server must clean up its state file"
        );

        // 5. An unrelated listener on a port must NOT be killed; start_server fails cleanly
        let alien = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let alien_port = alien.local_addr().unwrap().port();
        let err = match start_server(ctx.clone(), alien_port) {
            Ok(srv) => {
                srv.stop();
                panic!("must not bind over unrelated listener");
            }
            Err(e) => e,
        };
        assert_eq!(err.code(), ErrorCode::E_IO);
        drop(alien);
    }

    #[test]
    fn http_detach_skill_source_converts_remote_skill_to_local_only() {
        let tmp = TempDir::new().unwrap();
        let ctx = isolated_ctx(&tmp);

        // Seed a local git repo and install a skill from it
        let repo = tmp.path().join("upstream-repo");
        let sk_dir = repo.join("skills/demo-remote");
        create_test_skill(
            &sk_dir,
            "demo-remote",
            "description: Remote demo skill.",
            "# Demo Remote\n",
        );
        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .current_dir(&repo)
                .env("GIT_AUTHOR_NAME", "Tester")
                .env("GIT_AUTHOR_EMAIL", "tester@example.com")
                .env("GIT_COMMITTER_NAME", "Tester")
                .env("GIT_COMMITTER_EMAIL", "tester@example.com")
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success());
        };
        run_git(&["init"]);
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "init"]);

        let server = start_server(ctx.clone(), 0).expect("start server");
        let port = server.port();
        let token = server.csrf_token().to_string();
        let origin = format!("http://127.0.0.1:{port}");
        let auth = [
            ("X-SkillScene-Token", token.as_str()),
            ("Origin", origin.as_str()),
        ];

        let add_body = serde_json::json!({
            "source": format!("file://{}#skills/demo-remote", repo.display()),
            "id": "demo-remote",
            "overwrite": true
        })
        .to_string();
        let add_res = http_request(port, "POST", "/api/library/add", &auth, Some(&add_body));
        assert_eq!(add_res.status, 200, "add failed: {}", add_res.body);

        // Seed a source_missing status to verify detach clears it
        {
            let db = StateDb::open(&ctx.paths.state_db()).unwrap();
            db.upsert_skill_update_status(&SkillUpdateStatusRecord {
                skill_id: "demo-remote".to_string(),
                remote_commit: Some("deadbeef".to_string()),
                update_available: false,
                status: "source_missing".to_string(),
                message: Some("Upstream path missing SKILL.md".to_string()),
                checked_at: chrono::Utc::now().to_rfc3339(),
            })
            .unwrap();
        }

        // 1. Missing CSRF -> 403
        let no_csrf = http_request(
            port,
            "POST",
            "/api/library/demo-remote/detach-source",
            &[],
            Some("{}"),
        );
        assert_eq!(no_csrf.status, 403);

        // 2. Detach succeeds, clears remote metadata & status, preserves disk files
        let skill_md = ctx.paths.skill_dir("demo-remote").join("SKILL.md");
        let orig_content = fs::read_to_string(&skill_md).unwrap();
        let detach = http_request(
            port,
            "POST",
            "/api/library/demo-remote/detach-source",
            &auth,
            Some("{}"),
        );
        assert_eq!(detach.status, 200, "detach failed: {}", detach.body);
        let dj = detach.json();
        assert_eq!(dj["data"]["skill_id"], "demo-remote");
        assert_eq!(dj["data"]["record"]["source_type"], "local");
        assert_eq!(dj["data"]["record"]["source_uri"], "");
        assert!(dj["data"]["record"]["resolved_commit"].is_null());
        assert_eq!(fs::read_to_string(&skill_md).unwrap(), orig_content);

        // 3. Bootstrap reflects local source and local_only update status
        let boot = http_request(port, "GET", "/api/bootstrap", &[], None).json();
        let item = boot["data"]["library"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "demo-remote")
            .expect("demo-remote in bootstrap");
        assert_eq!(item["source_type"], "local");
        assert_eq!(item["source_uri"], "");
        assert_eq!(item["update_status"]["status"], "local_only");
        assert_eq!(item["update_status"]["update_available"], false);

        // 4. Non-existent skill -> 404
        let missing = http_request(
            port,
            "POST",
            "/api/library/no-such-skill/detach-source",
            &auth,
            Some("{}"),
        );
        assert_eq!(missing.status, 404);
        assert_eq!(missing.json()["errors"][0]["code"], "E_NOT_FOUND");

        server.stop();
    }
}
