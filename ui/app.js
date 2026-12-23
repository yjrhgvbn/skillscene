'use strict';

// ============================================================================
// Constants & Static Metadata
// ============================================================================

const CSRF_TOKEN =
  document.querySelector('meta[name="skillscene-token"]')?.getAttribute('content') || '';

const TOP5_TOOLS = [
  {
    key: 'claude-code',
    display_name: 'Claude Code',
    global_rel_dir: '~/.claude/skills',
    project_native_rel_dir: '.claude/skills',
    supports_shared_agents_dir: false,
    default_selected: true,
  },
  {
    key: 'codex',
    display_name: 'Codex CLI',
    global_rel_dir: '~/.codex/skills',
    project_native_rel_dir: '.agents/skills',
    supports_shared_agents_dir: true,
    default_selected: true,
  },
  {
    key: 'antigravity',
    display_name: 'Antigravity',
    global_rel_dir: '~/.gemini/config/skills',
    project_native_rel_dir: '.agents/skills',
    supports_shared_agents_dir: true,
    default_selected: true,
  },
  {
    key: 'grok-build',
    display_name: 'Grok Build (Cursor)',
    global_rel_dir: '~/.cursor/skills',
    project_native_rel_dir: '.cursor/skills',
    supports_shared_agents_dir: true,
    default_selected: false,
  },
  {
    key: 'gemini-cli',
    display_name: 'Gemini CLI',
    global_rel_dir: '~/.gemini/skills',
    project_native_rel_dir: '.gemini/skills',
    supports_shared_agents_dir: true,
    default_selected: false,
  },
];

const CAPABILITY_LABELS = {
  pure_knowledge: '纯知识',
  has_scripts: '含脚本',
  allowed_tools: '工具白名单',
  disallowed_tools: '工具黑名单',
  context_fork: 'Fork',
  hooks: 'Hooks',
  paths_globs: '路径规则',
  disable_model_invocation: '禁模型直调',
  dynamic_command_preprocess: '动态命令',
  openai_agent_policy: 'Agent 策略',
};

const PERMISSION_CAPS = new Set([
  'allowed_tools',
  'disallowed_tools',
  'hooks',
  'paths_globs',
  'dynamic_command_preprocess',
  'openai_agent_policy',
]);

const SCENE_ID_RE = /^[a-z0-9]+(-[a-z0-9]+)*$/;
const TEXT_ENCODER = new TextEncoder();

// ============================================================================
// Reactive Application State
// ============================================================================

const state = {
  activeView: 'overview',
  overviewScope: 'all',
  overview: null,
  config: null,
  libraryRaw: [],
  library: [],
  libSearch: '',
  libTierFilter: 'all',
  libCapFilter: 'all',

  selectedSceneId: null,
  scenePreview: null,
  scenePreviewLoading: false,

  deployScope: 'all',
  deployTargets: new Set(['claude-code', 'codex', 'antigravity']),
  deployTargetsInitialized: false,
  deploy: {
    takeover: false,
    takeoverPreviewKey: null,
    takeoverPreviewCount: 0,
    takeoverConfirmed: false,
  },
  deployLastResult: null,
  deployLastOp: null, // { kind: 'compile' | 'clean', dry_run: boolean }
  deployGuardrail: null,
  snapshots: [],

  searchQuery: '',
  searchScene: '',
  searchLimit: 10,
  searchHits: [],
  searchHasRun: false,
  selectedHitId: null,
  loadedSkill: null,
  activeResourcePath: null,
  loadedResource: null,
  searchDebounceTimer: null,
};

// ============================================================================
// Security, Formatting & Utility Helpers
// ============================================================================

