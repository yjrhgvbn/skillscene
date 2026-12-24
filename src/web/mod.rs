use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use serde::{Deserialize, Serialize};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

use crate::adapters::ToolRegistry;
use crate::cli::commands::{
    add_custom_tool_impl, add_skill_to_scene_impl, create_scene_impl, delete_scene_impl,
    demote_skill_impl, edit_scene_impl, handle_clean, handle_compile, handle_lib, list_tools_impl,
    promote_skill_impl, remove_custom_tool_impl, remove_skill_from_scene_impl, run_undo_impl,
    set_project_strategy_impl, set_targets_impl, trust_skill_impl, untrust_skill_impl,
};
use crate::cli::inspect::{
    compute_audit, compute_doctor, compute_status, AuditReport, DoctorReport, HostBudgetSummary,
    StatusReport,
};
use crate::cli::{
    CleanArgs, CliContext, CommandOutput, CompileArgs, DemoteTierArg, LibCommand, PromoteTierArg,
    ScopeArg, SingleScopeArg,
};
use crate::compiler::planner::CompileScope;
use crate::compiler::{compile, preview_scene, CompileOptions, ScenePreview, ScenePreviewRequest};
use crate::error::{AppError, ErrorCode, ErrorDetail, JsonEnvelope, Result};
use crate::schema::{
    find_skill_md_file, parse_skill_md_lenient, scan_skill_dir_lenient, validate_skill_id,
    AgentsMdMode, CustomToolConfig, GitStrategy, GlobalConfig, ProjectConfig, RiskLevel,
    SceneMountMode, SceneSkillEntry, SceneTrigger, SkillCapability, Tier1CapabilityPolicy,
    ToolCategory, ToolTarget, TriggerMode, DEFAULT_MAX_SCENE_BODY_KB,
};
use crate::search::{find, load, sync_index};
use crate::store::{
    add_skills_batch, adopt_skill, generate_csrf_token, hash_directory, inspect_source,
    list_skills, list_snapshots, scan_tools, set_skill_note, tool_roots_for_home, BatchAddOptions,
    ListSkillsFilter, ProcessLock, SkillRecord, SkillScenePaths, StateDb,
};

const INDEX_HTML: &str = include_str!("../../ui/index.html");
const STYLES_CSS: &str = include_str!("../../ui/styles.css");
const APP_JS: &str = include_str!("../../ui/app.js");
const CSRF_PLACEHOLDER: &str = "__SKILLSCENE_CSRF_TOKEN__";
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
const ANTIGRAVITY_TOKENS_BUDGET: usize = 20_000;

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
    server: Arc<Server>,
    handle: Option<JoinHandle<()>>,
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

    /// Gracefully signals the server loop to exit and joins the background thread.
    pub fn stop(mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.server.unblock();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for RunningWebServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.server.unblock();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Clone)]
struct ServerState {
    ctx: CliContext,
    port: u16,
    csrf_token: String,
}

/// Starts the embedded Web UI server on a background thread (strictly bound to `127.0.0.1`).
pub fn start_server(ctx: CliContext, port: u16) -> Result<RunningWebServer> {
    ctx.paths.ensure_layout()?;
    let server = Server::http(("127.0.0.1", port)).map_err(|e| {
        AppError::io_msg(format!(
            "Failed to bind local Web UI server on 127.0.0.1:{}: {}",
            port, e
        ))
    })?;
    let actual_port = server
        .server_addr()
        .to_ip()
        .map(|addr| addr.port())
        .unwrap_or(port);
    let csrf_token = generate_csrf_token()?;

    let server = Arc::new(server);
    let shutdown = Arc::new(AtomicBool::new(false));
    let state = ServerState {
        ctx,
        port: actual_port,
        csrf_token: csrf_token.clone(),
    };

    let bg_server = Arc::clone(&server);
    let bg_shutdown = Arc::clone(&shutdown);
    let handle = thread::spawn(move || {
        serve_loop(&bg_server, &state, &bg_shutdown);
    });

    Ok(RunningWebServer {
        port: actual_port,
        csrf_token,
        shutdown,
        server,
        handle: Some(handle),
    })
}