function escapeHtml(value) {
  if (value === null || value === undefined) return '';
  return String(value)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

function escapeAttr(value) {
  return escapeHtml(value);
}

function utf8Bytes(str) {
  return TEXT_ENCODER.encode(str || '').length;
}

function charCount(str) {
  return Array.from(str || '').length;
}

function formatBytes(bytes) {
  const n = Number(bytes) || 0;
  if (n < 1024) return `${n} B`;
  const kb = n / 1024;
  if (kb < 1024) return `${kb.toFixed(1)} KB`;
  return `${(kb / 1024).toFixed(2)} MB`;
}

function formatTime(iso) {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return String(iso);
  const pad = (v) => String(v).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function shortSha(sha) {
  if (!sha) return '—';
  const clean = String(sha).replace(/^sha256:/, '');
  return clean.slice(0, 10);
}

async function copyToClipboard(text, label = '已复制到剪贴板') {
  try {
    if (navigator.clipboard && navigator.clipboard.writeText) {
      await navigator.clipboard.writeText(text);
    } else {
      const ta = document.createElement('textarea');
      ta.value = text;
      ta.style.position = 'fixed';
      ta.style.opacity = '0';
      document.body.appendChild(ta);
      ta.select();
      document.execCommand('copy');
      ta.remove();
    }
    showToast(label, '', 'ok');
  } catch {
    showToast('复制失败，请手动选中复制', '', 'warn');
  }
}

function clamp(val, min, max) {
  return Math.max(min, Math.min(max, val));
}

// ============================================================================
// Unified CSRF-Protected API Client
// ============================================================================

class ApiError extends Error {
  constructor(message, envelope, status) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.envelope = envelope || null;
    const firstErr = Array.isArray(envelope?.errors) ? envelope.errors[0] : null;
    this.code = firstErr?.code || 'E_INTERNAL';
    this.hint = firstErr?.hint || null;
    this.details = firstErr?.details || null;
    this.errors = Array.isArray(envelope?.errors) ? envelope.errors : [];
    this.warnings = Array.isArray(envelope?.warnings) ? envelope.warnings : [];
    this.next_actions = Array.isArray(envelope?.next_actions) ? envelope.next_actions : [];
  }
}

async function api(path, opts = {}) {
  const method = (opts.method || 'GET').toUpperCase();
  const headers = Object.assign({ Accept: 'application/json' }, opts.headers || {});

  let body = opts.body;
  if (body !== undefined && body !== null && typeof body !== 'string') {
    headers['Content-Type'] = 'application/json';
    body = JSON.stringify(body);
  }

  if (method === 'POST' || method === 'PUT' || method === 'DELETE' || method === 'PATCH') {
    headers['X-SkillScene-Token'] = CSRF_TOKEN;
  }

  let response;
  try {
    response = await fetch(path, {
      method,
      headers,
      body,
      credentials: 'same-origin',
    });
  } catch (err) {
    throw new ApiError(
      `无法连接本地 SkillScene 服务 (${err?.message || 'network error'})`,
      {
        ok: false,
        data: null,
        warnings: [],
        errors: [{ code: 'E_IO', message: err?.message || 'network error' }],
        next_actions: [],
      },
      0,
    );
  }

  let envelope = null;
  const text = await response.text();
  if (text) {
    try {
      envelope = JSON.parse(text);
    } catch {
      envelope = {
        ok: false,
        data: null,
        warnings: [],
        errors: [
          {
            code: 'E_INTERNAL',
            message: `服务返回了非 JSON 响应 (HTTP ${response.status})`,
          },
        ],
        next_actions: [],
      };
    }
  } else {
    envelope = {
      ok: response.ok,
      data: null,
      warnings: [],
      errors: response.ok
        ? []
        : [{ code: 'E_INTERNAL', message: `请求失败 (HTTP ${response.status})` }],
      next_actions: [],
    };
  }

  envelope.warnings = Array.isArray(envelope.warnings) ? envelope.warnings : [];
  envelope.errors = Array.isArray(envelope.errors) ? envelope.errors : [];
  envelope.next_actions = Array.isArray(envelope.next_actions) ? envelope.next_actions : [];
  envelope.status = response.status;

  if (!response.ok || envelope.ok === false) {
    if (opts.allowErrorEnvelope) {
      envelope.ok = false;
      return envelope;
    }
    const first = envelope.errors[0];
    const msg = first
      ? `${first.code ? `[${first.code}] ` : ''}${first.message}`
      : `请求失败 (HTTP ${response.status})`;
    throw new ApiError(msg, envelope, response.status);
  }

  return envelope;
}

// ============================================================================
// Toast, Modal & Drawer Helpers
// ============================================================================

function showToast(title, detail = '', tone = 'ok', durationMs = 4200) {
  const stack = document.getElementById('toast-stack');
  if (!stack) return;

  const toast = document.createElement('div');
  toast.className = `toast toast--${tone}`;

  const content = document.createElement('div');
  const titleEl = document.createElement('div');
  titleEl.textContent = title;
  content.appendChild(titleEl);

  if (detail) {
    const subEl = document.createElement('div');
    subEl.className = 'toast-sub';
    subEl.textContent = detail;
    content.appendChild(subEl);
  }

  const closeBtn = document.createElement('button');
  closeBtn.className = 'btn-icon';
  closeBtn.type = 'button';
  closeBtn.setAttribute('aria-label', '关闭提示');
  closeBtn.textContent = '×';
  closeBtn.style.width = '22px';
  closeBtn.style.height = '22px';
  closeBtn.style.flexShrink = '0';
  closeBtn.addEventListener('click', () => toast.remove());

  toast.appendChild(content);
  toast.appendChild(closeBtn);
  stack.appendChild(toast);

  if (durationMs > 0) {
    window.setTimeout(() => {
      if (toast.isConnected) toast.remove();
    }, durationMs);
  }
}

function surfaceEnvelopeWarnings(env) {
  if (!env || !Array.isArray(env.warnings) || env.warnings.length === 0) return;
  const first = env.warnings[0];
  const more = env.warnings.length > 1 ? `（另有 ${env.warnings.length - 1} 条警告）` : '';
  showToast('存在提示告警', `${first}${more}`, 'warn', 5500);
}

function handleApiError(err, fallbackTitle = '操作失败') {
  if (err instanceof ApiError) {
    showToast(err.message || fallbackTitle, err.hint || '', 'err', 6500);
  } else {
    showToast(fallbackTitle, err?.message || String(err), 'err', 6500);
  }
}

function openModal({ eyebrow = 'DIALOG', title = '', bodyHtml = '', footerHtml = '', wide = false, onOpen = null }) {
  const backdrop = document.getElementById('modal-backdrop');
  const dialog = document.getElementById('modal-dialog');
  document.getElementById('modal-eyebrow').textContent = eyebrow;
  document.getElementById('modal-title').textContent = title;
  document.getElementById('modal-body').innerHTML = bodyHtml;
  document.getElementById('modal-footer').innerHTML = footerHtml;
  dialog.classList.toggle('modal-dialog--wide', Boolean(wide));
  backdrop.classList.remove('is-hidden');
  if (typeof onOpen === 'function') {
    onOpen(dialog);
  }
}

function closeModal() {
  document.getElementById('modal-backdrop').classList.add('is-hidden');
  document.getElementById('modal-body').innerHTML = '';
  document.getElementById('modal-footer').innerHTML = '';
}

function openDrawerShell(title, idText, bodyHtml) {
  document.getElementById('drawer-skill-title').textContent = title || '—';
  document.getElementById('drawer-skill-id').textContent = idText || '—';
  document.getElementById('skill-drawer-body').innerHTML = bodyHtml;
  document.getElementById('drawer-backdrop').classList.remove('is-hidden');
  document.getElementById('skill-drawer').classList.remove('is-hidden');
}

function closeDrawer() {
  document.getElementById('drawer-backdrop').classList.add('is-hidden');
  document.getElementById('skill-drawer').classList.add('is-hidden');
}

// ============================================================================
// Domain Normalization & Shared Badge Renderers
// ============================================================================

function normalizeCapabilities(rawCaps) {
  if (!Array.isArray(rawCaps)) return [];
  return rawCaps.map((c) => String(c).toLowerCase());
}

function isPureKnowledgeCaps(caps) {
  return caps.length === 0 || (caps.length === 1 && caps[0] === 'pure_knowledge');
}

function skillHasScripts(skill) {
  const caps = skill.capabilities || [];
  return (
    caps.includes('has_scripts') ||
    caps.includes('dynamic_command_preprocess') ||
    (Array.isArray(skill.script_files) && skill.script_files.length > 0)
  );
}

function resolveClientMountMode(isPure, isDirect, mount, config) {
  if (isDirect) return 'direct_reference';
  const bg = config?.global?.defaults?.budget_guard;
  const gateEnabled = bg ? bg.enforce_tier1_capability_gate !== false : true;
  const policy = gateEnabled ? String(bg?.tier1_capability_policy || 'stub').toLowerCase() : null;
  const m = String(mount || 'auto').toLowerCase();
  if (m === 'stub') return 'stub';
  if (m === 'inline') return !isPure && policy !== null ? 'blocked' : 'inline';
  if (isPure) return 'inline';
  if (policy === 'stub') return 'stub';
  if (policy === 'block') return 'blocked';
  return 'inline';
}

function computeMountsFromConfig(skillId, isPure, config) {
  const directScopes = [];
  const sceneRefs = [];

  const g = config?.global;
  if (g) {
    const isGlobalDirect = Array.isArray(g.direct) && g.direct.some((d) => d.id === skillId);
    if (isGlobalDirect) {
      directScopes.push('global');
    }
    if (g.scenes && typeof g.scenes === 'object') {
      for (const [sceneId, sc] of Object.entries(g.scenes)) {
        const mem = Array.isArray(sc.skills) ? sc.skills.find((m) => m.id === skillId) : null;
        if (mem) {
          const mount = (mem.mount || 'auto').toLowerCase();
          const resolved = resolveClientMountMode(isPure, isGlobalDirect, mount, config);
          sceneRefs.push({ scene_id: sceneId, scope: 'global', mount, resolved_mode: resolved });
        }
      }
    }
  }

  const p = config?.project;
  if (p) {
    const adds = p.direct?.add || [];
    const excludes = new Set(p.direct?.exclude || []);
    const isProjDirect = adds.some((d) => d.id === skillId) && !excludes.has(skillId);
    if (isProjDirect) {
      directScopes.push('project');
    }
    if (p.scenes && typeof p.scenes === 'object') {
      for (const [sceneId, patch] of Object.entries(p.scenes)) {
        const mem = Array.isArray(patch.add) ? patch.add.find((m) => m.id === skillId) : null;
        if (mem && !sceneRefs.some((r) => r.scene_id === sceneId && r.scope === 'project')) {
          const mount = (mem.mount || 'auto').toLowerCase();
          const resolved = resolveClientMountMode(isPure, isProjDirect, mount, config);
          sceneRefs.push({ scene_id: sceneId, scope: 'project', mount, resolved_mode: resolved });
        }
      }
    }
  }

  return { directScopes, sceneRefs };
}

function normalizeLibrarySkill(raw, config) {
  const caps = normalizeCapabilities(raw.capabilities);
  const isPure = isPureKnowledgeCaps(caps);
  const hasScripts =
    caps.includes('has_scripts') ||
    caps.includes('dynamic_command_preprocess') ||
    (Array.isArray(raw.script_files) && raw.script_files.length > 0);
  const risk = String(raw.risk_level || (isPure ? 'clean' : 'elevated_capabilities')).toLowerCase();
  const trusted = raw.trusted === true || risk === 'scripts_reviewed';
  const tierRestriction = String(raw.tier_restriction || (isPure ? 'any' : 'tier0_only')).toLowerCase();

  let mounts;
  if (raw.mounts && (Array.isArray(raw.mounts.direct_scopes) || Array.isArray(raw.mounts.scenes))) {
    mounts = {
      directScopes: raw.mounts.direct_scopes || [],
      sceneRefs: raw.mounts.scenes || [],
    };
  } else {
    mounts = computeMountsFromConfig(raw.id, isPure, config);
  }

  const tiers = new Set();
  if (mounts.directScopes.length > 0) tiers.add('tier0');
  for (const ref of mounts.sceneRefs) {
    if (ref.resolved_mode === 'stub') {
      tiers.add('tier0_stub');
    } else {
      tiers.add('tier1');
    }
  }
  if (tiers.size === 0) {
    tiers.add('tier2');
  }

  return {
    ...raw,
    capabilities: caps,
    isPure,
    hasScripts,
    risk_level: risk,
    trusted,
    tier_restriction: tierRestriction,
    mounts,
    tiers,
  };
}

function renderCapabilityBadges(skill) {
  const caps = normalizeCapabilities(skill.capabilities);
  const isPure = isPureKnowledgeCaps(caps);
  const risk = String(skill.risk_level || '').toLowerCase();
  const trusted = skill.trusted === true || risk === 'scripts_reviewed';
  const badges = [];

  if (isPure) {
    badges.push('<span class="badge badge-green">纯知识</span>');
  } else {
    if (caps.includes('has_scripts') || caps.includes('dynamic_command_preprocess')) {
      if (trusted) {
        badges.push('<span class="badge badge-blue">含脚本(已信任)</span>');
      } else {
        badges.push('<span class="badge badge-red">含脚本(未审)</span>');
      }
    }
    if (caps.includes('context_fork')) {
      badges.push('<span class="badge badge-yellow">Fork</span>');
    }
    const permList = caps.filter((c) => PERMISSION_CAPS.has(c) && c !== 'dynamic_command_preprocess');
    if (permList.length > 0) {
      const tip = permList.map((c) => CAPABILITY_LABELS[c] || c).join(' · ');
      badges.push(`<span class="badge badge-yellow" title="${escapeAttr(tip)}">权限</span>`);
    }
    if (caps.includes('disable_model_invocation')) {
      badges.push('<span class="badge badge-neutral">禁模型直调</span>');
    }
    if (badges.length === 0) {
      badges.push('<span class="badge badge-yellow">特权能力</span>');
    }
  }

  return badges.join('');
}

function renderMountBadges(skill) {
  const badges = [];
  const { directScopes, sceneRefs } = skill.mounts || { directScopes: [], sceneRefs: [] };

  for (const sc of directScopes) {
    const scopeText = sc === 'project' ? '项目' : '全局';
    badges.push(`<span class="badge badge-blue">Tier 0 原生直挂 · ${escapeHtml(scopeText)}</span>`);
  }

  for (const ref of sceneRefs) {
    if (ref.resolved_mode === 'stub') {
      badges.push(
        `<span class="badge badge-yellow">Tier 0-Stub · ${escapeHtml(ref.scene_id)}</span>`,
      );
    } else if (ref.resolved_mode === 'blocked') {
      badges.push(
        `<span class="badge badge-red">能力拦截 · ${escapeHtml(ref.scene_id)}</span>`,
      );
    } else if (ref.resolved_mode === 'direct_reference') {
      badges.push(
        `<span class="badge badge-blue">场景直引 · ${escapeHtml(ref.scene_id)}</span>`,
      );
    } else {
      badges.push(
        `<span class="badge badge-green">Tier 1 场景 · ${escapeHtml(ref.scene_id)}</span>`,
      );
    }
  }

  if (badges.length === 0) {
    badges.push('<span class="badge badge-neutral">Tier 2 检索池</span>');
  }
  return badges.join('');
}

function renderTierBadge(tier) {
  const t = String(tier || '').toLowerCase();
  if (t === 'tier0' || t === 'tier_0') {
    return '<span class="badge badge-blue">Tier 0 原生直挂</span>';
  }
  if (t === 'tier0_stub' || t === 'tier0-stub' || t === 'stub') {
    return '<span class="badge badge-yellow">Tier 0-Stub 静默原生</span>';
  }
  if (t === 'tier1' || t === 'tier_1') {
    return '<span class="badge badge-green">Tier 1 场景包</span>';
  }
  return '<span class="badge badge-neutral">Tier 2 检索池</span>';
}

function renderActionBadge(action) {
  const a = String(action || '').toLowerCase();
  switch (a) {
    case 'create':
      return '<span class="badge badge-green">新建 CREATE</span>';
    case 'update':
      return '<span class="badge badge-blue">更新 UPDATE</span>';
    case 'remove':
      return '<span class="badge badge-red">移除 REMOVE</span>';
    case 'retained_shared':
      return '<span class="badge badge-yellow">共享保留</span>';
    default:
      return '<span class="badge badge-neutral">无变更</span>';
  }
}

// ============================================================================
// Navigation & Workspace Chrome
// ============================================================================

function switchView(viewName, opts = {}) {
  const valid = ['overview', 'library', 'scenes', 'deploy', 'search'];
  if (!valid.includes(viewName)) return;

  state.activeView = viewName;

  document.querySelectorAll('.nav-item').forEach((btn) => {
    const active = btn.dataset.view === viewName;
    btn.classList.toggle('is-active', active);
    btn.setAttribute('aria-selected', active ? 'true' : 'false');
  });

  document.querySelectorAll('.view').forEach((panel) => {
    panel.classList.toggle('is-active', panel.dataset.viewPanel === viewName);
  });

  if (viewName === 'overview') {
    loadOverview();
  } else if (viewName === 'library') {
    loadLibrary();
  } else if (viewName === 'scenes') {
    loadScenes();
  } else if (viewName === 'deploy') {
    loadDeployView().then(() => {
      if (opts.autoDryRun) {
        runDeployOp('compile', true);
      }
    });
  } else if (viewName === 'search') {
    prepareSearchView();
  }
}

function updateSidebarChrome() {
  const ov = state.overview;
  const cfg = state.config;

  const version = ov?.version || ov?.status?.version || '0.1.0';
  const versionEl = document.getElementById('sidebar-version');
  if (versionEl) versionEl.textContent = `v${version}`;

  const homePath = ov?.home || ov?.status?.home || '~/.skillscene';
  const homeEl = document.getElementById('sidebar-home-path');
  if (homeEl) {
    homeEl.textContent = homePath;
    homeEl.title = homePath;
  }

  const projectRoot =
    cfg?.project_root ||
    ov?.project_root ||
    ov?.status?.project?.project_root ||
    '';
  const hasProject = Boolean(
    cfg?.has_project ?? ov?.has_project ?? Boolean(ov?.status?.project),
  );

  const dot = document.getElementById('workspace-dot');
  const label = document.getElementById('workspace-mode-label');
  const pathEl = document.getElementById('sidebar-project-path');
  if (dot && label && pathEl) {
    dot.className = `status-dot ${hasProject ? 'status-dot--ok' : 'status-dot--warn'}`;
    label.textContent = hasProject ? '项目模式 (.skillscene.yaml)' : '仅全局模式 (Global)';
    pathEl.textContent = projectRoot || '未检测到项目配置';
    pathEl.title = projectRoot || '当前工作目录不含 .skillscene.yaml';
  }

  const libCount = state.library.length || ov?.counts?.library_total || ov?.status?.library_total || 0;
  const libBadge = document.getElementById('nav-count-library');
  if (libBadge) libBadge.textContent = String(libCount);

  const scenesCount =
    (cfg?.global?.scenes ? Object.keys(cfg.global.scenes).length : null) ??
    ov?.counts?.tier1_scene_count ??
    ov?.status?.global?.declared_scenes?.length ??
    0;
  const sceneBadge = document.getElementById('nav-count-scenes');
  if (sceneBadge) sceneBadge.textContent = String(scenesCount);
}

// ============================================================================
// Core Data Loaders (Config & Library shared across views)
// ============================================================================

async function loadConfig() {
  try {
    const env = await api('/api/config');
    state.config = env.data || {};
    if (!state.deployTargetsInitialized) {
      const configured =
        state.config.project?.targets ||
        state.config.global?.defaults?.targets ||
        ['claude-code', 'codex', 'antigravity'];
      if (Array.isArray(configured) && configured.length > 0) {
        state.deployTargets = new Set(configured);
      }
      state.deployTargetsInitialized = true;
    }
    updateSidebarChrome();
    return state.config;
  } catch (err) {
    handleApiError(err, '读取配置失败');
    return null;
  }
}

async function fetchLibraryData() {
  const [libEnv] = await Promise.all([
    api('/api/library'),
    state.config ? Promise.resolve() : loadConfig(),
  ]);
  const rawList = Array.isArray(libEnv.data)
    ? libEnv.data
    : Array.isArray(libEnv.data?.skills)
      ? libEnv.data.skills
      : [];
  state.libraryRaw = rawList;
  state.library = rawList.map((item) => normalizeLibrarySkill(item, state.config));
  updateSidebarChrome();
  return state.library;
}

// ============================================================================
// VIEW 1: OVERVIEW & DIAGNOSTICS
// ============================================================================

async function loadOverview() {
  try {
    const [ovEnv] = await Promise.all([
      api(`/api/overview?scope=${encodeURIComponent(state.overviewScope)}`),
      state.config ? Promise.resolve() : loadConfig(),
    ]);
    state.overview = ovEnv.data || {};
    updateSidebarChrome();
    renderOverview();
    surfaceEnvelopeWarnings(ovEnv);
  } catch (err) {
    handleApiError(err, '加载总览数据失败');
  }
}

function extractCounts(ov) {
  if (ov?.counts) {
    return {
      library_total: ov.counts.library_total ?? 0,
      tier0_count: ov.counts.tier0_count ?? 0,
      tier0_stub_count: ov.counts.tier0_stub_count ?? 0,
      tier1_scene_count: ov.counts.tier1_scene_count ?? 0,
      tier2_pool_count: ov.counts.tier2_pool_count ?? 0,
    };
  }
  const st = ov?.status || {};
  const scopes = [st.global, st.project].filter(Boolean);
  let tier0 = 0;
  let tier0Stub = 0;
  let tier1 = 0;
  for (const sc of scopes) {
    tier0 += sc.declared_direct?.length || 0;
    tier0Stub += sc.tier0_stub_count || 0;
    tier1 += sc.declared_scenes?.length || 0;
  }
  return {
    library_total: st.library_total ?? state.library.length ?? 0,
    tier0_count: tier0,
    tier0_stub_count: tier0Stub,
    tier1_scene_count: tier1,
    tier2_pool_count: st.tier2_pool_count ?? 0,
  };
}

function extractHostBudgets(ov) {
  if (Array.isArray(ov?.host_budgets) && ov.host_budgets.length > 0) {
    return ov.host_budgets;
  }
  const st = ov?.status || {};
  const map = new Map();
  for (const sec of [st.global, st.project].filter(Boolean)) {
    for (const hb of sec.host_budgets || []) {
      const existing = map.get(hb.tool);
      if (!existing) {
        map.set(hb.tool, { ...hb });
      } else {
        existing.tier0_count += hb.tier0_count || 0;
        existing.tier0_stub_count = (existing.tier0_stub_count || 0) + (hb.tier0_stub_count || 0);
        existing.tier1_scene_count += hb.tier1_scene_count || 0;
        existing.deployed_count += hb.deployed_count || 0;
        existing.description_chars += hb.description_chars || 0;
        existing.description_bytes += hb.description_bytes || 0;
        existing.codex_over_256b_count += hb.codex_over_256b_count || 0;
        const used = existing.reference_unit === 'B' ? existing.description_bytes : existing.description_chars;
        existing.utilization_pct = existing.reference_budget
          ? Math.round((used / existing.reference_budget) * 1000) / 10
          : 0;
      }
    }
  }
  return Array.from(map.values());
}

function formatBridgeStatus(bs) {
  if (!bs) return 'CLI Bridge: 未检测';
  if (typeof bs === 'string') return `CLI Bridge: ${bs}`;
  if (bs.UpToDate || bs.up_to_date || bs.status === 'up_to_date') {
    const v = bs.UpToDate?.version || bs.up_to_date?.version || bs.version || '';
    return `CLI Bridge: 已同步${v ? ` (v${v})` : ''}`;
  }
  if (bs.Outdated || bs.outdated || bs.status === 'outdated') {
    return 'CLI Bridge: 版本落后';
  }
  return 'CLI Bridge: 未安装';
}

function renderOverview() {
  const ov = state.overview || {};
  const counts = extractCounts(ov);

  document.getElementById('kpi-library').textContent = String(counts.library_total);
  document.getElementById('kpi-tier0').textContent = String(counts.tier0_count);
  document.getElementById('kpi-tier0-stub').textContent = String(counts.tier0_stub_count);
  document.getElementById('kpi-tier1').textContent = String(counts.tier1_scene_count);
  document.getElementById('kpi-tier2').textContent = String(counts.tier2_pool_count);

  const bridgeEl = document.getElementById('overview-bridge-pill');
  if (bridgeEl) {
    bridgeEl.textContent = formatBridgeStatus(ov.status?.bridge_status || ov.doctor?.bridge_status);
  }

  renderOverviewBudgets(extractHostBudgets(ov), counts);
  renderOverviewDoctor(ov.doctor);
  renderOverviewAudit(ov.audit);
}

function progressToneClass(pct) {
  if (pct >= 100) return 'progress-fill--danger';
  if (pct >= 75) return 'progress-fill--warn';
  return 'progress-fill--ok';
}

function renderOverviewBudgets(budgets, counts) {
  const container = document.getElementById('overview-budgets');
  if (!budgets || budgets.length === 0) {
    container.innerHTML =
      '<div class="bento-card"><div class="empty-inline">暂无宿主预算数据，请先配置目标工具或添加技能。</div></div>';
    return;
  }

  container.innerHTML = budgets
    .map((hb) => {
      const tool = hb.tool || '';
      const pct = Number(hb.utilization_pct) || 0;
      const isCodex = tool === 'codex';
      const isClaude = tool === 'claude-code';
      const isAntigravity = tool === 'antigravity';

      let budgetTitle = '目录预算占用';
      let metricText = '';
      let displayPct = pct;
      const subRows = [];

      if (isClaude) {
        budgetTitle = 'Claude Code 1% 上下文预算';
        metricText = `${hb.description_chars ?? 0} / ${hb.reference_budget ?? 16000} chars (${pct.toFixed(1)}%)`;
        subRows.push(`
          <div class="budget-sub-row">
            <span>单项 description + when_to_use 硬上限</span>
            <span class="mono">1,536 chars</span>
          </div>
        `);
      } else if (isCodex) {
        budgetTitle = 'Codex 8,000B 总预算';
        metricText = `${hb.description_bytes ?? 0} / ${hb.reference_budget ?? 8000} B (${pct.toFixed(1)}%)`;
        const over256 = hb.codex_over_256b_count ?? 0;
        subRows.push(`
          <div class="budget-sub-row">
            <span>超出 256B 单项警戒条目</span>
            <span class="badge ${over256 > 0 ? 'badge-yellow' : 'badge-green'}">${over256} 项</span>
          </div>
        `);
        const stubs = hb.tier0_stub_count ?? counts.tier0_stub_count ?? 0;
        const stubWarnLimit = hb.max_stub_entries_warn ?? 15;
        const stubNoiseExceeded = Boolean(hb.stub_noise_exceeded) || (hb.tier0_count ?? 0) + stubs > stubWarnLimit;
        subRows.push(`
          <div class="budget-sub-row">
            <span>Tier 0 + Stub 条目底噪（每条 ~100 tokens）</span>
            <span class="badge ${stubNoiseExceeded ? 'badge-yellow' : 'badge-neutral'}">${(hb.tier0_count ?? 0) + stubs} / ${stubWarnLimit} 警戒</span>
          </div>
        `);
      } else if (isAntigravity) {
        const estTokens =
          hb.antigravity_tokens_est ??
          Math.ceil(((hb.description_chars ?? 0) + (hb.max_scene_body_bytes ?? 0)) / 4);
        const tokenLimit = hb.antigravity_tokens_budget ?? 20000;
        const tokenPct = tokenLimit ? Math.round((estTokens / tokenLimit) * 1000) / 10 : pct;
        displayPct = tokenPct;
        const maxBodyBytes = hb.max_scene_body_bytes ?? 0;
        const maxBodyLimit = hb.max_scene_body_limit_bytes ?? 24000;
        const bodyPct = maxBodyLimit ? Math.round((maxBodyBytes / maxBodyLimit) * 1000) / 10 : 0;
        const bodyKb = (maxBodyBytes / 1000).toFixed(1);
        const limitKb = Math.round(maxBodyLimit / 1000);

        budgetTitle = 'Antigravity 20k tokens 上下文预算';
        metricText = `~${estTokens.toLocaleString()} / 20,000 tokens (${tokenPct.toFixed(1)}%)`;
        subRows.push(`
          <div class="budget-sub-row">
            <span>最大场景正文体积（${limitKb} KB 硬上限）</span>
            <span class="mono ${bodyPct > 85 ? 'badge badge-yellow' : ''}">${bodyKb} KB / ${limitKb} KB</span>
          </div>
        `);
      } else {
        metricText = `${hb.description_chars ?? 0} / ${hb.reference_budget ?? 16000} ${escapeHtml(hb.reference_unit || 'chars')} (${pct.toFixed(1)}%)`;
      }

      const barWidth = clamp(displayPct, 0, 100);

      subRows.push(`
        <div class="budget-sub-row">
          <span>拓扑构成</span>
          <span class="mono">T0:${hb.tier0_count ?? 0} · Stub:${hb.tier0_stub_count ?? 0} · T1:${hb.tier1_scene_count ?? 0} · 已部署:${hb.deployed_count ?? 0}</span>
        </div>
      `);

      const statusBadge =
        displayPct >= 100
          ? '<span class="badge badge-red">超限</span>'
          : displayPct >= 75
            ? '<span class="badge badge-yellow">接近上限</span>'
            : '<span class="badge badge-green">健康</span>';

      return `
        <article class="budget-card">
          <div class="budget-card-head">
            <div>
              <div class="budget-tool-name">${escapeHtml(hb.display_name || tool)}</div>
              <div class="mono-micro">${escapeHtml(tool)}</div>
            </div>
            ${statusBadge}
          </div>
          <div>
            <div class="budget-metric-row">
              <span class="muted-text">${escapeHtml(budgetTitle)}</span>
              <span class="mono">${escapeHtml(metricText)}</span>
            </div>
            <div class="progress-track" style="margin-top:6px">
              <div class="progress-fill ${progressToneClass(displayPct)}" style="width:${barWidth}%"></div>
            </div>
          </div>
          <div class="budget-sub-metrics">${subRows.join('')}</div>
        </article>
      `;
    })
    .join('');
}

function renderOverviewDoctor(doctor) {
  const pillsEl = document.getElementById('doctor-summary-pills');
  const listEl = document.getElementById('overview-doctor-list');

  if (!doctor) {
    pillsEl.innerHTML = '';
    listEl.innerHTML = '<div class="empty-inline">暂无体检报告。</div>';
    return;
  }

  const summary = doctor.summary || { errors: 0, warnings: 0, info: 0 };
  pillsEl.innerHTML = `
    <span class="badge ${summary.errors > 0 ? 'badge-red' : 'badge-neutral'}">错误 ${summary.errors}</span>
    <span class="badge ${summary.warnings > 0 ? 'badge-yellow' : 'badge-neutral'}">警告 ${summary.warnings}</span>
    <span class="badge badge-neutral">提示 ${summary.info}</span>
  `;

  const findings = Array.isArray(doctor.findings) ? doctor.findings : [];
  if (findings.length === 0) {
    listEl.innerHTML = `
      <div class="doctor-healthy-banner">
        <span>Doctor 体检全部通过：无配置冲突、无预算越界、无磁盘漂移。</span>
        <span class="badge badge-green">HEALTHY</span>
      </div>
    `;
    return;
  }

  listEl.innerHTML = findings
    .map((f) => {
      const sev = String(f.severity || 'info').toLowerCase();
      const sevBadge =
        sev === 'error'
          ? '<span class="badge badge-red">ERROR</span>'
          : sev === 'warning'
            ? '<span class="badge badge-yellow">WARN</span>'
            : '<span class="badge badge-blue">INFO</span>';
      const codeHtml = f.code ? `<span class="badge badge-neutral mono">${escapeHtml(f.code)}</span>` : '';
      const hintHtml = f.hint
        ? `<div class="doctor-hint">建议：${escapeHtml(f.hint)}</div>`
        : '';

      return `
        <div class="doctor-row">
          <div>${sevBadge}</div>
          <div class="doctor-main">
            <div class="doctor-top">
              <span class="doctor-subject">${escapeHtml(f.subject || '—')}</span>
              <span class="mono-micro">${escapeHtml(f.category || '')}</span>
              ${codeHtml}
            </div>
            <div class="doctor-msg">${escapeHtml(f.message || '')}</div>
            ${hintHtml}
          </div>
        </div>
      `;
    })
    .join('');
}

function renderOverviewAudit(audit) {
  const t2Body = document.getElementById('audit-tier2-body');
  const t2Window = document.getElementById('audit-t2-window');
  const stBody = document.getElementById('audit-static-body');
  const stDisclaimer = document.getElementById('audit-static-disclaimer');
  const driftBadge = document.getElementById('audit-drift-badge');

  if (!audit) {
    t2Body.innerHTML = '<div class="empty-inline">暂无 Audit 数据。</div>';
    stBody.innerHTML = '<div class="empty-inline">暂无静态体检数据。</div>';
    return;
  }

  const t2 = audit.tier2_observed || {};
  if (t2Window) {
    t2Window.textContent = `近 ${t2.window_days ?? 30} 天`;
  }

  const loads = Array.isArray(t2.loads) ? t2.loads : [];
  const candidates = Array.isArray(t2.promotion_candidates) ? t2.promotion_candidates : [];

  let t2Html = `
    <div class="audit-stat-strip">
      <div class="audit-mini-stat">
        <div class="audit-mini-val">${t2.pool_total ?? 0}</div>
        <div class="audit-mini-label">Tier 2 检索池总数</div>
      </div>
      <div class="audit-mini-stat">
        <div class="audit-mini-val">${t2.active_count ?? 0}</div>
        <div class="audit-mini-label">有真实 load 记录</div>
      </div>
      <div class="audit-mini-stat">
        <div class="audit-mini-val">${t2.zero_load_count ?? 0}</div>
        <div class="audit-mini-label">零调用长尾技能</div>
      </div>
    </div>
  `;

  if (candidates.length > 0) {
    t2Html += `
      <div class="notice-box notice-box--ok">
        <strong>高频晋升候选（&gt;= 3 次 load）：</strong>
        <div style="margin-top:8px; display:flex; flex-wrap:wrap; gap:6px;">
          ${candidates
            .map(
              (c) => `
              <button class="btn btn-secondary btn-xs" data-promote-candidate="${escapeAttr(c.skill_id)}" type="button">
                ${escapeHtml(c.skill_id)} (${c.load_count}次) → 提至 Tier 0
              </button>
            `,
            )
            .join('')}
        </div>
      </div>
    `;
  }

  if (loads.length === 0) {
    t2Html += '<div class="empty-inline">观察窗口内尚无 Tier 2 CLI <code class="inline-code">load</code> 调用记录。</div>';
  } else {
    t2Html += `
      <table class="data-table">
        <thead>
          <tr>
            <th>技能 ID</th>
            <th>主加载</th>
            <th>资源读取</th>
            <th>最近加载</th>
          </tr>
        </thead>
        <tbody>
          ${loads
            .slice(0, 12)
            .map(
              (row) => `
              <tr>
                <td class="mono">${escapeHtml(row.skill_id)}</td>
                <td class="mono">${row.load_count ?? 0}</td>
                <td class="mono">${row.resource_load_count ?? 0}</td>
                <td class="mono-micro">${escapeHtml(formatTime(row.last_loaded_at))}</td>
              </tr>
            `,
            )
            .join('')}
        </tbody>
      </table>
    `;
  }
  t2Body.innerHTML = t2Html;

  t2Body.querySelectorAll('[data-promote-candidate]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const skillId = btn.getAttribute('data-promote-candidate');
      if (skillId) promoteSkillToTier0(skillId, 'global');
    });
  });

  // Right column: Static health only
  const st = audit.tier0_tier1_static || {};
  if (driftBadge) {
    const dc = st.drift_count ?? 0;
    driftBadge.textContent = `漂移: ${dc}`;
    driftBadge.className = `badge ${dc > 0 ? 'badge-yellow' : 'badge-green'}`;
  }
  if (stDisclaimer && st.disclaimer) {
    stDisclaimer.textContent = st.disclaimer;
  }

  const items = Array.isArray(st.items) ? st.items : [];
  if (items.length === 0) {
    stBody.innerHTML = '<div class="empty-inline">当前尚未配置 Tier 0 或 Tier 1 静态挂载项。</div>';
  } else {
    stBody.innerHTML = `
      <table class="data-table">
        <thead>
          <tr>
            <th>层级</th>
            <th>产物 ID</th>
            <th>描述字节</th>
            <th>已部署工具</th>
          </tr>
        </thead>
        <tbody>
          ${items
            .map(
              (item) => {
                const trustNote =
                  item.trusted === true
                    ? ' <span class="badge badge-blue">已信任</span>'
                    : item.trusted === false && String(item.tier) === 'tier0_stub'
                      ? ' <span class="badge badge-yellow">未审脚本</span>'
                      : '';
                return `
              <tr>
                <td>${renderTierBadge(item.tier)}</td>
                <td class="mono">${escapeHtml(item.id)} <span class="mono-micro">(${escapeHtml(item.scope)})</span>${trustNote}</td>
                <td class="mono">${item.description_bytes ?? 0} B</td>
                <td class="mono-micro">${
                  Array.isArray(item.deployed_tools) && item.deployed_tools.length > 0
                    ? escapeHtml(item.deployed_tools.join(', '))
                    : '未部署'
                }</td>
              </tr>
            `;
              },
            )
            .join('')}
        </tbody>
      </table>
    `;
  }
}

// ============================================================================
// VIEW 2: LIBRARY (SKILLS GRID + DRAWER + MODALS)
// ============================================================================

async function loadLibrary() {
  try {
    await loadConfig();
    await fetchLibraryData();
    renderLibrary();
  } catch (err) {
    handleApiError(err, '加载技能库失败');
  }
}

function getFilteredLibrary() {
  const q = state.libSearch.trim().toLowerCase();
  const tier = state.libTierFilter;
  const cap = state.libCapFilter;

  return state.library.filter((skill) => {
    if (tier !== 'all' && !skill.tiers.has(tier)) {
      return false;
    }

    if (cap !== 'all') {
      if (cap === 'pure_knowledge' && !skill.isPure) return false;
      if (cap === 'scripts_unreviewed' && !(skill.hasScripts && !skill.trusted)) return false;
      if (cap === 'scripts_reviewed' && !(skill.hasScripts && skill.trusted)) return false;
      if (cap === 'context_fork' && !skill.capabilities.includes('context_fork')) return false;
      if (
        cap === 'elevated_perms' &&
        !skill.capabilities.some((c) => PERMISSION_CAPS.has(c))
      ) {
        return false;
      }
      if (cap === 'tier0_only' && skill.tier_restriction !== 'tier0_only') return false;
    }

    if (q) {
      const hay = `${skill.id} ${skill.name} ${skill.description || ''} ${skill.note || ''} ${skill.capabilities.join(' ')}`.toLowerCase();
      if (!hay.includes(q)) return false;
    }

    return true;
  });
}

function renderLibrary() {
  const grid = document.getElementById('lib-card-grid');
  const countEl = document.getElementById('lib-result-count');
  const filtered = getFilteredLibrary();

  countEl.textContent = `显示 ${filtered.length} / 共 ${state.library.length} 项技能`;

  if (state.library.length === 0) {
    grid.innerHTML = `
      <div class="empty-state" style="grid-column: 1 / -1;">
        <h3>中央技能库为空</h3>
        <p>你可以扫描本机已安装的 Claude Code / Codex / Antigravity / Cursor 技能并一键收编，或从本地目录 / Git 仓库直接导入。</p>
        <div class="inline-actions" style="justify-content:center;">
          <button class="btn btn-primary" id="empty-btn-scan" type="button">扫描本机技能</button>
          <button class="btn btn-secondary" id="empty-btn-add" type="button">添加技能</button>
        </div>
      </div>
    `;
    document.getElementById('empty-btn-scan')?.addEventListener('click', openScanModal);
    document.getElementById('empty-btn-add')?.addEventListener('click', openAddSkillModal);
    return;
  }

  if (filtered.length === 0) {
    grid.innerHTML = `
      <div class="empty-state" style="grid-column: 1 / -1;">
        <h3>没有匹配的技能</h3>
        <p>尝试放宽搜索关键词、层级或能力过滤条件。</p>
      </div>
    `;
    return;
  }

  grid.innerHTML = filtered
    .map((skill, idx) => {
      const isDirectGlobal = skill.mounts.directScopes.includes('global');
      const delayIdx = Math.min(idx, 12);
      const resCount = Array.isArray(skill.resource_files) ? skill.resource_files.length : 0;

      const trustBtn = skill.hasScripts
        ? `<button class="btn ${skill.trusted ? 'btn-secondary' : 'btn-trust'} btn-xs" data-lib-action="trust" data-id="${escapeAttr(skill.id)}" type="button">${
            skill.trusted ? '撤销信任' : '信任脚本'
          }</button>`
        : '';

      const tierToggleBtn = isDirectGlobal
        ? `<button class="btn btn-secondary btn-xs" data-lib-action="demote" data-id="${escapeAttr(skill.id)}" type="button">降至 Tier 2</button>`
        : `<button class="btn btn-secondary btn-xs" data-lib-action="promote" data-id="${escapeAttr(skill.id)}" type="button">提至 Tier 0</button>`;

      const noteText = typeof skill.note === 'string' ? skill.note.trim() : '';
      const noteStripHtml = noteText
        ? `
          <button class="skill-card-note" data-lib-action="edit-note" data-id="${escapeAttr(skill.id)}" type="button" title="点击编辑本地备注">
            <svg class="skill-card-note-icon" width="13" height="13" viewBox="0 0 20 20" fill="none" aria-hidden="true">
              <path d="M13.5 3.5L16.5 6.5L7 16H4V13L13.5 3.5Z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/>
            </svg>
            <span class="skill-card-note-text">${escapeHtml(noteText)}</span>
          </button>
        `
        : '';

      return `
        <article class="skill-card" style="--index:${delayIdx}">
          <div>
            <div class="skill-card-head">
              <div style="min-width:0;">
                <div class="skill-card-name">${escapeHtml(skill.name || skill.id)}</div>
                <div class="skill-card-id">${escapeHtml(skill.id)}</div>
              </div>
              <span class="mono-micro">${escapeHtml(formatBytes(skill.body_bytes))}</span>
            </div>

            <p class="skill-card-desc">${escapeHtml(skill.description || '暂无描述')}</p>
            ${noteStripHtml}

            <div class="skill-card-badges">
              ${renderCapabilityBadges(skill)}
              ${renderMountBadges(skill)}
            </div>
          </div>

          <div>
            <div class="skill-card-meta">
              <span class="mono">${escapeHtml(skill.source_type || 'local')} · ${resCount} 资源</span>
              <span class="mono">${escapeHtml(shortSha(skill.content_sha256))}</span>
            </div>
            <div class="skill-card-actions" style="margin-top:10px;">
              ${trustBtn}
              ${tierToggleBtn}
              <button class="btn btn-secondary btn-xs" data-lib-action="add-scene" data-id="${escapeAttr(skill.id)}" type="button">加入场景</button>
              <button class="btn btn-secondary btn-xs" data-lib-action="edit-note" data-id="${escapeAttr(skill.id)}" type="button">${noteText ? '编辑备注' : '备注'}</button>
              <button class="btn btn-secondary btn-xs" data-lib-action="inspect" data-id="${escapeAttr(skill.id)}" type="button">详情</button>
              <button class="btn btn-danger-ghost btn-xs" data-lib-action="delete" data-id="${escapeAttr(skill.id)}" type="button">删除</button>
            </div>
          </div>
        </article>
      `;
    })
    .join('');

  grid.querySelectorAll('[data-lib-action]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const action = btn.getAttribute('data-lib-action');
      const id = btn.getAttribute('data-id');
      const skill = state.library.find((s) => s.id === id);
      if (!skill) return;

      if (action === 'trust') {
        toggleSkillTrust(skill);
      } else if (action === 'promote') {
        promoteSkillToTier0(skill.id, 'global');
      } else if (action === 'demote') {
        demoteSkillToTier2(skill.id, 'global');
      } else if (action === 'add-scene') {
        openAddSkillToSceneModal(skill);
      } else if (action === 'edit-note') {
        openSkillDrawer(skill.id, { focusNote: true });
      } else if (action === 'inspect') {
        openSkillDrawer(skill.id);
      } else if (action === 'delete') {
        openDeleteSkillModal(skill);
      }
    });
  });
}

async function toggleSkillTrust(skill) {
  const nextTrusted = !skill.trusted;
  try {
    const env = await api(`/api/library/${encodeURIComponent(skill.id)}/trust`, {
      method: 'POST',
      body: { trusted: nextTrusted },
    });
    showToast(
      nextTrusted ? `已信任脚本：${skill.id}` : `已撤销脚本信任：${skill.id}`,
      nextTrusted ? '当前内容哈希已锁定；若上游文件变动将自动失效。' : '已回退为未审脚本状态。',
      'ok',
    );
    surfaceEnvelopeWarnings(env);
    await fetchLibraryData();
    if (state.activeView === 'library') renderLibrary();
  } catch (err) {
    handleApiError(err, '更新脚本信任状态失败');
  }
}

async function promoteSkillToTier0(skillId, scope = 'global') {
  try {
    const env = await api('/api/direct/promote', {
      method: 'POST',
      body: { skill_id: skillId, scope },
    });
    showToast(`已将 ${skillId} 提至 Tier 0 原生直挂`, '建议前往“编译部署”执行 Dry-Run 预览并同步宿主。', 'ok');
    surfaceEnvelopeWarnings(env);
    await loadConfig();
    await fetchLibraryData();
    if (state.activeView === 'library') renderLibrary();
    if (state.activeView === 'overview') loadOverview();
  } catch (err) {
    handleApiError(err, '晋升至 Tier 0 失败');
  }
}

async function demoteSkillToTier2(skillId, scope = 'global') {
  try {
    const env = await api('/api/direct/demote', {
      method: 'POST',
      body: { skill_id: skillId, scope, to: 'tier2' },
    });
    showToast(`已将 ${skillId} 降至 Tier 2 检索池`, '已从常驻直挂移除，仍可按需通过 Tier 2 检索加载。', 'ok');
    surfaceEnvelopeWarnings(env);
    await loadConfig();
    await fetchLibraryData();
    if (state.activeView === 'library') renderLibrary();
    if (state.activeView === 'overview') loadOverview();
  } catch (err) {
    handleApiError(err, '降至 Tier 2 失败');
  }
}

// ---- Scan & Adopt Modal ----
async function openScanModal() {
  openModal({
    eyebrow: 'DISCOVER & ADOPT',
    title: '扫描本机 AI 工具技能',
    wide: true,
    bodyHtml: '<div class="empty-inline">正在扫描 Top 5 宿主目录（~/.claude、~/.codex、~/.gemini、~/.cursor、~/.agents）…</div>',
    footerHtml: '<button class="btn btn-secondary" data-modal-close type="button">关闭</button>',
  });

  try {
    const env = await api('/api/library/scan', { method: 'POST', body: {} });
    const report = env.data || {};
    const discovered = Array.isArray(report.discovered) ? report.discovered : [];
    const scannedRoots = Array.isArray(report.scanned_roots) ? report.scanned_roots : [];
    const skipped = Array.isArray(report.skipped_managed) ? report.skipped_managed : [];

    let html = `
      <div class="notice-box">
        已扫描 <strong>${scannedRoots.length}</strong> 个目录，发现 <strong>${discovered.length}</strong> 项独立技能，自动跳过 <strong>${skipped.length}</strong> 项 SkillScene 托管场景包。
      </div>
    `;

    if (discovered.length === 0) {
      html += '<div class="empty-inline">本机工具目录中未发现可收编的新技能。</div>';
    } else {
      html += discovered
        .map((item, idx) => {
          const statusBadge = item.already_in_store
            ? item.store_sha256_matches
              ? '<span class="badge badge-green">已在中央库 (一致)</span>'
              : '<span class="badge badge-yellow">已在中央库 (已漂移)</span>'
            : '<span class="badge badge-blue">未收编</span>';
          const toolsText = Array.isArray(item.found_in_tools) ? item.found_in_tools.join(', ') : '';
          const adoptLabel = item.already_in_store
            ? item.store_sha256_matches
              ? '已收编'
              : '覆盖更新'
            : '一键收编';
          const disabledAttr = item.already_in_store && item.store_sha256_matches ? 'disabled' : '';

          return `
            <div class="scan-item-row" data-scan-idx="${idx}">
              <div style="min-width:0; flex:1;">
                <div class="inline-actions" style="margin-bottom:4px;">
                  <strong class="mono">${escapeHtml(item.suggested_id || item.name)}</strong>
                  ${statusBadge}
                  ${renderCapabilityBadges(item)}
                </div>
                <div class="muted-text" style="font-size:12.5px;">${escapeHtml(item.description || '暂无描述')}</div>
                <div class="mono-micro" style="margin-top:4px;">
                  发现于：${escapeHtml(toolsText)} · ${escapeHtml(item.canonical_path || '')}
                </div>
              </div>
              <div style="flex-shrink:0;">
                <button class="btn btn-primary btn-sm" data-adopt-idx="${idx}" ${disabledAttr} type="button">${adoptLabel}</button>
              </div>
            </div>
          `;
        })
        .join('');
    }

    document.getElementById('modal-body').innerHTML = html;

    document.querySelectorAll('[data-adopt-idx]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const idx = Number(btn.getAttribute('data-adopt-idx'));
        const item = discovered[idx];
        if (!item) return;
        btn.disabled = true;
        btn.textContent = '收编中…';
        try {
          const adoptEnv = await api('/api/library/adopt', {
            method: 'POST',
            body: {
              target: item.canonical_path || item.suggested_id,
              overwrite: Boolean(item.already_in_store && !item.store_sha256_matches),
            },
          });
          btn.textContent = '已收编';
          btn.className = 'btn btn-secondary btn-sm';
          showToast(`已收编技能：${item.suggested_id}`, '', 'ok');
          surfaceEnvelopeWarnings(adoptEnv);
          await fetchLibraryData();
          if (state.activeView === 'library') renderLibrary();
        } catch (err) {
          btn.disabled = false;
          btn.textContent = '重试收编';
          handleApiError(err, '收编技能失败');
        }
      });
    });
  } catch (err) {
    document.getElementById('modal-body').innerHTML = `
      <div class="notice-box notice-box--err">${escapeHtml(err.message || '扫描失败')}</div>
    `;
  }
}