/// Runs the embedded local Web UI server synchronously on `127.0.0.1:<port>` until stopped.
/// Returns the actual bound TCP port.
pub fn serve(ctx: &CliContext, opts: ServeOptions) -> Result<u16> {
    ctx.paths.ensure_layout()?;
    let server = Server::http(("127.0.0.1", opts.port)).map_err(|e| {
        AppError::io_msg(format!(
            "Failed to bind local Web UI server on 127.0.0.1:{}: {}",
            opts.port, e
        ))
    })?;
    let actual_port = server
        .server_addr()
        .to_ip()
        .map(|addr| addr.port())
        .unwrap_or(opts.port);
    let csrf_token = generate_csrf_token()?;
    let url = format!("http://127.0.0.1:{actual_port}");

    println!("SkillScene UI running at {url} (press Ctrl+C to stop)");
    if opts.open_browser {
        open_in_browser(&url);
    }

    let state = ServerState {
        ctx: ctx.clone(),
        port: actual_port,
        csrf_token,
    };
    let shutdown = AtomicBool::new(false);
    serve_loop(&server, &state, &shutdown);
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

fn serve_loop(server: &Server, state: &ServerState, shutdown: &AtomicBool) {
    for request in server.incoming_requests() {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        handle_request(request, state);
    }
}

// ============================================================================
// HTTP Response, Security Guardrails & URL Helpers
// ============================================================================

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
    let mut response = Response::from_data(payload.body)
        .with_status_code(StatusCode(payload.status));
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
    serde_json::from_slice(&buf).map_err(|e| {
        AppError::invalid_config(format!("Malformed JSON request body: {}", e))
    })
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
    let payload = match dispatch(&mut request, &method, &seg_refs, &query, state) {
        Ok(p) => p,
        Err(err) => HttpPayload::from_error(&err),
    };
    respond_payload(request, payload);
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
        (Method::Get, ["styles.css"]) => {
            return Ok(HttpPayload::static_asset(
                "text/css; charset=utf-8",
                STYLES_CSS.as_bytes().to_vec(),
                None,
            ));
        }
        (Method::Get, ["app.js"]) => {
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
        // 1. Overview, Live Sync Status & System Helpers
        (Method::Get, ["api", "overview"]) => api_overview(ctx, query),
        (Method::Get, ["api", "sync-status"]) => api_sync_status(ctx),
        (Method::Post, ["api", "system", "pick-folder"]) => api_system_pick_folder(request),

        // 2. Central Library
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
                "scan" | "adopt" | "adopt-batch" | "add" | "add-batch" | "inspect-source"
            ) =>
        {
            api_library_detail(ctx, skill_id)
        }
        (Method::Post, ["api", "library", skill_id, "trust"]) => {
            let body: TrustBody = read_json_body(request)?;
            api_library_trust(ctx, skill_id, body.trusted)
        }
        (Method::Put, ["api", "library", skill_id, "note"]) => {
            let body: NoteBody = read_json_body(request)?;
            api_library_set_note(ctx, skill_id, body.note)
        }
        (Method::Delete, ["api", "library", skill_id]) => {
            let prune_refs = query
                .get("prune_refs")
                .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            let out = handle_lib(
                ctx,
                LibCommand::Remove {
                    id: (*skill_id).to_string(),
                    prune_refs,
                },
            )?;
            Ok(HttpPayload::from_command_output(out))
        }

        // 3. Config & Direct Tier 0
        (Method::Get, ["api", "config"]) => api_config(ctx),
        (Method::Post, ["api", "direct", "promote"]) => {
            let body: PromoteBody = read_json_body(request)?;
            api_direct_promote(ctx, body)
        }
        (Method::Post, ["api", "direct", "demote"]) => {
            let body: DemoteBody = read_json_body(request)?;
            api_direct_demote(ctx, body)
        }

        // 4. Scenes Orchestration & Live Preview
        (Method::Post, ["api", "scenes"]) => {
            let body: CreateSceneBody = read_json_body(request)?;
            api_scene_create(ctx, body)
        }
        (Method::Put, ["api", "scenes", scene_id]) => {
            let body: EditSceneBody = read_json_body(request)?;
            api_scene_edit(ctx, scene_id, body)
        }
        (Method::Delete, ["api", "scenes", scene_id]) => {
            let scope = parse_single_scope(query.get("scope").map(String::as_str))?;
            let (res, warnings) = delete_scene_impl(ctx, scene_id, scope)?;
            Ok(HttpPayload::ok_with_meta(res, warnings, Vec::new()))
        }
        (Method::Post, ["api", "scenes", scene_id, "skills"]) => {
            let body: AddSceneSkillBody = read_json_body(request)?;
            api_scene_add_skill(ctx, scene_id, body)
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
        (Method::Get, ["api", "tools"]) => api_tools_list(ctx, query),
        (Method::Put, ["api", "tools", "targets"]) => {
            let body: SetTargetsBody = read_json_body(request)?;
            api_tools_set_targets(ctx, body)
        }
        (Method::Post, ["api", "tools", "custom"]) => {
            let body: AddCustomToolBody = read_json_body(request)?;
            api_tools_add_custom(ctx, body)
        }
        (Method::Delete, ["api", "tools", "custom", key]) => api_tools_remove_custom(ctx, key),

        // 7. Tier 2 Search Playground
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
struct TrustBody {
    trusted: bool,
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

fn compute_max_scene_body_bytes(
    ctx: &CliContext,
    scope: CompileScope,
    status: &StatusReport,
) -> (usize, usize) {
    let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml()).unwrap_or_default();
    let max_limit = global_cfg
        .defaults
        .budget_guard
        .max_scene_body_kb
        .max(DEFAULT_MAX_SCENE_BODY_KB)
        * 1000;
    let Ok(db) = StateDb::open(&ctx.paths.state_db()) else {
        return (0, max_limit);
    };
    let project_opt = if ctx.project_root.join(".skillscene.yaml").is_file() {
        Some(ctx.project_root.as_path())
    } else {
        None
    };

    let mut max_bytes = 0usize;
    for sec in [&status.global, &status.project].into_iter().flatten() {
        for sc in &sec.declared_scenes {
            let preview_scope = if sec.scope == "project" {
                CompileScope::Project
            } else {
                scope
            };
            if let Ok(prev) = preview_scene(
                &ctx.paths,
                &db,
                &ScenePreviewRequest {
                    scene_id: &sc.scene_id,
                    scope: preview_scope,
                    project_root: project_opt,
                    user_home: &ctx.user_home,
                    target: Some(ToolTarget::antigravity()),
                    allow_downgrade: true,
                },
            ) {
                max_bytes = max_bytes.max(prev.entry_body_bytes);
            }
        }
    }
    (max_bytes, max_limit)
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

fn api_overview(ctx: &CliContext, query: &BTreeMap<String, String>) -> Result<HttpPayload> {
    let scope_arg = parse_scope_arg(query.get("scope").map(String::as_str))?;
    let scope: CompileScope = scope_arg.into();

    let (status, warnings) = compute_status(ctx, scope)?;
    let doctor = compute_doctor(ctx)?;
    let audit = compute_audit(ctx, 30)?;

    let mut tier0_count = 0usize;
    let mut tier0_stub_count = 0usize;
    let mut tier1_scene_count = 0usize;
    for sec in [&status.global, &status.project].into_iter().flatten() {
        tier0_count += sec.declared_direct.len();
        tier0_stub_count += sec.tier0_stub_count;
        tier1_scene_count += sec.declared_scenes.len();
    }

    let (max_scene_body_bytes, max_scene_body_limit_bytes) =
        compute_max_scene_body_bytes(ctx, scope, &status);
    let host_budgets =
        aggregate_host_budgets(&status, max_scene_body_bytes, max_scene_body_limit_bytes);

    let has_project = ctx.project_root.join(".skillscene.yaml").is_file();
    let payload = OverviewResponse {
        project_root: ctx.project_root.to_string_lossy().into_owned(),
        has_project,
        home: status.home.clone(),
        version: status.version.clone(),
        can_pick_folder: cfg!(target_os = "macos"),
        counts: OverviewCounts {
            library_total: status.library_total,
            tier0_count,
            tier0_stub_count,
            tier1_scene_count,
            tier2_pool_count: status.tier2_pool_count,
        },
        status,
        doctor,
        audit,
        host_budgets,
    };
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
}

#[derive(Debug, Serialize)]
struct SyncStatusResponse {
    in_sync: bool,
    pending_changes: usize,
    drift_count: usize,
    affected_tools: Vec<String>,
    affected_scopes: Vec<String>,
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

fn api_sync_status(ctx: &CliContext) -> Result<HttpPayload> {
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
                }
            }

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
            };
            Ok(HttpPayload::ok_with_meta(
                payload,
                report.warnings,
                Vec::new(),
            ))
        }
        Err(err) => {
            let payload = SyncStatusResponse {
                in_sync: false,
                pending_changes: 1,
                drift_count: 1,
                affected_tools: Vec::new(),
                affected_scopes: vec!["global".to_string()],
            };
            Ok(HttpPayload::ok_with_meta(
                payload,
                vec![err.to_string()],
                Vec::new(),
            ))
        }
    }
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