// ---- Add Skill Modal ----
function openAddSkillModal() {
  openModal({
    eyebrow: 'ADD TO CENTRAL STORE',
    title: '添加技能（本地路径或 Git URL）',
    bodyHtml: `
      <form id="add-skill-form" class="form-stack">
        <div class="form-field">
          <label for="add-source-input">技能来源 <span class="mono-micro">source</span></label>
          <input type="text" id="add-source-input" class="input-field mono" required placeholder="/path/to/my-skill 或 https://github.com/org/repo.git">
          <span class="field-hint">支持包含 SKILL.md 的本地目录，或公开 Git 仓库地址。</span>
        </div>
        <div class="form-row-2">
          <div class="form-field">
            <label for="add-id-input">自定义技能 ID（可选）</label>
            <input type="text" id="add-id-input" class="input-field mono" placeholder="留空自动从目录名推断">
          </div>
          <div class="form-field">
            <label for="add-subpath-input">仓库子路径（可选）</label>
            <input type="text" id="add-subpath-input" class="input-field mono" placeholder="例如 skills/react-tips">
          </div>
        </div>
      </form>
    `,
    footerHtml: `
      <button class="btn btn-secondary" data-modal-close type="button">取消</button>
      <button class="btn btn-primary" id="btn-submit-add-skill" type="button">确认导入</button>
    `,
    onOpen: () => {
      document.getElementById('add-source-input')?.focus();
      document.getElementById('btn-submit-add-skill')?.addEventListener('click', async () => {
        const source = document.getElementById('add-source-input').value.trim();
        const id = document.getElementById('add-id-input').value.trim();
        const subpath = document.getElementById('add-subpath-input').value.trim();
        if (!source) {
          showToast('请填写本地目录路径或 Git URL', '', 'warn');
          return;
        }
        const submitBtn = document.getElementById('btn-submit-add-skill');
        submitBtn.disabled = true;
        submitBtn.textContent = '导入中…';
        try {
          const payload = { source };
          if (id) payload.id = id;
          if (subpath) payload.subpath = subpath;
          const env = await api('/api/library/add', { method: 'POST', body: payload });
          const addedId = env.data?.record?.id || id || source;
          closeModal();
          showToast(`已添加技能至中央库：${addedId}`, '', 'ok');
          surfaceEnvelopeWarnings(env);
          await fetchLibraryData();
          renderLibrary();
        } catch (err) {
          submitBtn.disabled = false;
          submitBtn.textContent = '确认导入';
          handleApiError(err, '导入技能失败');
        }
      });
    },
  });
}

// ---- Add Skill To Scene Modal ----
function openAddSkillToSceneModal(skill) {
  const scenes = state.config?.global?.scenes || {};
  const sceneIds = Object.keys(scenes);
  if (sceneIds.length === 0) {
    showToast('当前尚未创建场景', '请先前往“场景编排”新建一个场景。', 'warn');
    return;
  }

  const autoModeText = skill.isPure ? 'Inline → guide.md' : 'Tier 0-Stub → 原生副本';

  openModal({
    eyebrow: 'ASSIGN TO SCENE',
    title: `将 ${skill.id} 加入场景`,
    bodyHtml: `
      <div class="form-stack">
        <div class="notice-box">
          能力检测：${renderCapabilityBadges(skill)} · 选择 <code class="inline-code">auto</code> 将自动解析为 <strong>${escapeHtml(autoModeText)}</strong>。
        </div>
        <div class="form-row-2">
          <div class="form-field">
            <label for="assign-scene-select">目标场景</label>
            <select id="assign-scene-select" class="input-field">
              ${sceneIds.map((sid) => `<option value="${escapeAttr(sid)}">scene-${escapeHtml(sid)}</option>`).join('')}
            </select>
          </div>
          <div class="form-field">
            <label for="assign-mount-select">挂载模式 <span class="mono-micro">mount</span></label>
            <select id="assign-mount-select" class="input-field">
              <option value="auto">auto（推荐：按能力自动决策）</option>
              <option value="inline">inline（内联至 guide.md）</option>
              <option value="stub">stub（强制 Tier 0-Stub 静默原生）</option>
            </select>
          </div>
        </div>
        <div class="form-field">
          <label for="assign-usewhen-input">触发场景说明 <span class="mono-micro">use_when</span>（可选）</label>
          <input type="text" id="assign-usewhen-input" class="input-field" placeholder="例如：编写或重构 React Hooks 与状态管理时">
        </div>
        <div class="form-field">
          <label for="assign-note-input">补充备注 <span class="mono-micro">note</span>（可选）</label>
          <input type="text" id="assign-note-input" class="input-field" placeholder="例如：优先参考 references/hooks.md">
        </div>
      </div>
    `,
    footerHtml: `
      <button class="btn btn-secondary" data-modal-close type="button">取消</button>
      <button class="btn btn-primary" id="btn-confirm-assign-scene" type="button">确认加入</button>
    `,
    onOpen: () => {
      document.getElementById('btn-confirm-assign-scene')?.addEventListener('click', async () => {
        const sceneId = document.getElementById('assign-scene-select').value;
        const mount = document.getElementById('assign-mount-select').value;
        const useWhen = document.getElementById('assign-usewhen-input').value.trim();
        const note = document.getElementById('assign-note-input').value.trim();

        const btn = document.getElementById('btn-confirm-assign-scene');
        btn.disabled = true;
        try {
          const payload = { skill_id: skill.id, mount };
          if (useWhen) payload.use_when = useWhen;
          if (note) payload.note = note;
          const env = await api(`/api/scenes/${encodeURIComponent(sceneId)}/skills`, {
            method: 'POST',
            body: payload,
          });
          closeModal();
          showToast(`已将 ${skill.id} 加入 scene-${sceneId}`, '', 'ok');
          surfaceEnvelopeWarnings(env);
          await loadConfig();
          await fetchLibraryData();
          if (state.activeView === 'library') renderLibrary();
          if (state.activeView === 'scenes') renderScenesView();
        } catch (err) {
          btn.disabled = false;
          handleApiError(err, '加入场景失败');
        }
      });
    },
  });
}

// ---- Delete Skill Modal (Two-step confirmation + prune_refs + optional sync) ----
function formatPrunedSummary(prunedFrom) {
  if (!prunedFrom || typeof prunedFrom !== 'object') return '';
  const parts = [];
  if (prunedFrom.global_direct) parts.push('全局 Tier 0');
  if (Array.isArray(prunedFrom.global_scenes) && prunedFrom.global_scenes.length > 0) {
    parts.push(`全局场景(${prunedFrom.global_scenes.join(', ')})`);
  }
  if (prunedFrom.project_direct) parts.push('项目 Tier 0');
  if (Array.isArray(prunedFrom.project_scenes) && prunedFrom.project_scenes.length > 0) {
    parts.push(`项目场景(${prunedFrom.project_scenes.join(', ')})`);
  }
  return parts.length > 0 ? `已同步清理引用：${parts.join('、')}` : '';
}

function openDeleteSkillModal(skill) {
  const refs = [];
  if (skill.mounts.directScopes.length > 0) {
    refs.push(`Tier 0 直挂 (${skill.mounts.directScopes.join(', ')})`);
  }
  for (const r of skill.mounts.sceneRefs) {
    refs.push(`场景 scene-${r.scene_id}`);
  }

  openModal({
    eyebrow: 'CONFIRM REMOVAL',
    title: `删除中央库技能：${skill.id}`,
    bodyHtml: `
      <div class="form-stack">
        <div class="notice-box notice-box--err">
          此操作将从 <code class="inline-code">~/.skillscene/store/${escapeHtml(skill.id)}</code> 永久移除该技能目录与索引记录。
        </div>
        ${
          refs.length > 0
            ? `<div class="notice-box notice-box--warn">该技能当前仍被以下配置引用：<strong>${escapeHtml(refs.join('、'))}</strong>。</div>`
            : ''
        }
        <div class="delete-options-box">
          <label class="checkbox-inline">
            <input type="checkbox" id="delete-prune-refs-check" checked>
            <span>同时从 Tier 0 直挂与所有场景引用中移除（<code class="inline-code">prune_refs</code>）</span>
          </label>
          <label class="checkbox-inline">
            <input type="checkbox" id="delete-auto-compile-check">
            <span>删除后立即执行编译同步受管应用（仅同步受管产物，不自动开启 takeover）</span>
          </label>
        </div>
        <label class="checkbox-inline">
          <input type="checkbox" id="confirm-delete-skill-check">
          <span>我确认永久删除技能 <code class="inline-code">${escapeHtml(skill.id)}</code></span>
        </label>
        <div id="delete-skill-status"></div>
      </div>
    `,
    footerHtml: `
      <button class="btn btn-secondary" data-modal-close type="button">取消</button>
      <button class="btn btn-danger" id="btn-confirm-delete-skill" disabled type="button">永久删除</button>
    `,
    onOpen: () => {
      const check = document.getElementById('confirm-delete-skill-check');
      const pruneCheck = document.getElementById('delete-prune-refs-check');
      const compileCheck = document.getElementById('delete-auto-compile-check');
      const statusBox = document.getElementById('delete-skill-status');
      const btn = document.getElementById('btn-confirm-delete-skill');

      check.addEventListener('change', () => {
        btn.disabled = !check.checked;
      });

      btn.addEventListener('click', async () => {
        const pruneRefs = Boolean(pruneCheck?.checked);
        const autoCompile = Boolean(compileCheck?.checked);
        btn.disabled = true;
        btn.textContent = '删除中…';
        statusBox.innerHTML = '';

        try {
          const deletePath = `/api/library/${encodeURIComponent(skill.id)}?prune_refs=${pruneRefs ? 'true' : 'false'}`;
          const env = await api(deletePath, { method: 'DELETE' });
          const prunedMsg = formatPrunedSummary(env.data?.pruned_from);

          await loadConfig();
          await fetchLibraryData();
          if (state.activeView === 'library') renderLibrary();

          if (autoCompile) {
            btn.textContent = '正在同步受管应用…';
            const compileEnv = await api('/api/compile', {
              method: 'POST',
              body: {
                scope: 'all',
                dry_run: false,
                force: false,
                shared: false,
                takeover: false,
              },
              allowErrorEnvelope: true,
            });

            if (compileEnv.ok) {
              closeModal();
              const snapHint = compileEnv.data?.snapshot_id
                ? `快照：${compileEnv.data.snapshot_id}`
                : '';
              const detail = [prunedMsg, '已同步编译受管应用产物', snapHint]
                .filter(Boolean)
                .join(' · ');
              showToast(`已删除 ${skill.id} 并同步受管应用`, detail, 'ok', 5500);
              surfaceEnvelopeWarnings(env);
              surfaceEnvelopeWarnings(compileEnv);
              if (state.overview) loadOverview();
              return;
            }

            // Skill is already deleted; guide user to Deploy page for explicit confirmation (e.g. --shared / --force)
            const firstErr = compileEnv.errors[0] || {
              code: 'E_INTERNAL',
              message: '同步编译被门禁拦截',
            };
            statusBox.innerHTML = `
              <div class="notice-box notice-box--warn">
                <div><strong>技能 ${escapeHtml(skill.id)} 已从中央库删除</strong>${prunedMsg ? `（${escapeHtml(prunedMsg)}）` : ''}，但自动编译同步遇到门禁：</div>
                <div class="mono-micro" style="margin-top:6px;">[${escapeHtml(firstErr.code || 'ERROR')}] ${escapeHtml(firstErr.message || '')}</div>
                ${firstErr.hint ? `<div class="mono-micro" style="margin-top:4px;">建议：${escapeHtml(firstErr.hint)}</div>` : ''}
                <div style="margin-top:10px;">
                  <button class="btn btn-primary btn-sm" id="btn-delete-goto-deploy" type="button">前往编译部署页处理</button>
                </div>
              </div>
            `;
            btn.textContent = '已删除';
            btn.disabled = true;
            document.getElementById('btn-delete-goto-deploy')?.addEventListener('click', () => {
              closeModal();
              switchView('deploy', { autoDryRun: true });
            });
            return;
          }

          closeModal();
          showToast(
            `已从中央库删除 ${skill.id}`,
            prunedMsg || (refs.length > 0 ? '提醒：该技能仍有残留引用，编译前请先清理。' : ''),
            'ok',
            5000,
          );
          surfaceEnvelopeWarnings(env);
        } catch (err) {
          btn.disabled = false;
          btn.textContent = '永久删除';
          handleApiError(err, '删除技能失败');
        }
      });
    },
  });
}

// ---- Skill Detail Drawer ----
function syncLocalSkillNoteState(skillId, note, updatedAt) {
  const cleanNote = note || null;
  const cleanUpdated = updatedAt || null;
  for (const list of [state.library, state.libraryRaw]) {
    const item = list.find((s) => s.id === skillId);
    if (item) {
      item.note = cleanNote;
      item.note_updated_at = cleanUpdated;
    }
  }
  if (state.activeView === 'library') {
    renderLibrary();
  }
}

async function openSkillDrawer(skillId, opts = {}) {
  openDrawerShell('加载中…', skillId, '<div class="empty-inline">正在读取 SKILL.md 与静态能力分析…</div>');

  try {
    const env = await api(`/api/library/${encodeURIComponent(skillId)}`);
    const detail = env.data || {};
    const rec = detail.record || detail;
    const analysis = detail.analysis || {};
    const currentNote = detail.note ?? rec.note ?? '';
    const noteUpdatedAt = detail.note_updated_at ?? rec.note_updated_at ?? null;
    const normalized = normalizeLibrarySkill(
      {
        ...rec,
        note: currentNote || null,
        note_updated_at: noteUpdatedAt,
        trusted: detail.trusted ?? rec.trusted,
        script_files: detail.script_files || analysis.script_files || [],
      },
      state.config,
    );

    const rawSkillMd = detail.raw_skill_md || detail.body || rec.body_preview || '';
    const scriptFiles = detail.script_files || analysis.script_files || [];
    const resourceFiles = detail.resource_files || rec.resource_files || analysis.resource_files || [];
    const updatedText = noteUpdatedAt
      ? `上次更新：${formatTime(noteUpdatedAt)}`
      : '未添加备注';

    const bodyHtml = `
      <div class="inline-actions">
        ${renderCapabilityBadges(normalized)}
        ${renderMountBadges(normalized)}
      </div>

      <div class="kv-grid">
        <div class="kv-cell">
          <div class="kv-key">来源类型 / URI</div>
          <div class="kv-val mono">${escapeHtml(rec.source_type || 'local')} · ${escapeHtml(rec.source_uri || '—')}</div>
        </div>
        <div class="kv-cell">
          <div class="kv-key">内容指纹 (SHA-256)</div>
          <div class="kv-val mono">${escapeHtml(shortSha(rec.content_sha256))}</div>
        </div>
        <div class="kv-cell">
          <div class="kv-key">描述长度 / 正文体积</div>
          <div class="kv-val mono">${charCount(rec.description)} chars (${utf8Bytes(rec.description)} B) · ${escapeHtml(formatBytes(rec.body_bytes))}</div>
        </div>
        <div class="kv-cell">
          <div class="kv-key">层级约束 / 更新时间</div>
          <div class="kv-val mono">${escapeHtml(normalized.tier_restriction)} · ${escapeHtml(formatTime(rec.updated_at))}</div>
        </div>
      </div>

      <div class="inline-actions">
        ${
          normalized.hasScripts
            ? `<button class="btn ${normalized.trusted ? 'btn-secondary' : 'btn-trust'} btn-sm" id="drawer-btn-trust" type="button">${
                normalized.trusted ? '撤销脚本信任' : '审阅并信任脚本'
              }</button>`
            : ''
        }
        <button class="btn btn-secondary btn-sm" id="drawer-btn-copy-md" type="button">复制 SKILL.md</button>
      </div>

      ${
        scriptFiles.length > 0
          ? `
          <div>
            <div class="control-label" style="margin-bottom:6px;">检测到的脚本文件 (${scriptFiles.length})</div>
            <div class="resource-chip-list">
              ${scriptFiles.map((f) => `<span class="badge badge-yellow mono">${escapeHtml(f)}</span>`).join('')}
            </div>
          </div>
        `
          : ''
      }

      ${
        resourceFiles.length > 0
          ? `
          <div>
            <div class="control-label" style="margin-bottom:6px;">附带资源文件（点击安全查看）</div>
            <div class="resource-chip-list" id="drawer-resource-chips">
              <button class="resource-chip is-active" data-drawer-res="" type="button">SKILL.md</button>
              ${resourceFiles
                .map(
                  (f) => `<button class="resource-chip" data-drawer-res="${escapeAttr(f)}" type="button">${escapeHtml(f)}</button>`,
                )
                .join('')}
            </div>
          </div>
        `
          : ''
      }

      <section class="drawer-note-card" aria-label="本地备注">
        <div class="drawer-note-head">
          <label class="drawer-note-title" for="drawer-note-input">
            <svg width="14" height="14" viewBox="0 0 20 20" fill="none" aria-hidden="true">
              <path d="M13.5 3.5L16.5 6.5L7 16H4V13L13.5 3.5Z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/>
            </svg>
            <span>本地备注</span>
          </label>
          <span class="mono-micro">仅存本机，不修改原 SKILL.md · <kbd>⌘/Ctrl+Enter</kbd></span>
        </div>
        <textarea id="drawer-note-input" class="textarea-input drawer-note-textarea" rows="3" placeholder="记录适用场景、注意事项、自定义用法或版本备忘（仅保存在本机 SQLite，不影响哈希与信任态）…"></textarea>
        <div class="drawer-note-footer">
          <span class="mono-micro" id="drawer-note-updated">${escapeHtml(updatedText)}</span>
          <div class="inline-actions">
            <button class="btn btn-secondary btn-xs" id="drawer-btn-clear-note" type="button" ${currentNote ? '' : 'disabled'}>清空</button>
            <button class="btn btn-primary btn-xs" id="drawer-btn-save-note" type="button">保存备注</button>
          </div>
        </div>
      </section>

      <div class="faux-window">
        <div class="faux-window-bar">
          <span class="faux-dots" aria-hidden="true"><i></i><i></i><i></i></span>
          <span class="mono-micro" id="drawer-viewer-filename">SKILL.md</span>
          <span class="mono-micro" id="drawer-viewer-size">${escapeHtml(formatBytes(utf8Bytes(rawSkillMd)))}</span>
        </div>
        <pre class="code-viewer" id="drawer-viewer-content"></pre>
      </div>
    `;

    openDrawerShell(rec.name || rec.id, rec.id, bodyHtml);
    const viewerEl = document.getElementById('drawer-viewer-content');
    viewerEl.textContent = rawSkillMd;

    const noteInput = document.getElementById('drawer-note-input');
    const noteUpdatedEl = document.getElementById('drawer-note-updated');
    const clearNoteBtn = document.getElementById('drawer-btn-clear-note');
    const saveNoteBtn = document.getElementById('drawer-btn-save-note');
    if (noteInput) {
      noteInput.value = currentNote || '';
    }

    const persistNote = async (rawNoteText) => {
      if (saveNoteBtn) {
        saveNoteBtn.disabled = true;
        saveNoteBtn.textContent = '保存中…';
      }
      if (clearNoteBtn) clearNoteBtn.disabled = true;
      try {
        const noteEnv = await api(`/api/library/${encodeURIComponent(skillId)}/note`, {
          method: 'PUT',
          body: { note: rawNoteText },
        });
        const data = noteEnv.data || {};
        const savedNote = data.note || '';
        const savedUpdatedAt = data.updated_at || null;
        if (noteInput) noteInput.value = savedNote;
        if (noteUpdatedEl) {
          noteUpdatedEl.textContent = savedUpdatedAt
            ? `上次更新：${formatTime(savedUpdatedAt)}`
            : '未添加备注';
        }
        if (clearNoteBtn) clearNoteBtn.disabled = !savedNote;
        syncLocalSkillNoteState(skillId, savedNote || null, savedUpdatedAt);
        showToast(
          data.cleared ? `已清空本地备注：${skillId}` : `已保存本地备注：${skillId}`,
          '仅存本机 SQLite，原 SKILL.md 与信任态保持不变。',
          'ok',
        );
      } catch (err) {
        if (clearNoteBtn) clearNoteBtn.disabled = !(noteInput && noteInput.value.trim());
        handleApiError(err, '保存本地备注失败');
      } finally {
        if (saveNoteBtn) {
          saveNoteBtn.disabled = false;
          saveNoteBtn.textContent = '保存备注';
        }
      }
    };

    saveNoteBtn?.addEventListener('click', () => {
      persistNote(noteInput ? noteInput.value : '');
    });

    clearNoteBtn?.addEventListener('click', () => {
      persistNote('');
    });

    noteInput?.addEventListener('keydown', (e) => {
      if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') {
        e.preventDefault();
        persistNote(noteInput.value);
      }
    });

    if (opts.focusNote && noteInput) {
      window.setTimeout(() => {
        noteInput.scrollIntoView({ behavior: 'smooth', block: 'center' });
        noteInput.focus();
        noteInput.setSelectionRange(noteInput.value.length, noteInput.value.length);
      }, 60);
    }

    document.getElementById('drawer-btn-copy-md')?.addEventListener('click', () => {
      copyToClipboard(viewerEl.textContent || '', '已复制当前文档内容');
    });

    document.getElementById('drawer-btn-trust')?.addEventListener('click', async () => {
      await toggleSkillTrust(normalized);
      openSkillDrawer(skillId);
    });

    document.querySelectorAll('[data-drawer-res]').forEach((chip) => {
      chip.addEventListener('click', async () => {
        const resPath = chip.getAttribute('data-drawer-res');
        document.querySelectorAll('[data-drawer-res]').forEach((c) => c.classList.remove('is-active'));
        chip.classList.add('is-active');
        if (!resPath) {
          document.getElementById('drawer-viewer-filename').textContent = 'SKILL.md';
          document.getElementById('drawer-viewer-size').textContent = formatBytes(utf8Bytes(rawSkillMd));
          viewerEl.textContent = rawSkillMd;
          return;
        }
        viewerEl.textContent = '正在安全读取资源文件…';
        try {
          const resEnv = await api(
            `/api/load/${encodeURIComponent(skillId)}?resource=${encodeURIComponent(resPath)}`,
          );
          const payload = resEnv.data || {};
          document.getElementById('drawer-viewer-filename').textContent = payload.resource_path || resPath;
          document.getElementById('drawer-viewer-size').textContent = formatBytes(payload.size_bytes ?? utf8Bytes(payload.content || ''));
          viewerEl.textContent = payload.content ?? '';
        } catch (err) {
          viewerEl.textContent = `无法读取资源：${err.message}`;
        }
      });
    });
  } catch (err) {
    openDrawerShell('读取失败', skillId, `<div class="notice-box notice-box--err">${escapeHtml(err.message)}</div>`);
  }
}

// ============================================================================
// VIEW 3: SCENES ORCHESTRATION & LIVE PREVIEW
// ============================================================================

async function loadScenes() {
  try {
    await Promise.all([loadConfig(), fetchLibraryData()]);
    const scenes = state.config?.global?.scenes || {};
    const ids = Object.keys(scenes);
    if (!state.selectedSceneId || !scenes[state.selectedSceneId]) {
      state.selectedSceneId = ids[0] || null;
    }
    renderScenesView();
    if (state.selectedSceneId) {
      await loadScenePreview(state.selectedSceneId);
    }
  } catch (err) {
    handleApiError(err, '加载场景配置失败');
  }
}

function updateDescByteMeter(text, els) {
  const bytes = utf8Bytes(text);
  const chars = charCount(text);
  const pct = clamp((bytes / 1024) * 100, 0, 100);

  let tone = 'ok';
  let statusNote = '220B Codex 核心区内';
  if (chars > 1024) {
    tone = 'err';
    statusNote = '超出 1,024 chars 硬上限';
  } else if (bytes > 256) {
    tone = 'warn';
    statusNote = '超出 256B Codex 警戒（核心词请前置）';
  } else if (bytes > 220) {
    tone = 'warn';
    statusNote = '接近 256B Codex 分组提醒线';
  }

  if (els.counter) {
    els.counter.textContent = `${bytes} B · ${chars} chars — ${statusNote}`;
  }
  if (els.dot) {
    els.dot.className = `status-dot status-dot--${tone}`;
  }
  if (els.fill) {
    els.fill.style.width = `${pct}%`;
    els.fill.style.backgroundColor =
      tone === 'err'
        ? 'var(--pastel-red-ink)'
        : tone === 'warn'
          ? 'var(--pastel-yellow-ink)'
          : 'var(--pastel-green-ink)';
  }
}

function renderScenesView() {
  const scenes = state.config?.global?.scenes || {};
  const ids = Object.keys(scenes);
  document.getElementById('scenes-total-count').textContent = `${ids.length} 个`;

  const listEl = document.getElementById('scene-list');
  if (ids.length === 0) {
    listEl.innerHTML = '<div class="empty-inline">尚无场景，点击右上角“新建场景”。</div>';
  } else {
    listEl.innerHTML = ids
      .map((sid) => {
        const sc = scenes[sid];
        const desc = sc.trigger?.description || '';
        const bytes = utf8Bytes(desc);
        const chars = charCount(desc);
        const dotTone = chars > 1024 ? 'err' : bytes > 220 ? 'warn' : 'ok';
        const mode = sc.trigger?.mode || 'explicit';
        const memberCount = Array.isArray(sc.skills) ? sc.skills.length : 0;
        const selectedClass = sid === state.selectedSceneId ? 'is-selected' : '';

        return `
          <button class="scene-list-item ${selectedClass}" data-select-scene="${escapeAttr(sid)}" type="button">
            <div class="scene-list-top">
              <span class="scene-list-name">scene-${escapeHtml(sid)}</span>
              <span class="status-dot status-dot--${dotTone}" title="${bytes} B / ${chars} chars"></span>
            </div>
            <div class="scene-list-meta">
              <span class="mono">${escapeHtml(mode)}</span>
              <span>${memberCount} 成员 · ${bytes}B</span>
            </div>
          </button>
        `;
      })
      .join('');

    listEl.querySelectorAll('[data-select-scene]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const sid = btn.getAttribute('data-select-scene');
        if (!sid || sid === state.selectedSceneId) return;
        state.selectedSceneId = sid;
        renderScenesView();
        loadScenePreview(sid);
      });
    });
  }

  const emptyEl = document.getElementById('scene-empty-selection');
  const workspaceEl = document.getElementById('scene-workspace');

  if (!state.selectedSceneId || !scenes[state.selectedSceneId]) {
    emptyEl.classList.remove('is-hidden');
    workspaceEl.classList.add('is-hidden');
    return;
  }

  emptyEl.classList.add('is-hidden');
  workspaceEl.classList.remove('is-hidden');

  const sid = state.selectedSceneId;
  const scene = scenes[sid];

  document.getElementById('scene-edit-artifact').textContent = `scene-${sid}`;
  document.getElementById('scene-preview-filename').textContent = `scene-${sid}/SKILL.md`;
  document.getElementById('scene-preview-bar-title').textContent = `scene-${sid}/SKILL.md`;

  const descInput = document.getElementById('scene-desc-input');
  descInput.value = scene.trigger?.description || '';
  document.getElementById('scene-mode-select').value = scene.trigger?.mode || 'explicit';
  document.getElementById('scene-notfor-input').value = scene.trigger?.not_for || '';

  updateDescByteMeter(descInput.value, {
    counter: document.getElementById('scene-desc-counter'),
    dot: document.getElementById('scene-desc-dot'),
    fill: document.getElementById('scene-desc-gauge-fill'),
  });

  renderSceneMembers(sid, scene);
}

function renderSceneMembers(sceneId, scene) {
  const container = document.getElementById('scene-member-list');
  const members = Array.isArray(scene.skills) ? scene.skills : [];
  if (members.length === 0) {
    container.innerHTML =
      '<div class="empty-inline">该场景暂无成员，点击右上角“从库添加成员”开始编排。</div>';
    return;
  }

  const previewMembersMap = new Map();
  if (state.scenePreview?.scene_id === sceneId && Array.isArray(state.scenePreview.members)) {
    for (const pm of state.scenePreview.members) {
      previewMembersMap.set(pm.skill_id, pm);
    }
  }

  container.innerHTML = members
    .map((m) => {
      const libSkill = state.library.find((s) => s.id === m.id);
      const pm = previewMembersMap.get(m.id);
      const configuredMount = (m.mount || pm?.requested_mount || pm?.configured_mount || 'auto').toLowerCase();
      const isPure = libSkill ? libSkill.isPure : true;

      const resolvedMode =
        String(
          pm?.resolved_mount ||
            pm?.resolved_mode ||
            (libSkill?.mounts?.directScopes?.includes('global')
              ? 'direct_reference'
              : configuredMount === 'stub' || (configuredMount === 'auto' && !isPure)
                ? 'stub'
                : 'inline'),
        ).toLowerCase();

      const resolvedBadge =
        resolvedMode === 'direct_reference'
          ? '<span class="badge badge-blue">Tier 0 原生直挂 → 直接引用</span>'
          : resolvedMode === 'stub'
            ? '<span class="badge badge-yellow">Tier 0-Stub → 原生副本</span>'
            : resolvedMode === 'blocked'
              ? '<span class="badge badge-red">能力拦截 → 需 Stub 或 Tier 0</span>'
              : '<span class="badge badge-green">Inline → guide.md</span>';

      const capHtml = libSkill
        ? renderCapabilityBadges(libSkill)
        : '<span class="badge badge-red">中央库缺失</span>';

      return `
        <div class="member-row" data-member-id="${escapeAttr(m.id)}">
          <div class="member-row-top">
            <div class="member-identity">
              <span class="member-id">${escapeHtml(m.id)}</span>
              ${resolvedBadge}
              ${capHtml}
            </div>
            <div class="inline-actions">
              <button class="btn btn-secondary btn-xs" data-member-inspect="${escapeAttr(m.id)}" type="button">查看原文</button>
              <button class="btn btn-danger-ghost btn-xs" data-member-remove="${escapeAttr(m.id)}" type="button">移除</button>
            </div>
          </div>

          <div class="member-controls-row">
            <div class="member-mini-field">
              <label>挂载模式 (mount)</label>
              <select class="input-field" data-member-mount="${escapeAttr(m.id)}">
                <option value="auto" ${configuredMount === 'auto' ? 'selected' : ''}>auto (自动)</option>
                <option value="inline" ${configuredMount === 'inline' ? 'selected' : ''}>inline (内联)</option>
                <option value="stub" ${configuredMount === 'stub' ? 'selected' : ''}>stub (静默原生)</option>
              </select>
            </div>
            <div class="member-mini-field">
              <label>触发条件 (use_when)</label>
              <input type="text" class="input-field" data-member-usewhen="${escapeAttr(m.id)}" value="${escapeAttr(m.use_when || '')}" placeholder="何时优先查阅本成员…">
            </div>
            <div class="member-mini-field">
              <label>编排备注 (note)</label>
              <input type="text" class="input-field" data-member-note="${escapeAttr(m.id)}" value="${escapeAttr(m.note || '')}" placeholder="附加说明或注意事项">
            </div>
            <div>
              <button class="btn btn-secondary btn-sm" data-member-save="${escapeAttr(m.id)}" type="button">更新</button>
            </div>
          </div>
        </div>
      `;
    })
    .join('');

  container.querySelectorAll('[data-member-inspect]').forEach((btn) => {
    btn.addEventListener('click', () => {
      openSkillDrawer(btn.getAttribute('data-member-inspect'));
    });
  });

  container.querySelectorAll('[data-member-mount]').forEach((sel) => {
    sel.addEventListener('change', () => {
      const skillId = sel.getAttribute('data-member-mount');
      saveSceneMemberRow(sceneId, skillId);
    });
  });

  container.querySelectorAll('[data-member-save]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const skillId = btn.getAttribute('data-member-save');
      saveSceneMemberRow(sceneId, skillId);
    });
  });

  container.querySelectorAll('[data-member-remove]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const skillId = btn.getAttribute('data-member-remove');
      btn.disabled = true;
      try {
        const env = await api(
          `/api/scenes/${encodeURIComponent(sceneId)}/skills/${encodeURIComponent(skillId)}`,
          { method: 'DELETE' },
        );
        showToast(`已从 scene-${sceneId} 移除 ${skillId}`, '', 'ok');
        surfaceEnvelopeWarnings(env);
        await loadConfig();
        await fetchLibraryData();
        renderScenesView();
        await loadScenePreview(sceneId);
      } catch (err) {
        btn.disabled = false;
        handleApiError(err, '移除成员失败');
      }
    });
  });
}

async function saveSceneMemberRow(sceneId, skillId) {
  const row = document.querySelector(`.member-row[data-member-id="${CSS.escape(skillId)}"]`);
  if (!row) return;
  const mount = row.querySelector(`[data-member-mount]`)?.value || 'auto';
  const useWhen = row.querySelector(`[data-member-usewhen]`)?.value?.trim() || '';
  const note = row.querySelector(`[data-member-note]`)?.value?.trim() || '';

  try {
    const payload = {
      skill_id: skillId,
      mount,
      use_when: useWhen || null,
      note: note || null,
    };
    const env = await api(`/api/scenes/${encodeURIComponent(sceneId)}/skills`, {
      method: 'POST',
      body: payload,
    });
    showToast(`已更新成员 ${skillId} 挂载配置`, '', 'ok');
    surfaceEnvelopeWarnings(env);
    await loadConfig();
    await fetchLibraryData();
    await loadScenePreview(sceneId);
    renderScenesView();
  } catch (err) {
    handleApiError(err, '更新成员配置失败');
  }
}

async function saveCurrentSceneMeta() {
  const sid = state.selectedSceneId;
  if (!sid) return;
  const description = document.getElementById('scene-desc-input').value.trim();
  const mode = document.getElementById('scene-mode-select').value;
  const notFor = document.getElementById('scene-notfor-input').value.trim();

  if (!description) {
    showToast('trigger.description 不能为空', '', 'warn');
    return;
  }
  if (charCount(description) > 1024) {
    showToast('trigger.description 超出 1,024 字符硬上限', '请精简描述文本后再保存。', 'err');
    return;
  }

  const btn = document.getElementById('btn-save-scene');
  btn.disabled = true;
  try {
    const env = await api(`/api/scenes/${encodeURIComponent(sid)}`, {
      method: 'PUT',
      body: {
        description,
        mode,
        not_for: notFor,
      },
    });
    showToast(`已保存 scene-${sid}`, '', 'ok');
    surfaceEnvelopeWarnings(env);
    await loadConfig();
    renderScenesView();
    await loadScenePreview(sid);
  } catch (err) {
    handleApiError(err, '保存场景失败');
  } finally {
    btn.disabled = false;
  }
}

async function loadScenePreview(sceneId) {
  if (!sceneId) return;
  const codeEl = document.getElementById('scene-preview-code');
  const sizeLabel = document.getElementById('scene-preview-size-label');
  const sizeBar = document.getElementById('scene-preview-size-bar');
  const warnBox = document.getElementById('scene-preview-warnings');
  const stubsBox = document.getElementById('scene-preview-stubs');
  const bytesMeta = document.getElementById('scene-preview-bytes-meta');

  codeEl.textContent = '正在实时编译预览 scene-' + sceneId + '/SKILL.md …';
  warnBox.innerHTML = '';
  stubsBox.innerHTML = '';

  try {
    const env = await api(`/api/scenes/${encodeURIComponent(sceneId)}/preview?scope=global`, {
      allowErrorEnvelope: true,
    });

    if (!env.ok) {
      const first = env.errors[0];
      warnBox.innerHTML = `
        <div class="notice-box notice-box--err">
          <strong>${escapeHtml(first?.code || 'PREVIEW_ERROR')}</strong>：${escapeHtml(first?.message || '预览失败')}
          ${first?.hint ? `<div style="margin-top:4px;">建议：${escapeHtml(first.hint)}</div>` : ''}
        </div>
      `;
      codeEl.textContent = '无法生成预览，请根据上方提示调整成员挂载模式或描述长度。';
      return;
    }

    const preview = env.data || {};
    state.scenePreview = preview;

    const mdText = preview.rendered_skill_md ?? preview.skill_md ?? '';
    const bodyBytes = preview.entry_body_bytes ?? preview.body_bytes ?? utf8Bytes(mdText);
    const maxBytes = preview.max_body_bytes ?? 24000;
    const kb = (bodyBytes / 1000).toFixed(1);
    const maxKb = Math.round(maxBytes / 1000);
    const pct = clamp((bodyBytes / maxBytes) * 100, 0, 100);

    sizeLabel.textContent = `${kb} KB / ${maxKb} KB (${pct.toFixed(1)}%)`;
    sizeBar.style.width = `${pct}%`;
    sizeBar.className = `progress-fill ${progressToneClass(pct)}`;
    bytesMeta.textContent = `${bodyBytes} B`;
    codeEl.textContent = mdText;

    const allWarns = [...(env.warnings || []), ...(preview.warnings || [])];
    if (allWarns.length > 0) {
      warnBox.innerHTML = allWarns
        .map((w) => `<div class="notice-box notice-box--warn">${escapeHtml(w)}</div>`)
        .join('');
    }

    const stubs = Array.isArray(preview.stub_entries) ? preview.stub_entries : [];
    if (stubs.length > 0) {
      stubsBox.innerHTML = `
        <div class="notice-box">
          <strong>伴随生成的 Tier 0-Stub 静默原生副本（${stubs.length}）：</strong>
          <div class="pill-group" style="margin-top:6px;">
            ${stubs
              .map(
                (st) =>
                  `<span class="badge badge-yellow mono">${escapeHtml(typeof st === 'string' ? st : st.artifact_name || st.skill_id)}</span>`,
              )
              .join('')}
          </div>
        </div>
      `;
    }

    // Re-sync member resolved badges from compiler preview
    const scene = state.config?.global?.scenes?.[sceneId];
    if (scene && state.selectedSceneId === sceneId) {
      renderSceneMembers(sceneId, scene);
    }
  } catch (err) {
    codeEl.textContent = `预览请求异常：${err.message}`;
  }
}