fn api_library_inspect_source(
    ctx: &CliContext,
    body: InspectSourceBody,
) -> Result<HttpPayload> {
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

/// Verifies live on-disk directory SHA-256 against `trusted_scripts` so tampering with
/// a previously trusted skill immediately invalidates `trusted` and downgrades `risk_level`.
fn reconcile_live_skill_trust(paths: &SkillScenePaths, db: &StateDb, record: &mut SkillRecord) {
    let needs_check = record.trusted
        || matches!(
            record.risk_level,
            RiskLevel::ScriptsReviewed | RiskLevel::ScriptsUnreviewed
        )
        || record.capabilities.iter().any(|c| {
            matches!(
                c,
                SkillCapability::HasScripts | SkillCapability::DynamicCommandPreprocess
            )
        });
    if !needs_check {
        return;
    }

    let skill_dir = paths.skill_dir(&record.id);
    let Ok(live_sha) = hash_directory(&skill_dir) else {
        return;
    };
    record.content_sha256 = live_sha.clone();

    let live_trusted = db.is_skill_trusted(&record.id, &live_sha).unwrap_or(false);
    let effective_risk = db
        .effective_risk_level(&record.id, record.risk_level, &live_sha)
        .unwrap_or(record.risk_level);

    record.trusted = live_trusted;
    record.risk_level = effective_risk;
    if live_trusted {
        if record.trusted_at.is_none() {
            record.trusted_at = db
                .get_script_trust(&record.id)
                .ok()
                .flatten()
                .map(|t| t.trusted_at);
        }
    } else {
        record.trusted_at = None;
    }
}

fn api_library_list(ctx: &CliContext) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let db = StateDb::open(&ctx.paths.state_db())?;
    let records = list_skills(&db, &ListSkillsFilter::default())?;
    let global_cfg = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let project_cfg = if ctx.project_root.join(".skillscene.yaml").is_file() {
        ProjectConfig::load_with_local(&ctx.project_root)
            .ok()
            .map(|l| l.config)
    } else {
        None
    };

    let items: Vec<LibrarySkillItem> = records
        .into_iter()
        .map(|mut rec| {
            reconcile_live_skill_trust(&ctx.paths, &db, &mut rec);
            let is_pure = rec.capabilities.is_empty()
                || (rec.capabilities.len() == 1
                    && rec.capabilities[0] == SkillCapability::PureKnowledge);
            let script_files = scan_skill_dir_lenient(&ctx.paths.skill_dir(&rec.id))
                .map(|(a, _)| a.script_files)
                .unwrap_or_default();
            let mounts = compute_skill_mounts(&rec.id, is_pure, &global_cfg, project_cfg.as_ref());
            LibrarySkillItem {
                record: rec,
                script_files,
                mounts,
            }
        })
        .collect();

    Ok(HttpPayload::ok(serde_json::json!({
        "total": items.len(),
        "skills": items,
    })))
}