function openCreateSceneModal() {
  openModal({
    eyebrow: 'NEW TIER 1 SCENE',
    title: '新建场景包',
    bodyHtml: `
      <form id="create-scene-form" class="form-stack">
        <div class="form-field">
          <label for="new-scene-id">场景 ID <span class="mono-micro">scene-&lt;id&gt;</span></label>
          <input type="text" id="new-scene-id" class="input-field mono" required maxlength="58" placeholder="例如：frontend-craft、rust-systems">
          <span class="field-hint">仅限小写字母、数字与单连字符（最长 58 字符，编译产物名为 scene-&lt;id&gt;）。</span>
        </div>
        <div class="form-field">
          <div class="field-label-row">
            <label for="new-scene-desc">触发描述 <span class="mono-micro">trigger.description</span></label>
            <div class="byte-meter-status">
              <span class="status-dot status-dot--ok" id="new-scene-desc-dot"></span>
              <span class="mono" id="new-scene-desc-counter">0 B · 0 chars</span>
            </div>
          </div>
          <textarea id="new-scene-desc" class="textarea-input" rows="3" required placeholder="描述该场景覆盖的领域与任务意图，核心关键词请放在前 220 字节以内…"></textarea>
        </div>
        <div class="form-row-2">
          <div class="form-field">
            <label for="new-scene-mode">触发模式 <span class="mono-micro">mode</span></label>
            <select id="new-scene-mode" class="input-field">
              <option value="explicit">explicit（显式路由）</option>
              <option value="implicit">implicit（隐式触发）</option>
              <option value="agents_md">agents_md（锚点协同）</option>
            </select>
          </div>
          <div class="form-field">
            <label for="new-scene-notfor">排除边界 <span class="mono-micro">not_for</span>（可选）</label>
            <input type="text" id="new-scene-notfor" class="input-field" placeholder="不适用于哪些任务">
          </div>
        </div>
      </form>
    `,
    footerHtml: `
      <button class="btn btn-secondary" data-modal-close type="button">取消</button>
      <button class="btn btn-primary" id="btn-submit-create-scene" type="button">创建场景</button>
    `,
    onOpen: () => {
      const idInput = document.getElementById('new-scene-id');
      const descInput = document.getElementById('new-scene-desc');
      idInput?.focus();
      descInput?.addEventListener('input', () => {
        updateDescByteMeter(descInput.value, {
          counter: document.getElementById('new-scene-desc-counter'),
          dot: document.getElementById('new-scene-desc-dot'),
        });
      });

      document.getElementById('btn-submit-create-scene')?.addEventListener('click', async () => {
        const id = idInput.value.trim();
        const description = descInput.value.trim();
        const mode = document.getElementById('new-scene-mode').value;
        const notFor = document.getElementById('new-scene-notfor').value.trim();

        if (!SCENE_ID_RE.test(id) || id.length > 58) {
          showToast('场景 ID 格式不合法', '仅允许小写字母、数字和连字符，例如 frontend-craft。', 'warn');
          return;
        }
        if (!description) {
          showToast('请填写触发描述', '', 'warn');
          return;
        }

        const btn = document.getElementById('btn-submit-create-scene');
        btn.disabled = true;
        try {
          const payload = { id, description, mode };
          if (notFor) payload.not_for = notFor;
          const env = await api('/api/scenes', { method: 'POST', body: payload });
          closeModal();
          showToast(`已创建场景 scene-${id}`, '', 'ok');
          surfaceEnvelopeWarnings(env);
          state.selectedSceneId = id;
          await loadConfig();
          renderScenesView();
          await loadScenePreview(id);
        } catch (err) {
          btn.disabled = false;
          handleApiError(err, '创建场景失败');
        }
      });
    },
  });
}

function openDeleteSceneModal(sceneId) {
  openModal({
    eyebrow: 'DELETE SCENE',
    title: `删除场景 scene-${sceneId}`,
    bodyHtml: `
      <div class="notice-box notice-box--warn">
        删除场景配置不会删除中央库中的技能本体；已创建的轻量快照支持随时撤销回滚。
      </div>
    `,
    footerHtml: `
      <button class="btn btn-secondary" data-modal-close type="button">取消</button>
      <button class="btn btn-danger" id="btn-confirm-delete-scene" type="button">确认删除</button>
    `,
    onOpen: () => {
      document.getElementById('btn-confirm-delete-scene')?.addEventListener('click', async () => {
        const btn = document.getElementById('btn-confirm-delete-scene');
        btn.disabled = true;
        try {
          const env = await api(`/api/scenes/${encodeURIComponent(sceneId)}`, { method: 'DELETE' });
          closeModal();
          showToast(`已删除场景 scene-${sceneId}`, '', 'ok');
          surfaceEnvelopeWarnings(env);
          state.selectedSceneId = null;
          await loadScenes();
        } catch (err) {
          btn.disabled = false;
          handleApiError(err, '删除场景失败');
        }
      });
    },
  });
}

function openAddMemberToSceneModal(sceneId) {
  const scene = state.config?.global?.scenes?.[sceneId];
  if (!scene) return;
  const existingIds = new Set((scene.skills || []).map((m) => m.id));
  const available = state.library.filter((s) => !existingIds.has(s.id));

  if (available.length === 0) {
    showToast('没有可添加的技能', '中央库中的技能已全部在该场景中，或中央库为空。', 'warn');
    return;
  }

  openModal({
    eyebrow: `SCENE-${sceneId.toUpperCase()}`,
    title: '从中央库添加场景成员',
    wide: true,
    bodyHtml: `
      <div class="form-stack">
        <div class="search-field">
          <input type="search" id="picker-search-input" class="input-plain" placeholder="过滤中央库技能…">
        </div>
        <div class="form-row-2">
          <div class="form-field">
            <label for="picker-mount-select">默认挂载模式 <span class="mono-micro">mount</span></label>
            <select id="picker-mount-select" class="input-field">
              <option value="auto">auto（纯知识内联 / 含脚本或特权自动 Tier 0-Stub）</option>
              <option value="inline">inline（内联至 guide.md）</option>
              <option value="stub">stub（强制 Tier 0-Stub 静默原生副本）</option>
            </select>
          </div>
          <div class="form-field">
            <label for="picker-usewhen-input">触发条件 <span class="mono-micro">use_when</span>（可选）</label>
            <input type="text" id="picker-usewhen-input" class="input-field" placeholder="可选：何时使用该技能">
          </div>
        </div>
        <div id="picker-skill-list" style="max-height:340px; overflow-y:auto;"></div>
      </div>
    `,
    footerHtml: '<button class="btn btn-secondary" data-modal-close type="button">完成</button>',
    onOpen: () => {
      const searchInput = document.getElementById('picker-search-input');
      const listEl = document.getElementById('picker-skill-list');

      const renderPickerList = () => {
        const q = searchInput.value.trim().toLowerCase();
        const items = available.filter(
          (s) =>
            !existingIds.has(s.id) &&
            (!q || `${s.id} ${s.name} ${s.description}`.toLowerCase().includes(q)),
        );
        if (items.length === 0) {
          listEl.innerHTML = '<div class="empty-inline">无匹配技能</div>';
          return;
        }
        listEl.innerHTML = items
          .map((s) => {
            const autoHint = s.isPure
              ? '<span class="badge badge-green">auto → Inline</span>'
              : '<span class="badge badge-yellow">auto → Tier 0-Stub</span>';
            return `
              <div class="scan-item-row">
                <div style="min-width:0; flex:1;">
                  <div class="inline-actions" style="margin-bottom:4px;">
                    <strong class="mono">${escapeHtml(s.id)}</strong>
                    ${renderCapabilityBadges(s)}
                    ${autoHint}
                  </div>
                  <div class="muted-text" style="font-size:12px;">${escapeHtml(s.description || '暂无描述')}</div>
                </div>
                <button class="btn btn-primary btn-sm" data-pick-add="${escapeAttr(s.id)}" type="button">添加</button>
              </div>
            `;
          })
          .join('');

        listEl.querySelectorAll('[data-pick-add]').forEach((btn) => {
          btn.addEventListener('click', async () => {
            const skillId = btn.getAttribute('data-pick-add');
            const mount = document.getElementById('picker-mount-select').value;
            const useWhen = document.getElementById('picker-usewhen-input').value.trim();
            btn.disabled = true;
            btn.textContent = '添加中…';
            try {
              const payload = { skill_id: skillId, mount };
              if (useWhen) payload.use_when = useWhen;
              const env = await api(`/api/scenes/${encodeURIComponent(sceneId)}/skills`, {
                method: 'POST',
                body: payload,
              });
              existingIds.add(skillId);
              showToast(`已添加 ${skillId} 至 scene-${sceneId}`, '', 'ok');
              surfaceEnvelopeWarnings(env);
              renderPickerList();
              await loadConfig();
              await fetchLibraryData();
              renderScenesView();
              await loadScenePreview(sceneId);
            } catch (err) {
              btn.disabled = false;
              btn.textContent = '重试';
              handleApiError(err, '添加成员失败');
            }
          });
        });
      };

      searchInput.addEventListener('input', renderPickerList);
      renderPickerList();
    },
  });
}

// ============================================================================
// VIEW 4: DEPLOY, CLEAN & SNAPSHOT UNDO
// ============================================================================

async function loadDeployView() {
  await Promise.all([loadConfig(), loadSnapshots()]);
  renderDeployControls();
}

function renderDeployControls() {
  const tools =
    Array.isArray(state.config?.available_tools) && state.config.available_tools.length > 0
      ? state.config.available_tools
      : TOP5_TOOLS;

  const listEl = document.getElementById('deploy-targets-list');
  listEl.innerHTML = tools
    .map((t) => {
      const checked = state.deployTargets.has(t.key);
      const pathHint =
        state.deployScope === 'global'
          ? t.global_rel_dir || ''
          : `${t.project_native_rel_dir || ''}${t.supports_shared_agents_dir ? ' (共享 .agents)' : ''}`;
      return `
        <label class="target-chip ${checked ? 'is-checked' : ''}">
          <input type="checkbox" data-deploy-target="${escapeAttr(t.key)}" ${checked ? 'checked' : ''}>
          <div>
            <div class="target-chip-title">${escapeHtml(t.display_name || t.key)}</div>
            <div class="target-chip-path">${escapeHtml(pathHint)}</div>
          </div>
        </label>
      `;
    })
    .join('');

  listEl.querySelectorAll('[data-deploy-target]').forEach((input) => {
    input.addEventListener('change', () => {
      const key = input.getAttribute('data-deploy-target');
      if (input.checked) state.deployTargets.add(key);
      else state.deployTargets.delete(key);
      input.closest('.target-chip')?.classList.toggle('is-checked', input.checked);
      resetTakeoverConfirmation();
    });
  });

  syncTakeoverUi();

  // Project strategy panel
  const hasProject = Boolean(state.config?.has_project);
  const proj = state.config?.project;
  const noteEl = document.getElementById('strategy-status-note');
  const gitSel = document.getElementById('strategy-git-select');
  const agentsSel = document.getElementById('strategy-agents-select');
  const saveBtn = document.getElementById('btn-save-strategy');

  if (hasProject && proj) {
    noteEl.textContent = `项目：${proj.project || state.config.project_root || ''}`;
    gitSel.value = proj.git_strategy || 'local-exclude';
    agentsSel.value = proj.agents_md || 'off';
    gitSel.disabled = false;
    agentsSel.disabled = false;
    saveBtn.disabled = false;
  } else {
    noteEl.textContent = '当前目录未检测到 .skillscene.yaml（仅全局模式）';
    gitSel.disabled = true;
    agentsSel.disabled = true;
    saveBtn.disabled = true;
  }
}

async function saveProjectStrategy() {
  const gitStrategy = document.getElementById('strategy-git-select').value;
  const agentsMd = document.getElementById('strategy-agents-select').value;
  const btn = document.getElementById('btn-save-strategy');
  btn.disabled = true;
  try {
    const env = await api('/api/project/strategy', {
      method: 'POST',
      body: { git_strategy: gitStrategy, agents_md: agentsMd },
    });
    showToast('已更新项目策略', `git_strategy=${gitStrategy}, agents_md=${agentsMd}`, 'ok');
    surfaceEnvelopeWarnings(env);
    await loadConfig();
    renderDeployControls();
  } catch (err) {
    handleApiError(err, '保存项目策略失败');
  } finally {
    btn.disabled = false;
  }
}

function currentTakeoverKey() {
  return `${state.deployScope}|${Array.from(state.deployTargets).sort().join(',')}`;
}

function resetTakeoverConfirmation() {
  state.deploy.takeoverPreviewKey = null;
  state.deploy.takeoverPreviewCount = 0;
  state.deploy.takeoverConfirmed = false;
  syncTakeoverUi();
}

function syncTakeoverUi() {
  const box = document.getElementById('deploy-takeover-box');
  const flag = document.getElementById('flag-takeover');
  const confirmBar = document.getElementById('takeover-confirm-bar');
  const confirmChk = document.getElementById('flag-takeover-confirm');
  const confirmLabel = document.getElementById('takeover-confirm-label');
  const applyBtn = document.getElementById('btn-compile-apply');

  if (flag) flag.checked = Boolean(state.deploy.takeover);
  if (box) box.classList.toggle('is-enabled', Boolean(state.deploy.takeover));

  const hasPendingTakeover =
    state.deploy.takeover &&
    state.deploy.takeoverPreviewKey === currentTakeoverKey() &&
    state.deploy.takeoverPreviewCount > 0;

  if (confirmBar && confirmChk && confirmLabel) {
    if (hasPendingTakeover) {
      confirmBar.classList.remove('is-hidden');
      confirmChk.checked = Boolean(state.deploy.takeoverConfirmed);
      confirmLabel.textContent = `我已核对下方 Takeover 待清理清单（共 ${state.deploy.takeoverPreviewCount} 项旧软链/未托管目录，真实目录将先备份至 kept-copies），确认执行接管部署`;
    } else {
      confirmBar.classList.add('is-hidden');
      confirmChk.checked = false;
    }
  }

  if (applyBtn) {
    applyBtn.textContent = state.deploy.takeover
      ? '2. 确认执行完全接管编译'
      : '2. 确认执行编译部署';
  }
}

async function runDeployOp(kind, dryRun, opts = {}) {
  const targets = Array.from(state.deployTargets);
  if (targets.length === 0) {
    showToast('请至少勾选一个目标 AI 工具', '', 'warn');
    return;
  }

  const shared = document.getElementById('flag-shared').checked;
  const force = document.getElementById('flag-force').checked;
  const allowDowngrade = document.getElementById('flag-downgrade').checked;
  const takeover = Boolean(state.deploy.takeover);

  // Takeover safety gate before non-dry-run compile: require preview + explicit user confirmation
  if (kind === 'compile' && !dryRun && takeover && !opts.bypassTakeoverGate) {
    const key = currentTakeoverKey();
    if (state.deploy.takeoverPreviewKey !== key) {
      openModal({
        eyebrow: 'TAKEOVER PREVIEW REQUIRED',
        title: '完全接管模式需先执行 Dry-Run 预览',
        bodyHtml: `
          <div class="notice-box notice-box--warn">
            开启 <code class="inline-code">--takeover</code> 将清理所选应用目录与全局 <code class="inline-code">~/.agents/skills/</code> 中不属于 SkillScene 的旧软链和未托管目录（自动备份真实目录至 <code class="inline-code">kept-copies/</code> 并跳过 <code class="inline-code">.system</code>）。请先预览具体清理清单后再确认执行。
          </div>
        `,
        footerHtml: `
          <button class="btn btn-secondary" data-modal-close type="button">取消</button>
          <button class="btn btn-primary" id="btn-modal-run-takeover-preview" type="button">立即执行 Takeover Dry-Run 预览</button>
        `,
        onOpen: () => {
          document
            .getElementById('btn-modal-run-takeover-preview')
            ?.addEventListener('click', () => {
              closeModal();
              runDeployOp('compile', true);
            });
        },
      });
      return;
    }

    if (state.deploy.takeoverPreviewCount > 0 && !state.deploy.takeoverConfirmed) {
      showToast(
        '请先勾选 Takeover 清理确认框',
        `本次接管将清理 ${state.deploy.takeoverPreviewCount} 项非 SkillScene 条目，核对清单并勾选确认后再执行。`,
        'warn',
        5500,
      );
      document.getElementById('flag-takeover-confirm')?.focus();
      return;
    }
  }

  state.deployLastOp = { kind, dry_run: dryRun };
  const guardrailBox = document.getElementById('deploy-guardrail-box');
  guardrailBox.classList.add('is-hidden');
  guardrailBox.innerHTML = '';

  const diffBody = document.getElementById('deploy-diff-body');
  diffBody.innerHTML = `<div class="empty-inline">正在执行 ${kind === 'compile' ? '编译' : '清理'}${dryRun ? ' Dry-Run 预览' : '写入'}…</div>`;

  const endpoint = kind === 'compile' ? '/api/compile' : '/api/clean';
  const payload = {
    scope: state.deployScope,
    targets,
    dry_run: dryRun,
    force,
    shared,
  };
  if (kind === 'compile') {
    payload.allow_downgrade = allowDowngrade;
    payload.takeover = takeover;
  }

  try {
    const env = await api(endpoint, {
      method: 'POST',
      body: payload,
      allowErrorEnvelope: true,
    });

    if (!env.ok) {
      renderDeployGuardrail(env, kind, dryRun);
      diffBody.innerHTML =
        '<div class="empty-inline">本次操作已被安全门禁拦截，请查看上方确认面板。</div>';
      return;
    }

    const report = env.data || {};
    state.deployLastResult = { kind, dry_run: dryRun, report, env };

    if (kind === 'compile' && takeover) {
      const takeoverCount = Array.isArray(report.takeover_removed)
        ? report.takeover_removed.length
        : 0;
      if (dryRun) {
        state.deploy.takeoverPreviewKey = currentTakeoverKey();
        state.deploy.takeoverPreviewCount = takeoverCount;
        state.deploy.takeoverConfirmed = false;
      } else {
        state.deploy.takeoverPreviewKey = null;
        state.deploy.takeoverPreviewCount = 0;
        state.deploy.takeoverConfirmed = false;
      }
      syncTakeoverUi();
    }

    renderDeployDiff(state.deployLastResult);
    surfaceEnvelopeWarnings(env);

    if (!dryRun) {
      showToast(
        kind === 'compile'
          ? takeover
            ? '完全接管编译部署已完成'
            : '编译部署已完成'
          : '宿主目录清理已完成',
        report.snapshot_id ? `已自动记录快照：${report.snapshot_id}` : '',
        'ok',
      );
      await loadSnapshots();
      if (state.overview) loadOverview();
    } else {
      showToast('Dry-Run 预览已更新', '确认下方清单无误后点击“确认执行”。', 'ok');
    }
  } catch (err) {
    handleApiError(err, '执行失败');
    diffBody.innerHTML = `<div class="notice-box notice-box--err">${escapeHtml(err.message)}</div>`;
  }
}

function renderDeployGuardrail(env, kind, dryRun) {
  const box = document.getElementById('deploy-guardrail-box');
  const first = env.errors[0] || { code: 'E_INTERNAL', message: '操作被拦截' };
  const code = first.code || 'E_INTERNAL';
  const details = first.details || {};

  let extraHtml = '';
  let checkboxId = '';
  let checkboxLabel = '';
  let flagToSync = null;
  let dangerClass = '';

  if (code === 'E_SHARED_DIR_IMPACT') {
    const sharedDir = details.shared_dir || '.agents/skills';
    const affected = Array.isArray(details.affected_tools) ? details.affected_tools : [];
    extraHtml = `
      <div class="mono-micro" style="margin-top:6px;">
        受影响共享目录：<strong>${escapeHtml(sharedDir)}</strong>
      </div>
      <div class="pill-group" style="margin-top:8px;">
        ${affected.map((t) => `<span class="badge badge-yellow mono">${escapeHtml(t)}</span>`).join('')}
      </div>
    `;
    checkboxId = 'guardrail-confirm-shared';
    checkboxLabel = '我已确认此操作会同时影响上述共享目录工具，启用 --shared 后重试';
    flagToSync = 'flag-shared';
  } else if (code === 'E_TARGET_CONFLICT') {
    dangerClass = 'guardrail-card--danger';
    checkboxId = 'guardrail-confirm-force';
    checkboxLabel = '确认覆盖冲突目标（原目录将自动备份至 ~/.skillscene/kept-copies/），启用 --force 后重试';
    flagToSync = 'flag-force';
  } else if (code === 'E_CAPABILITY_VIOLATION') {
    dangerClass = 'guardrail-card--danger';
    const caps = Array.isArray(details.blocking_capabilities) ? details.blocking_capabilities : [];
    extraHtml = caps.length
      ? `<div class="pill-group" style="margin-top:8px;">${caps.map((c) => `<span class="badge badge-red mono">${escapeHtml(c)}</span>`).join('')}</div>`
      : '';
    checkboxId = 'guardrail-confirm-downgrade';
    checkboxLabel = '显式允许剥离原生能力并降级内联（不推荐，更建议在场景中改为 Tier 0-Stub），启用 --allow-downgrade 重试';
    flagToSync = 'flag-downgrade';
  } else {
    dangerClass = 'guardrail-card--danger';
  }

  box.innerHTML = `
    <div class="guardrail-card ${dangerClass}">
      <div class="guardrail-title">
        <span class="badge ${dangerClass ? 'badge-red' : 'badge-yellow'} mono">${escapeHtml(code)}</span>
        <span>安全门禁拦截 — 需要人工显式确认</span>
      </div>
      <div class="guardrail-msg">${escapeHtml(first.message || '')}</div>
      ${first.hint ? `<div class="mono-micro">建议：${escapeHtml(first.hint)}</div>` : ''}
      ${extraHtml}
      ${
        checkboxId
          ? `
          <div class="guardrail-confirm">
            <label class="checkbox-inline">
              <input type="checkbox" id="${checkboxId}">
              <span>${escapeHtml(checkboxLabel)}</span>
            </label>
            <button class="btn btn-primary btn-sm" id="btn-guardrail-retry" disabled type="button">
              确认并重新执行${dryRun ? ' Dry-Run' : ''}
            </button>
          </div>
        `
          : ''
      }
    </div>
  `;
  box.classList.remove('is-hidden');

  if (checkboxId && flagToSync) {
    const chk = document.getElementById(checkboxId);
    const retryBtn = document.getElementById('btn-guardrail-retry');
    chk.addEventListener('change', () => {
      retryBtn.disabled = !chk.checked;
    });
    retryBtn.addEventListener('click', () => {
      document.getElementById(flagToSync).checked = true;
      runDeployOp(kind, dryRun, { bypassTakeoverGate: true });
    });
  }
}

function renderDeployDiff({ kind, dry_run, report, env }) {
  const subtitle = document.getElementById('deploy-diff-subtitle');
  const badgesEl = document.getElementById('deploy-diff-badges');
  const bodyEl = document.getElementById('deploy-diff-body');

  const actions = Array.isArray(report.actions) ? report.actions : [];
  const removed = Array.isArray(report.removed) ? report.removed : [];
  const takeoverRemoved = Array.isArray(report.takeover_removed) ? report.takeover_removed : [];
  const retained = Array.isArray(report.retained_shared) ? report.retained_shared : [];
  const warnings = [...(env?.warnings || []), ...(report.warnings || [])];
  const keptCopies = Array.isArray(report.kept_copies) ? report.kept_copies : [];
  const agentsChanges = Array.isArray(report.agents_md_changes) ? report.agents_md_changes : [];

  subtitle.textContent = `${kind === 'compile' ? '编译部署' : '目录清理'} · ${
    dry_run ? 'Dry-Run 预览（尚未写入磁盘）' : '已写入宿主目录'
  } · 作用域 ${report.scope || state.deployScope}`;

  const badges = [];
  badges.push(
    dry_run
      ? '<span class="badge badge-yellow">DRY-RUN 预览</span>'
      : '<span class="badge badge-green">已应用 APPLIED</span>',
  );
  if (takeoverRemoved.length > 0) {
    badges.push(`<span class="badge badge-yellow">TAKEOVER 清理 ${takeoverRemoved.length} 项</span>`);
  }
  if (report.snapshot_id) {
    badges.push(`<span class="badge badge-neutral mono">${escapeHtml(report.snapshot_id)}</span>`);
  }
  if (report.lockfile_updated) {
    badges.push('<span class="badge badge-blue">skillscene.lock 已更新</span>');
  }
  badgesEl.innerHTML = badges.join('');

  let html = '';

  if (warnings.length > 0) {
    html += warnings
      .map((w) => `<div class="notice-box notice-box--warn">${escapeHtml(w)}</div>`)
      .join('');
  }

  // Group actions by tier
  const tier0Actions = actions.filter((a) => String(a.tier).toLowerCase() === 'tier0');
  const stubActions = actions.filter((a) => {
    const t = String(a.tier).toLowerCase();
    return t === 'tier0_stub' || t === 'tier0-stub' || t === 'stub';
  });
  const tier1Actions = actions.filter((a) => String(a.tier).toLowerCase() === 'tier1');
  const otherActions = actions.filter((a) => {
    const t = String(a.tier).toLowerCase();
    return !['tier0', 'tier0_stub', 'tier0-stub', 'stub', 'tier1'].includes(t);
  });

  const renderGroup = (title, badgeHtml, rows) => {
    if (rows.length === 0) return '';
    return `
      <div class="diff-group">
        <div class="diff-group-head">
          <div class="inline-actions">
            <strong>${escapeHtml(title)}</strong>
            ${badgeHtml}
          </div>
          <span class="mono-micro">${rows.length} 项</span>
        </div>
        <div>
          ${rows
            .map((r) => {
              const tools = Array.isArray(r.owner_tools) && r.owner_tools.length > 0
                ? r.owner_tools.join(', ')
                : r.primary_tool || '';
              return `
                <div class="diff-row">
                  <div>${renderActionBadge(r.action)}</div>
                  <div>
                    <div class="mono" style="font-weight:600; color:var(--ink-primary);">${escapeHtml(r.artifact_name)}</div>
                    <div class="mono-micro">${escapeHtml(tools)} · ${escapeHtml(r.sync_mode || '')}</div>
                  </div>
                  <div class="diff-path" title="${escapeAttr(r.target_path)}">${escapeHtml(r.target_path)}</div>
                  <div class="mono-micro" style="text-align:right;">${escapeHtml(shortSha(r.content_sha256))}</div>
                </div>
              `;
            })
            .join('')}
        </div>
      </div>
    `;
  };

  html += renderGroup('Tier 0 原生直挂', '<span class="badge badge-blue">Tier 0</span>', tier0Actions);
  html += renderGroup('Tier 0-Stub 静默原生', '<span class="badge badge-yellow">Tier 0-Stub</span>', stubActions);
  html += renderGroup('Tier 1 场景包', '<span class="badge badge-green">Tier 1</span>', tier1Actions);
  html += renderGroup('其他产物', '<span class="badge badge-neutral">Other</span>', otherActions);
  html += renderGroup('待移除 / 清理产物', '<span class="badge badge-red">Remove</span>', removed);

  if (takeoverRemoved.length > 0) {
    html += `
      <div class="diff-group">
        <div class="diff-group-head">
          <div class="inline-actions">
            <strong>${dry_run ? 'Takeover 接管计划清理条目（非 SkillScene 资产）' : 'Takeover 接管已清理条目'}</strong>
            <span class="badge badge-yellow">TAKEOVER</span>
          </div>
          <span class="mono-micro">${takeoverRemoved.length} 项</span>
        </div>
        <div>
          ${takeoverRemoved
            .map((item) => {
              const kindStr = String(item.kind || 'file').toLowerCase();
              const kindBadge =
                kindStr === 'symlink'
                  ? '<span class="badge badge-yellow mono">SYMLINK</span>'
                  : kindStr === 'directory'
                    ? '<span class="badge badge-red mono">DIRECTORY</span>'
                    : '<span class="badge badge-neutral mono">FILE</span>';
              const roleBadge =
                item.source_dir_role === 'additional_scan_dir'
                  ? '<span class="badge badge-blue">附加扫描目录</span>'
                  : '<span class="badge badge-neutral">主目录</span>';
              const targetLine = item.symlink_target
                ? `<div class="takeover-meta-line">原链接目标：${escapeHtml(item.symlink_target)}</div>`
                : '';
              const backupLine = item.backup_path
                ? `<div class="takeover-meta-line">已备份至：${escapeHtml(item.backup_path)}</div>`
                : dry_run && kindStr !== 'symlink'
                  ? '<div class="takeover-meta-line">执行前将自动完整备份至 ~/.skillscene/kept-copies/takeover-...</div>'
                  : '';

              return `
                <div class="takeover-diff-row">
                  <div>${kindBadge}</div>
                  <div>
                    <div class="mono" style="font-weight:600; color:var(--ink-primary);">${escapeHtml(item.entry_name)}</div>
                    <div style="margin-top:4px;">${roleBadge}</div>
                  </div>
                  <div class="takeover-detail-stack">
                    <div class="diff-path" title="${escapeAttr(item.path)}">${escapeHtml(item.path)}</div>
                    ${targetLine}
                    ${backupLine}
                  </div>
                </div>
              `;
            })
            .join('')}
        </div>
      </div>
    `;
  }

  html += renderGroup('共享目录引用计数保留', '<span class="badge badge-yellow">Retained</span>', retained);

  if (agentsChanges.length > 0) {
    html += `
      <div class="notice-box">
        <strong>AGENTS.md 托管块：</strong>
        ${agentsChanges
          .map(
            (c) =>
              `${escapeHtml(c.rel_path || c.file_path || c.path || 'AGENTS.md')} (${escapeHtml(c.status || c.action || 'updated')})`,
          )
          .join('；')}
      </div>
    `;
  }

  if (report.git_exclude) {
    html += `
      <div class="notice-box">
        <strong>.git/info/exclude 同步：</strong>
        ${escapeHtml(report.git_exclude.exclude_file || '')}（${report.git_exclude.entries?.length ?? 0} 条规则）
      </div>
    `;
  }

  if (keptCopies.length > 0) {
    html += `
      <div class="notice-box notice-box--ok">
        <strong>已安全备份原冲突目录 (${keptCopies.length})：</strong>
        ${keptCopies.map((k) => escapeHtml(k.backup_path)).join('；')}
      </div>
    `;
  }

  if (!html) {
    html = '<div class="empty-inline">目标宿主目录已完全同步，无文件需要变更。</div>';
  }

  bodyEl.innerHTML = html;
}

async function loadSnapshots() {
  const listEl = document.getElementById('snapshots-list');
  try {
    const env = await api('/api/snapshots');
    const items = Array.isArray(env.data)
      ? env.data
      : Array.isArray(env.data?.snapshots)
        ? env.data.snapshots
        : [];
    state.snapshots = items;

    if (items.length === 0) {
      listEl.innerHTML = '<div class="empty-inline">暂无历史快照。首次修改配置或编译时将自动生成。</div>';
      return;
    }

    listEl.innerHTML = items
      .map(
        (snap, idx) => `
        <div class="snapshot-row">
          <div>
            <div class="inline-actions">
              <span class="snapshot-id">${escapeHtml(snap.id)}</span>
              ${idx === 0 ? '<span class="badge badge-blue">最新</span>' : ''}
              <span class="badge badge-neutral">${escapeHtml(snap.scope || 'all')}</span>
              <span class="badge badge-neutral mono">${escapeHtml(snap.reason || 'snapshot')}</span>
            </div>
            <div class="snapshot-meta">
              <span>${escapeHtml(formatTime(snap.created_at))}</span>
              <span>· 部署记录 ${snap.deployment_count ?? 0} 条</span>
              <span>· 冲突备份 ${snap.kept_copy_count ?? 0} 份</span>
              ${snap.project_root ? `<span class="mono">· ${escapeHtml(snap.project_root)}</span>` : ''}
            </div>
          </div>
          <button class="btn btn-secondary btn-sm" data-undo-snap="${escapeAttr(snap.id)}" type="button">回滚此快照</button>
        </div>
      `,
      )
      .join('');

    listEl.querySelectorAll('[data-undo-snap]').forEach((btn) => {
      btn.addEventListener('click', () => {
        openUndoConfirmModal(btn.getAttribute('data-undo-snap'));
      });
    });
  } catch (err) {
    listEl.innerHTML = `<div class="notice-box notice-box--err">${escapeHtml(err.message)}</div>`;
  }
}

function openUndoConfirmModal(snapshotId = null) {
  const targetLabel = snapshotId || (state.snapshots[0]?.id ? `最新快照 (${state.snapshots[0].id})` : '最新可用快照');
  openModal({
    eyebrow: 'SNAPSHOT RESTORE',
    title: '确认回滚配置快照',
    bodyHtml: `
      <div class="form-stack">
        <div class="notice-box notice-box--warn">
          即将恢复快照 <strong class="mono">${escapeHtml(targetLabel)}</strong> 中的声明式配置文件（<code class="inline-code">scenes.yaml</code> / <code class="inline-code">.skillscene.yaml</code>）与部署元数据，并自动重新编译同步宿主目录。
        </div>
        <div id="undo-guardrail-box"></div>
        <div class="form-stack" style="gap:8px;">
          <label class="checkbox-inline">
            <input type="checkbox" id="undo-flag-shared">
            <span>允许回滚变更跨工具共享目录（如 <code class="inline-code">.agents/skills</code>，<code class="inline-code">--shared</code>）</span>
          </label>
          <label class="checkbox-inline">
            <input type="checkbox" id="undo-flag-force">
            <span>允许覆盖冲突目标并备份至 <code class="inline-code">kept-copies/</code>（<code class="inline-code">--force</code>）</span>
          </label>
        </div>
      </div>
    `,
    footerHtml: `
      <button class="btn btn-secondary" data-modal-close type="button">取消</button>
      <button class="btn btn-primary" id="btn-confirm-undo" type="button">确认回滚</button>
    `,
    onOpen: () => {
      const btn = document.getElementById('btn-confirm-undo');
      const guardrailEl = document.getElementById('undo-guardrail-box');
      const sharedChk = document.getElementById('undo-flag-shared');
      const forceChk = document.getElementById('undo-flag-force');

      btn?.addEventListener('click', async () => {
        btn.disabled = true;
        btn.textContent = '回滚中…';
        guardrailEl.innerHTML = '';

        try {
          const body = {
            shared: Boolean(sharedChk?.checked),
            force: Boolean(forceChk?.checked),
          };
          if (snapshotId) body.snapshot_id = snapshotId;

          const env = await api('/api/undo', {
            method: 'POST',
            body,
            allowErrorEnvelope: true,
          });

          if (!env.ok) {
            const first = env.errors[0] || { code: 'E_INTERNAL', message: '快照回滚失败' };
            const code = first.code || 'E_INTERNAL';
            const details = first.details || {};

            if (code === 'E_SHARED_DIR_IMPACT') {
              const affected = Array.isArray(details.affected_tools) ? details.affected_tools : [];
              guardrailEl.innerHTML = `
                <div class="guardrail-card">
                  <div class="guardrail-title">
                    <span class="badge badge-yellow mono">${escapeHtml(code)}</span>
                    <span>回滚重编译涉及共享目录：${escapeHtml(details.shared_dir || '.agents/skills')}</span>
                  </div>
                  <div class="guardrail-msg">${escapeHtml(first.message || '')}</div>
                  ${
                    affected.length
                      ? `<div class="pill-group" style="margin-top:6px;">${affected.map((t) => `<span class="badge badge-yellow mono">${escapeHtml(t)}</span>`).join('')}</div>`
                      : ''
                  }
                  <div class="mono-micro" style="margin-top:8px;">请勾选下方 <strong>--shared</strong> 后点击“确认回滚”原地重试。</div>
                </div>
              `;
              sharedChk?.focus();
            } else if (code === 'E_TARGET_CONFLICT') {
              guardrailEl.innerHTML = `
                <div class="guardrail-card guardrail-card--danger">
                  <div class="guardrail-title">
                    <span class="badge badge-red mono">${escapeHtml(code)}</span>
                    <span>回滚重编译检测到目标目录冲突</span>
                  </div>
                  <div class="guardrail-msg">${escapeHtml(first.message || '')}</div>
                  ${first.hint ? `<div class="mono-micro">${escapeHtml(first.hint)}</div>` : ''}
                  <div class="mono-micro" style="margin-top:8px;">请勾选下方 <strong>--force</strong>（自动备份原目录到 kept-copies）后重试。</div>
                </div>
              `;
              forceChk?.focus();
            } else {
              guardrailEl.innerHTML = `
                <div class="notice-box notice-box--err">
                  <strong>${escapeHtml(code)}</strong>：${escapeHtml(first.message || '回滚失败')}
                  ${first.hint ? `<div style="margin-top:4px;">建议：${escapeHtml(first.hint)}</div>` : ''}
                </div>
              `;
            }

            btn.disabled = false;
            btn.textContent = '确认回滚';
            return;
          }

          const res = env.data || {};
          closeModal();
          const detailMsg = res.compile_report
            ? '已恢复配置并完成宿主目录重新同步。'
            : res.needs_recompile
              ? '请点击 Dry-Run 预览并重新编译以同步宿主磁盘。'
              : '';
          showToast(
            `已回滚至快照 ${res.snapshot_id || targetLabel}`,
            detailMsg,
            'ok',
            6000,
          );
          surfaceEnvelopeWarnings(env);
          await Promise.all([loadConfig(), loadSnapshots(), fetchLibraryData()]);
          if (state.activeView === 'deploy') {
            renderDeployControls();
          } else if (state.activeView === 'scenes') {
            renderScenesView();
          } else if (state.activeView === 'overview') {
            loadOverview();
          }
        } catch (err) {
          btn.disabled = false;
          btn.textContent = '确认回滚';
          handleApiError(err, '快照回滚失败');
        }
      });
    },
  });
}