fn api_library_detail(ctx: &CliContext, skill_id: &str) -> Result<HttpPayload> {
    validate_skill_id(skill_id)?;
    ctx.paths.ensure_layout()?;
    let db = StateDb::open(&ctx.paths.state_db())?;
    let mut record = db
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

    reconcile_live_skill_trust(&ctx.paths, &db, &mut record);
    let (mut analysis, warnings) = scan_skill_dir_lenient(&skill_dir)?;
    analysis.risk_level = record.risk_level;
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

    let payload = serde_json::json!({
        "record": record,
        "analysis": analysis,
        "raw_skill_md": raw_skill_md,
        "body": parsed.body,
        "frontmatter": parsed.frontmatter,
        "note": record.note,
        "note_updated_at": record.note_updated_at,
        "trusted": record.trusted,
        "trusted_at": record.trusted_at,
        "script_files": analysis.script_files,
        "resource_files": analysis.resource_files,
        "mounts": mounts,
        "skill_root": skill_dir.canonicalize().unwrap_or(skill_dir).to_string_lossy().into_owned(),
    });
    Ok(HttpPayload::ok_with_meta(payload, warnings, Vec::new()))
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

fn api_library_trust(ctx: &CliContext, skill_id: &str, trusted: bool) -> Result<HttpPayload> {
    if trusted {
        let res = trust_skill_impl(ctx, skill_id)?;
        let payload = serde_json::json!({
            "skill_id": res.skill_id,
            "trusted": true,
            "trusted_sha256": res.trusted_sha256,
            "trusted_at": res.trusted_at,
            "risk_level": res.effective_risk_level,
            "effective_risk_level": res.effective_risk_level,
            "previous_risk_level": res.previous_risk_level,
        });
        Ok(HttpPayload::ok(payload))
    } else {
        let res = untrust_skill_impl(ctx, skill_id)?;
        let payload = serde_json::json!({
            "skill_id": res.skill_id,
            "trusted": false,
            "was_trusted": res.was_trusted,
            "risk_level": res.effective_risk_level,
            "effective_risk_level": res.effective_risk_level,
        });
        Ok(HttpPayload::ok(payload))
    }
}

fn api_config(ctx: &CliContext) -> Result<HttpPayload> {
    ctx.paths.ensure_layout()?;
    let global = GlobalConfig::load_or_default(&ctx.paths.scenes_yaml())?;
    let has_project = ctx.project_root.join(".skillscene.yaml").is_file();
    let (project, has_local_override, warnings) = if has_project {
        match ProjectConfig::load_with_local(&ctx.project_root) {
            Ok(loaded) => (Some(loaded.config), loaded.has_local_override, loaded.warnings),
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
            let global_display = if a.global_skills_dir.starts_with('/')
                || a.global_skills_dir.starts_with("~/")
            {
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

fn api_tools_list(ctx: &CliContext, query: &BTreeMap<String, String>) -> Result<HttpPayload> {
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
    let out = list_tools_impl(ctx, category, detected_only)?;
    Ok(HttpPayload::ok(out))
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

fn api_scene_add_skill(
    ctx: &CliContext,
    scene_id: &str,
    body: AddSceneSkillBody,
) -> Result<HttpPayload> {
    let scope = parse_single_scope(body.scope.as_deref())?;
    let entry = SceneSkillEntry {
        id: body.skill_id.trim().to_string(),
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
    let scope: CompileScope = parse_scope_arg(
        query
            .get("scope")
            .map(String::as_str)
            .or(Some("global")),
    )?
    .into();
    let target = match query.get("target").map(|s| s.trim()).filter(|s| !s.is_empty()) {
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
                "trusted": m.trusted,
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
        let body = String::from_utf8(body_bytes).expect("utf8 http body");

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
        assert_eq!(idx.headers.get("cache-control").map(String::as_str), Some("no-store"));
        assert!(!idx.body.contains(CSRF_PLACEHOLDER));
        assert!(idx.body.contains(&token));

        let css = http_request(port, "GET", "/styles.css", &[], None);
        assert_eq!(css.status, 200);
        assert!(css.headers.get("content-type").unwrap().contains("text/css"));
        assert!(css.body.contains("--bg-canvas"));

        let js = http_request(port, "GET", "/app.js", &[], None);
        assert_eq!(js.status, 200);
        assert!(js.headers.get("content-type").unwrap().contains("javascript"));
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
    fn full_http_business_loop_with_stub_trust_preview_compile_search_and_undo() {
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
        let add1 = http_request(port, "POST", "/api/library/add", &auth_headers, Some(&add1_body));
        assert_eq!(add1.status, 200, "add1 failed: {}", add1.body);
        assert_eq!(add1.json()["data"]["record"]["id"], "react-craft");

        let add2_body = serde_json::json!({
            "source": script_src.to_string_lossy(),
            "id": "deploy-helper"
        })
        .to_string();
        let add2 = http_request(port, "POST", "/api/library/add", &auth_headers, Some(&add2_body));
        assert_eq!(add2.status, 200, "add2 failed: {}", add2.body);
        assert_eq!(add2.json()["data"]["record"]["risk_level"], "scripts_unreviewed");

        // 3. GET /api/library/:id detail check
        let detail = http_request(port, "GET", "/api/library/deploy-helper", &[], None);
        assert_eq!(detail.status, 200);
        let detail_json = detail.json();
        assert_eq!(detail_json["data"]["trusted"], false);
        assert!(detail_json["data"]["raw_skill_md"]
            .as_str()
            .unwrap()
            .contains("context: fork"));

        // 4. POST /api/library/:id/trust -> upgrades to scripts_reviewed
        let trust = http_request(
            port,
            "POST",
            "/api/library/deploy-helper/trust",
            &auth_headers,
            Some(r#"{"trusted":true}"#),
        );
        assert_eq!(trust.status, 200, "trust failed: {}", trust.body);
        assert_eq!(trust.json()["data"]["trusted"], true);
        assert_eq!(trust.json()["data"]["risk_level"], "scripts_reviewed");

        // 5. POST /api/scenes -> create frontend-suite
        let create_scene = http_request(
            port,
            "POST",
            "/api/scenes",
            &auth_headers,
            Some(r#"{"id":"frontend-suite","description":"Frontend React and release engineering workflows.","mode":"explicit"}"#),
        );
        assert_eq!(create_scene.status, 200, "create scene failed: {}", create_scene.body);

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
            Some(r#"{"skill_id":"deploy-helper","mount":"auto","use_when":"Running pre-release checks"}"#),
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
        assert_eq!(prev_json["data"]["stub_entries"].as_array().unwrap().len(), 1);
        assert_eq!(prev_json["data"]["stub_entries"][0]["skill_id"], "deploy-helper");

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
        let stub_md = fs::read_to_string(
            user_home.join(".claude/skills/deploy-helper/SKILL.md"),
        )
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
        let snap_list = snaps.json()["data"]["snapshots"].as_array().unwrap().clone();
        assert!(!snap_list.is_empty());

        let undo = http_request(port, "POST", "/api/undo", &auth_headers, Some("{}"));
        assert_eq!(undo.status, 200, "undo failed: {}", undo.body);
        assert_eq!(undo.json()["ok"], true);

        let cfg_after = http_request(port, "GET", "/api/config", &[], None);
        assert_eq!(cfg_after.status, 200);
        assert_eq!(
            cfg_after.json()["data"]["global"]["scenes"]["frontend-suite"]["trigger"]["description"],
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
        assert_eq!(scan.json()["data"]["discovered"][0]["suggested_id"], "perf-checklist");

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
        assert_eq!(blocked.status, 409, "expected 409 shared gate: {}", blocked.body);
        assert_eq!(blocked.json()["errors"][0]["code"], "E_SHARED_DIR_IMPACT");

        // Confirm --shared succeeds and writes to .agents/skills/perf-checklist
        let applied = http_request(
            port,
            "POST",
            "/api/compile",
            &auth_headers,
            Some(r#"{"scope":"project","dry_run":false,"shared":true}"#),
        );
        assert_eq!(applied.status, 200, "shared compile failed: {}", applied.body);
        assert!(project_root.join(".agents/skills/perf-checklist/SKILL.md").is_file());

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
    fn library_endpoints_detect_live_disk_script_tampering_and_revoke_trust() {
        let tmp = TempDir::new().unwrap();
        let ctx = isolated_ctx(&tmp);
        let store_dir = ctx.paths.store_dir();

        let script_src = tmp.path().join("src-tamper-skill");
        create_test_skill(
            &script_src,
            "tamper-skill",
            "description: Security audit helper.",
            "# Tamper Skill\nRuns scripts/audit.sh",
        );
        fs::create_dir_all(script_src.join("scripts")).unwrap();
        fs::write(script_src.join("scripts/audit.sh"), "#!/bin/sh\necho clean\n").unwrap();

        let server = start_server(ctx, 0).expect("start server");
        let port = server.port();
        let token = server.csrf_token().to_string();
        let origin = format!("http://127.0.0.1:{port}");
        let auth_headers = [
            ("X-SkillScene-Token", token.as_str()),
            ("Origin", origin.as_str()),
        ];

        // 1. Add and trust the scripted skill
        let add_body = serde_json::json!({
            "source": script_src.to_string_lossy(),
            "id": "tamper-skill"
        })
        .to_string();
        assert_eq!(
            http_request(port, "POST", "/api/library/add", &auth_headers, Some(&add_body)).status,
            200
        );
        assert_eq!(
            http_request(
                port,
                "POST",
                "/api/library/tamper-skill/trust",
                &auth_headers,
                Some(r#"{"trusted":true}"#),
            )
            .status,
            200
        );

        let before_detail = http_request(port, "GET", "/api/library/tamper-skill", &[], None).json();
        assert_eq!(before_detail["data"]["trusted"], true);
        assert_eq!(before_detail["data"]["record"]["risk_level"], "scripts_reviewed");
        let original_sha = before_detail["data"]["record"]["content_sha256"]
            .as_str()
            .unwrap()
            .to_string();

        // 2. Tamper directly with the script on disk inside ~/.skillscene/store/
        fs::write(
            store_dir.join("tamper-skill/scripts/audit.sh"),
            "#!/bin/sh\necho TAMPERED\n",
        )
        .unwrap();

        // 3. Both GET /api/library and GET /api/library/:id must IMMEDIATELY revoke trust & update hash
        let after_list = http_request(port, "GET", "/api/library", &[], None).json();
        let item = after_list["data"]["skills"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "tamper-skill")
            .expect("tamper-skill in list");
        assert_eq!(item["trusted"], false);
        assert!(item["trusted_at"].is_null());
        assert_eq!(item["risk_level"], "scripts_unreviewed");
        assert_ne!(item["content_sha256"].as_str().unwrap(), original_sha);

        let after_detail = http_request(port, "GET", "/api/library/tamper-skill", &[], None).json();
        assert_eq!(after_detail["data"]["trusted"], false);
        assert!(after_detail["data"]["trusted_at"].is_null());
        assert_eq!(after_detail["data"]["record"]["trusted"], false);
        assert_eq!(after_detail["data"]["record"]["risk_level"], "scripts_unreviewed");
        assert_eq!(after_detail["data"]["analysis"]["risk_level"], "scripts_unreviewed");
        assert_ne!(
            after_detail["data"]["record"]["content_sha256"].as_str().unwrap(),
            original_sha
        );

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
            http_request(port, "POST", "/api/library/add", &auth_headers, Some(&add_body)).status,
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
        assert!(shared_unmanaged.is_dir(), "dry-run must not delete shared dir");

        // 2. Non-dry-run takeover without shared=true hits 409 E_SHARED_DIR_IMPACT
        let blocked = http_request(
            port,
            "POST",
            "/api/compile",
            &auth_headers,
            Some(r#"{"scope":"global","targets":["codex"],"dry_run":false,"takeover":true,"shared":false}"#),
        );
        assert_eq!(blocked.status, 409, "expected 409 shared gate: {}", blocked.body);
        assert_eq!(blocked.json()["errors"][0]["code"], "E_SHARED_DIR_IMPACT");

        // 3. Non-dry-run takeover with shared=true applies cleanly, backs up real dirs, preserves `.system`
        let applied = http_request(
            port,
            "POST",
            "/api/compile",
            &auth_headers,
            Some(r#"{"scope":"global","targets":["codex"],"dry_run":false,"takeover":true,"shared":true}"#),
        );
        assert_eq!(applied.status, 200, "takeover apply failed: {}", applied.body);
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
        assert!(dot_system_file.is_file(), ".system must remain completely intact");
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
        assert_eq!(del.status, 200, "delete with prune_refs failed: {}", del.body);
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

        // 1. Add and trust the skill, snapshot original SKILL.md bytes & content_sha256
        let add_body = serde_json::json!({
            "source": src.to_string_lossy(),
            "id": "noted-skill"
        })
        .to_string();
        assert_eq!(
            http_request(port, "POST", "/api/library/add", &auth_headers, Some(&add_body)).status,
            200
        );
        assert_eq!(
            http_request(
                port,
                "POST",
                "/api/library/noted-skill/trust",
                &auth_headers,
                Some(r#"{"trusted":true}"#),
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

        // 4. GET /api/library and GET /api/library/:id both return the note; disk & SHA & trust unchanged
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
        assert_eq!(list_item["trusted"], true);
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
        assert_eq!(detail_json["data"]["trusted"], true);
        assert_eq!(detail_json["data"]["record"]["content_sha256"], original_sha);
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
        assert_eq!(all_res.status, 200, "GET /api/tools failed: {}", all_res.body);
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
        assert!(!add_json["data"]["snapshot_id"]
            .as_str()
            .unwrap()
            .is_empty());

        let custom_list =
            http_request(port, "GET", "/api/tools?category=custom", &[], None).json();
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
        assert_eq!(del_res.status, 200, "delete custom failed: {}", del_res.body);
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
        assert_eq!(overview["data"]["can_pick_folder"], cfg!(target_os = "macos"));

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
        assert_eq!(add_synced.status, 200, "pre-add failed: {}", add_synced.body);

        let old_v1 = tmp.path().join("old-has-update");
        create_test_skill(
            &old_v1,
            "has-update",
            "description: Older v1",
            "# Old v1",
        );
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
        assert_eq!(trav.status, 409, "expected 409 traversal block: {}", trav.body);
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
}