// ============================================================================
// VIEW 5: TIER 2 SEARCH PLAYGROUND
// ============================================================================

async function prepareSearchView() {
  if (!state.config) {
    await loadConfig();
  }
  const sceneSelect = document.getElementById('tier2-scene-filter');
  const currentVal = sceneSelect.value;
  const scenes = state.config?.global?.scenes || {};
  sceneSelect.innerHTML =
    '<option value="">全库检索（Tier 2 检索池 + 全库）</option>' +
    Object.keys(scenes)
      .map((sid) => `<option value="${escapeAttr(sid)}">仅限场景：scene-${escapeHtml(sid)}</option>`)
      .join('');
  sceneSelect.value = scenes[currentVal] ? currentVal : '';

  if (!state.searchHasRun) {
    runTier2Search();
  }
}

async function runTier2Search() {
  const q = document.getElementById('tier2-query-input').value.trim();
  const scene = document.getElementById('tier2-scene-filter').value;
  const limit = Number(document.getElementById('tier2-limit-select').value) || 10;

  state.searchQuery = q;
  state.searchScene = scene;
  state.searchLimit = limit;
  state.searchHasRun = true;

  const metaEl = document.getElementById('search-hits-meta');
  const listEl = document.getElementById('search-hits-list');
  metaEl.textContent = '检索中…';

  const params = new URLSearchParams();
  params.set('q', q);
  if (scene) params.set('scene', scene);
  params.set('limit', String(limit));

  try {
    const env = await api(`/api/search?${params.toString()}`);
    const hits = Array.isArray(env.data)
      ? env.data
      : Array.isArray(env.data?.hits)
        ? env.data.hits
        : [];
    state.searchHits = hits;

    metaEl.textContent = `命中 ${hits.length} 条`;

    if (hits.length === 0) {
      listEl.innerHTML = `
        <div class="empty-inline">
          未命中与 “${escapeHtml(q || '空查询')}” 相关的技能。请尝试其他中英文关键词或清除场景限定。
        </div>
      `;
      return;
    }

    listEl.innerHTML = hits
      .map((hit) => {
        const selectedClass = hit.id === state.selectedHitId ? 'is-selected' : '';
        const sourceBadge =
          hit.match_source === 'fts5'
            ? '<span class="badge badge-blue">FTS5 BM25</span>'
            : hit.match_source === 'like'
              ? '<span class="badge badge-yellow">中文 / 子串召回</span>'
              : '<span class="badge badge-neutral">浏览</span>';
        const scoreText = typeof hit.score === 'number' && hit.score > 0 ? hit.score.toFixed(2) : '—';

        return `
          <button class="hit-card ${selectedClass}" data-hit-id="${escapeAttr(hit.id)}" type="button">
            <div class="hit-top">
              <span class="hit-title">${escapeHtml(hit.name || hit.id)}</span>
              <span class="mono-micro">score ${escapeHtml(scoreText)}</span>
            </div>
            <div class="mono-micro" style="margin-top:2px;">${escapeHtml(hit.id)}</div>
            <p class="hit-summary">${escapeHtml(hit.summary || '暂无摘要')}</p>
            <div class="pill-group">
              ${sourceBadge}
              ${renderCapabilityBadges(hit)}
              ${(hit.scenes || []).map((s) => `<span class="badge badge-green">scene-${escapeHtml(s)}</span>`).join('')}
            </div>
          </button>
        `;
      })
      .join('');

    listEl.querySelectorAll('[data-hit-id]').forEach((card) => {
      card.addEventListener('click', () => {
        const id = card.getAttribute('data-hit-id');
        if (id) loadTier2Skill(id);
      });
    });
  } catch (err) {
    metaEl.textContent = '检索失败';
    listEl.innerHTML = `<div class="notice-box notice-box--err">${escapeHtml(err.message)}</div>`;
  }
}

async function loadTier2Skill(skillId) {
  state.selectedHitId = skillId;
  state.activeResourcePath = null;
  state.loadedResource = null;

  document.querySelectorAll('[data-hit-id]').forEach((el) => {
    el.classList.toggle('is-selected', el.getAttribute('data-hit-id') === skillId);
  });

  const emptyEl = document.getElementById('search-inspector-empty');
  const contentEl = document.getElementById('search-inspector-content');
  emptyEl.classList.add('is-hidden');
  contentEl.classList.remove('is-hidden');
  contentEl.innerHTML = '<div class="empty-inline">正在执行按需 load…</div>';

  try {
    const env = await api(`/api/load/${encodeURIComponent(skillId)}`);
    const loaded = env.data || {};
    state.loadedSkill = loaded;
    renderLoadedSkillInspector();
  } catch (err) {
    contentEl.innerHTML = `<div class="notice-box notice-box--err">${escapeHtml(err.message)}</div>`;
  }
}

function renderLoadedSkillInspector() {
  const contentEl = document.getElementById('search-inspector-content');
  const sk = state.loadedSkill;
  if (!sk) return;

  const resources = Array.isArray(sk.resources) ? sk.resources : [];
  const viewingResource = Boolean(state.activeResourcePath && state.loadedResource);

  const displayedFilename = viewingResource
    ? state.loadedResource.resource_path || state.activeResourcePath
    : `${sk.id}/SKILL.md (Tier 2 load 指令)`;
  const displayedText = viewingResource
    ? state.loadedResource.content || ''
    : sk.instructions || sk.body || '';
  const displayedSize = viewingResource
    ? state.loadedResource.size_bytes ?? utf8Bytes(displayedText)
    : utf8Bytes(displayedText);

  contentEl.innerHTML = `
    <div class="card-header-row" style="margin-bottom:10px;">
      <div>
        <div class="eyebrow">TIER 2 LOAD RESULT</div>
        <h2 class="drawer-title" style="font-size:21px;">${escapeHtml(sk.name || sk.id)}</h2>
        <div class="pill-group" style="margin-top:6px;">
          <span class="mono-micro">${escapeHtml(sk.id)}</span>
          ${renderCapabilityBadges(sk)}
        </div>
      </div>
      <div class="inline-actions">
        <button class="btn btn-secondary btn-sm" id="btn-copy-load-cmd" type="button">复制 CLI 命令</button>
        <button class="btn btn-secondary btn-sm" id="btn-promote-from-search" type="button">提至 Tier 0</button>
      </div>
    </div>

    <div class="skill-root-box">
      <div style="min-width:0;">
        <div class="mono-micro">SKILL_ROOT</div>
        <div class="skill-root-val" title="${escapeAttr(sk.skill_root || '')}">${escapeHtml(sk.skill_root || '—')}</div>
      </div>
      <button class="btn btn-secondary btn-xs" id="btn-copy-skill-root" type="button">复制路径</button>
    </div>

    <div>
      <div class="control-label">附带资源文件 (${resources.length}) — 点击按需安全读取</div>
      <div class="resource-chip-list">
        <button class="resource-chip ${!viewingResource ? 'is-active' : ''}" data-search-res="" type="button">完整 load 指令</button>
        ${
          resources.length > 0
            ? resources
                .map(
                  (r) =>
                    `<button class="resource-chip ${state.activeResourcePath === r ? 'is-active' : ''}" data-search-res="${escapeAttr(r)}" type="button">${escapeHtml(r)}</button>`,
                )
                .join('')
            : '<span class="muted-text" style="font-size:12px;">该技能无额外附带资源</span>'
        }
      </div>
    </div>

    ${
      viewingResource && state.loadedResource.canonical_path
        ? `<div class="mono-micro" style="margin-bottom:8px;">Canonical Path: ${escapeHtml(state.loadedResource.canonical_path)}</div>`
        : ''
    }

    <div class="faux-window">
      <div class="faux-window-bar">
        <span class="faux-dots" aria-hidden="true"><i></i><i></i><i></i></span>
        <span class="mono-micro">${escapeHtml(displayedFilename)}</span>
        <span class="mono-micro">${escapeHtml(formatBytes(displayedSize))}</span>
      </div>
      <pre class="code-viewer" id="search-inspector-code"></pre>
    </div>
  `;

  document.getElementById('search-inspector-code').textContent = displayedText;

  document.getElementById('btn-copy-skill-root')?.addEventListener('click', () => {
    copyToClipboard(sk.skill_root || '', '已复制 SKILL_ROOT 绝对路径');
  });

  document.getElementById('btn-copy-load-cmd')?.addEventListener('click', () => {
    const cmd = viewingResource
      ? `skillscene load ${sk.id} --resource ${state.activeResourcePath}`
      : `skillscene load ${sk.id}`;
    copyToClipboard(cmd, '已复制 CLI 命令');
  });

  document.getElementById('btn-promote-from-search')?.addEventListener('click', () => {
    promoteSkillToTier0(sk.id, 'global');
  });

  contentEl.querySelectorAll('[data-search-res]').forEach((chip) => {
    chip.addEventListener('click', async () => {
      const resPath = chip.getAttribute('data-search-res');
      if (!resPath) {
        state.activeResourcePath = null;
        state.loadedResource = null;
        renderLoadedSkillInspector();
        return;
      }
      await loadTier2Resource(sk.id, resPath);
    });
  });
}

async function loadTier2Resource(skillId, resourcePath) {
  const codeEl = document.getElementById('search-inspector-code');
  if (codeEl) codeEl.textContent = `正在安全读取 ${resourcePath} …`;

  try {
    const env = await api(
      `/api/load/${encodeURIComponent(skillId)}?resource=${encodeURIComponent(resourcePath)}`,
    );
    state.activeResourcePath = resourcePath;
    state.loadedResource = env.data || {};
    renderLoadedSkillInspector();
  } catch (err) {
    handleApiError(err, `读取资源 ${resourcePath} 失败`);
    if (codeEl) codeEl.textContent = `读取失败：${err.message}`;
  }
}

// ============================================================================
// Event Binding & Bootstrap
// ============================================================================

function bindEvents() {
  // Sidebar nav
  document.querySelectorAll('.nav-item').forEach((btn) => {
    btn.addEventListener('click', () => switchView(btn.dataset.view));
  });

  // Sidebar quick actions
  document.getElementById('btn-quick-preview')?.addEventListener('click', () => {
    switchView('deploy', { autoDryRun: true });
  });

  document.getElementById('btn-quick-undo')?.addEventListener('click', async () => {
    await loadSnapshots();
    openUndoConfirmModal(null);
  });

  // Overview scope tabs & refresh
  document.querySelectorAll('#overview-scope-tabs .seg-btn').forEach((btn) => {
    btn.addEventListener('click', () => {
      document
        .querySelectorAll('#overview-scope-tabs .seg-btn')
        .forEach((b) => b.classList.remove('is-active'));
      btn.classList.add('is-active');
      state.overviewScope = btn.dataset.scope || 'all';
      loadOverview();
    });
  });
  document.getElementById('btn-refresh-overview')?.addEventListener('click', loadOverview);

  // Library filters & actions
  document.getElementById('lib-search-input')?.addEventListener('input', (e) => {
    state.libSearch = e.target.value;
    renderLibrary();
  });

  document.querySelectorAll('#lib-tier-filter .seg-btn').forEach((btn) => {
    btn.addEventListener('click', () => {
      document
        .querySelectorAll('#lib-tier-filter .seg-btn')
        .forEach((b) => b.classList.remove('is-active'));
      btn.classList.add('is-active');
      state.libTierFilter = btn.dataset.tier || 'all';
      renderLibrary();
    });
  });

  document.getElementById('lib-cap-filter')?.addEventListener('change', (e) => {
    state.libCapFilter = e.target.value;
    renderLibrary();
  });

  document.getElementById('btn-refresh-library')?.addEventListener('click', loadLibrary);
  document.getElementById('btn-open-scan')?.addEventListener('click', openScanModal);
  document.getElementById('btn-open-add')?.addEventListener('click', openAddSkillModal);

  // Scenes actions & live description counter
  document.getElementById('btn-open-create-scene')?.addEventListener('click', openCreateSceneModal);
  document.getElementById('btn-save-scene')?.addEventListener('click', saveCurrentSceneMeta);
  document.getElementById('btn-delete-scene')?.addEventListener('click', () => {
    if (state.selectedSceneId) openDeleteSceneModal(state.selectedSceneId);
  });
  document.getElementById('btn-open-add-member')?.addEventListener('click', () => {
    if (state.selectedSceneId) openAddMemberToSceneModal(state.selectedSceneId);
  });
  document.getElementById('btn-refresh-preview')?.addEventListener('click', () => {
    if (state.selectedSceneId) loadScenePreview(state.selectedSceneId);
  });
  document.getElementById('btn-copy-preview')?.addEventListener('click', () => {
    const text = document.getElementById('scene-preview-code')?.textContent || '';
    copyToClipboard(text, '已复制编译预览 SKILL.md');
  });

  document.getElementById('scene-desc-input')?.addEventListener('input', (e) => {
    updateDescByteMeter(e.target.value, {
      counter: document.getElementById('scene-desc-counter'),
      dot: document.getElementById('scene-desc-dot'),
      fill: document.getElementById('scene-desc-gauge-fill'),
    });
  });

  // Deploy view controls
  document.querySelectorAll('#deploy-scope-tabs .seg-btn').forEach((btn) => {
    btn.addEventListener('click', () => {
      document
        .querySelectorAll('#deploy-scope-tabs .seg-btn')
        .forEach((b) => b.classList.remove('is-active'));
      btn.classList.add('is-active');
      state.deployScope = btn.dataset.scope || 'all';
      resetTakeoverConfirmation();
      renderDeployControls();
    });
  });

  document.getElementById('btn-toggle-all-targets')?.addEventListener('click', () => {
    if (state.deployTargets.size < TOP5_TOOLS.length) {
      state.deployTargets = new Set(TOP5_TOOLS.map((t) => t.key));
    } else {
      state.deployTargets = new Set(['claude-code', 'codex', 'antigravity']);
    }
    resetTakeoverConfirmation();
    renderDeployControls();
  });

  document.getElementById('flag-takeover')?.addEventListener('change', (e) => {
    state.deploy.takeover = Boolean(e.target.checked);
    resetTakeoverConfirmation();
  });

  document.getElementById('flag-takeover-confirm')?.addEventListener('change', (e) => {
    state.deploy.takeoverConfirmed = Boolean(e.target.checked);
  });

  document.getElementById('btn-save-strategy')?.addEventListener('click', saveProjectStrategy);
  document.getElementById('btn-compile-dryrun')?.addEventListener('click', () => runDeployOp('compile', true));
  document.getElementById('btn-compile-apply')?.addEventListener('click', () => runDeployOp('compile', false));
  document.getElementById('btn-clean-dryrun')?.addEventListener('click', () => runDeployOp('clean', true));
  document.getElementById('btn-clean-apply')?.addEventListener('click', () => runDeployOp('clean', false));
  document.getElementById('btn-refresh-snapshots')?.addEventListener('click', loadSnapshots);
  document.getElementById('btn-undo-latest')?.addEventListener('click', () => openUndoConfirmModal(null));

  // Search playground
  document.getElementById('search-form')?.addEventListener('submit', (e) => {
    e.preventDefault();
    window.clearTimeout(state.searchDebounceTimer);
    runTier2Search();
  });

  document.getElementById('tier2-query-input')?.addEventListener('input', () => {
    window.clearTimeout(state.searchDebounceTimer);
    state.searchDebounceTimer = window.setTimeout(runTier2Search, 240);
  });
  document.getElementById('tier2-scene-filter')?.addEventListener('change', runTier2Search);
  document.getElementById('tier2-limit-select')?.addEventListener('change', runTier2Search);

  // Modal & Drawer close handlers
  document.getElementById('btn-close-drawer')?.addEventListener('click', closeDrawer);
  document.getElementById('drawer-backdrop')?.addEventListener('click', closeDrawer);
  document.getElementById('btn-close-modal')?.addEventListener('click', closeModal);
  document.getElementById('modal-backdrop')?.addEventListener('click', (e) => {
    if (e.target.id === 'modal-backdrop' || e.target.closest('[data-modal-close]')) {
      closeModal();
    }
  });

  // Global keyboard shortcuts (1-5 views, / search, Escape close overlays)
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      closeModal();
      closeDrawer();
      return;
    }

    const tag = (document.activeElement?.tagName || '').toLowerCase();
    const editing = tag === 'input' || tag === 'textarea' || tag === 'select';
    if (editing || e.metaKey || e.ctrlKey || e.altKey) return;

    if (e.key === '1') switchView('overview');
    else if (e.key === '2') switchView('library');
    else if (e.key === '3') switchView('scenes');
    else if (e.key === '4') switchView('deploy');
    else if (e.key === '5') switchView('search');
    else if (e.key === '/') {
      e.preventDefault();
      if (state.activeView === 'library') {
        document.getElementById('lib-search-input')?.focus();
      } else if (state.activeView === 'search') {
        document.getElementById('tier2-query-input')?.focus();
      } else {
        switchView('search');
        window.setTimeout(() => document.getElementById('tier2-query-input')?.focus(), 50);
      }
    }
  });
}

async function init() {
  bindEvents();
  await Promise.allSettled([loadConfig(), loadOverview()]);
}

if (document.readyState === 'loading') {
  document.addEventListener('DOMContentLoaded', init);
} else {
  init();
}
