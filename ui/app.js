'use strict';

// ============================================================================
// Constants & Static Metadata
// ============================================================================

const CSRF_TOKEN =
  document.querySelector('meta[name="skillscene-token"]')?.getAttribute('content') || '';

const AUTO_SYNC_STORAGE_KEY = 'skillscene.autoSync';

const TOP5_TOOLS = [
  {
    key: 'claude-code',
    display_name: 'Claude Code',
    global_rel_dir: '~/.claude/skills',
    project_native_rel_dir: '.claude/skills',
    supports_shared_agents_dir: false,
  },
  {
    key: 'codex',
    display_name: 'Codex CLI',
    global_rel_dir: '~/.codex/skills',
    project_native_rel_dir: '.agents/skills',
    supports_shared_agents_dir: true,
  },
  {
    key: 'antigravity',
    display_name: 'Antigravity',
    global_rel_dir: '~/.gemini/config/skills',
    project_native_rel_dir: '.agents/skills',
    supports_shared_agents_dir: true,
  },
  {
    key: 'grok-build',
    display_name: 'Cursor / Grok Build',
    global_rel_dir: '~/.cursor/skills',
    project_native_rel_dir: '.cursor/skills',
    supports_shared_agents_dir: true,
  },
  {
    key: 'gemini-cli',
    display_name: 'Gemini CLI',
    global_rel_dir: '~/.gemini/skills',
    project_native_rel_dir: '.gemini/skills',
    supports_shared_agents_dir: true,
  },
];

const TOOL_DISPLAY_MAP = Object.fromEntries(TOP5_TOOLS.map((t) => [t.key, t.display_name]));

const TOOL_CATEGORY_LABELS = {
  coding: '编程工具',
  assistant: '个人助手',
  custom: '自定义',
};

const TOOL_SEARCH_ALIASES = {
  'claude-code': ['claude', 'anthropic'],
  codex: ['openai', 'codex-cli'],
  antigravity: ['google', 'agy'],
  'grok-build': ['cursor', 'grok', 'xai'],
  'grok-cli': ['grok', 'xai'],
  'gemini-cli': ['gemini', 'google'],
  'devin-local': ['windsurf', 'codeium', 'devin'],
  'github-copilot': ['copilot', 'vscode', 'github'],
  'mimo-code': ['mimo', 'xiaomi', '小米'],
  trae: ['bytedance', '字节'],
  'trae-cn': ['bytedance', '字节', '豆包'],
  lingma: ['通义', '通义灵码', '阿里', 'alibaba'],
  qoder: ['阿里', 'alibaba'],
  'qwen-code': ['通义', '千问', '阿里', 'alibaba'],
  codebuddy: ['腾讯', 'tencent'],
  kiro: ['aws', 'amazon'],
  augment: ['augmentcode'],
  openclaw: ['lobster', '龙虾'],
  hermes: ['lobster', '龙虾'],
  qclaw: ['lobster', '龙虾', '腾讯', 'tencent'],
  easyclaw: ['lobster', '龙虾'],
  autoclaw: ['lobster', '龙虾'],
  workbuddy: ['lobster', '龙虾', '腾讯', 'tencent'],
  'workbuddy-overseas': ['lobster', '龙虾', '腾讯', 'tencent'],
};

const CAPABILITY_LABELS = {
  pure_knowledge: '纯文档',
  has_scripts: '含可执行脚本',
  allowed_tools: '工具权限白名单',
  disallowed_tools: '工具权限限制',
  context_fork: '独立子会话运行',
  hooks: '生命周期钩子',
  paths_globs: '路径匹配规则',
  disable_model_invocation: '仅手动触发',
  dynamic_command_preprocess: '动态命令预处理',
  openai_agent_policy: '运行策略配置',
};

const SNAPSHOT_REASON_LABELS = {
  'pre-compile': '同步前自动备份',
  'pre-clean': '清理前自动备份',
  'pre-scene-create': '新建场景前备份',
  'pre-scene-edit': '修改场景前备份',
  'pre-scene-delete': '删除场景前备份',
  'pre-scene-add-skill': '添加场景成员前备份',
  'pre-scene-remove-skill': '移出场景成员前备份',
  'pre-direct-promote': '设为常驻前备份',
  'pre-direct-demote': '移回暂存前备份',
  'pre-project-set-strategy': '修改项目设置前备份',
  'pre-lib-remove-prune': '删除技能前备份',
  'pre-tools-add-custom': '添加自定义工具前备份',
  'pre-tools-remove-custom': '移除自定义工具前备份',
  'pre-tools-set-targets:global': '更新全局同步目标前备份',
  'pre-tools-set-targets:project': '更新项目同步目标前备份',
};

const SCENE_ID_RE = /^[a-z0-9]+(-[a-z0-9]+)*$/;
const TEXT_ENCODER = new TextEncoder();
const DATE_FMT_CN = new Intl.DateTimeFormat('zh-CN', {
  year: 'numeric',
  month: '2-digit',
  day: '2-digit',
  hour: '2-digit',
  minute: '2-digit',
  hour12: false,
});

// ============================================================================
// Application State
// ============================================================================

const state = {
  activeView: 'library',
  healthScope: 'all',
  overview: null,
  syncStatus: null,
  autoSync: readAutoSyncPref(),
  config: null,
  toolsCatalog: null,
  toolsByKey: new Map(),
  libraryRaw: [],
  library: [],
  libSearch: '',
  libStateFilter: 'all', // all | always_on | grouped | stashed
  libTypeFilter: 'all', // all | scripts_unreviewed | scripts_reviewed | pure_doc

  selectedSceneKey: null, // "global:<id>" or "project:<id>"
  sceneDirty: false,
  scenePreview: null,
  expandedMembers: new Set(),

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

  // Overlays & unsaved state guards
  overlayStack: [], // stack of 'drawer' | 'modal'
  previousFocus: { drawer: null, modal: null },
  drawerSkillId: null,
  drawerNoteDirty: false,
  openOverflowMenu: null,
};

function readAutoSyncPref() {
  try {
    return window.localStorage.getItem(AUTO_SYNC_STORAGE_KEY) === '1';
  } catch {
    return false;
  }
}

function writeAutoSyncPref(val) {
  state.autoSync = Boolean(val);
  try {
    window.localStorage.setItem(AUTO_SYNC_STORAGE_KEY, state.autoSync ? '1' : '0');
  } catch {
    // Ignore storage restriction
  }
  const topChk = document.getElementById('toggle-auto-sync');
  const pageChk = document.getElementById('sync-page-auto-toggle');
  if (topChk) topChk.checked = state.autoSync;
  if (pageChk) pageChk.checked = state.autoSync;
}

// ============================================================================
// Security, Formatting & Humanized Copy Helpers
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
  if (n < 1000) return `${n} B`;
  const kb = n / 1000;
  if (kb < 1000) return `${kb.toFixed(1)} KB`;
  return `${(kb / 1000).toFixed(2)} MB`;
}

function formatDateCn(iso) {
  if (!iso) return '暂无时间';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return String(iso);
  return DATE_FMT_CN.format(d);
}

function shortSha(sha) {
  if (!sha) return '无';
  return String(sha).replace(/^sha256:/, '').slice(0, 10);
}

function clamp(val, min, max) {
  return Math.max(min, Math.min(max, val));
}

function humanizeToolName(key) {
  if (!key) return '未知工具';
  const found = state.toolsByKey.get(key);
  if (found && found.display_name) return found.display_name;
  return TOOL_DISPLAY_MAP[key] || key;
}

function formatToolGlobalDir(rawDir) {
  const s = String(rawDir || '').trim();
  if (!s) return '';
  if (s.startsWith('/') || s.startsWith('~/') || s.startsWith('~\\')) return s;
  return `~/${s}`;
}

function slugifyToolKey(name) {
  return String(name || '')
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 64);
}

function humanizeReason(reason) {
  return SNAPSHOT_REASON_LABELS[reason] || reason || '自动快照';
}

function humanizeError(errObj) {
  const code = errObj?.code || 'E_INTERNAL';
  const rawMsg = errObj?.message || '操作未能完成';
  const rawHint = errObj?.hint || '';
  switch (code) {
    case 'E_SHARED_DIR_IMPACT':
      return {
        title: '此操作会影响多个共用同一目录的 AI 工具',
        message: '目标目录由多个 AI 工具共同读取，请确认你希望同时更新它们。',
        hint: '勾选下方的共用目录确认框后即可继续。',
        code,
      };
    case 'E_TARGET_CONFLICT':
      return {
        title: '目标目录中已有非 SkillScene 管理的同名文件',
        message: '为防止误覆盖你的手动修改，系统已暂停写入。',
        hint: '如确认覆盖，勾选后系统会先自动备份原有文件再更新。',
        code,
      };
    case 'E_CAPABILITY_VIOLATION':
      return {
        title: '该技能包含脚本或特殊权限，无法以纯文本方式合并',
        message: rawMsg,
        hint: '建议保持“自动”挂载让它独立运行，或将该技能设为“常驻开启”。',
        code,
      };
    case 'E_BUDGET_EXCEEDED':
      return {
        title: '内容超出 AI 工具的体积或字数上限',
        message: rawMsg,
        hint: rawHint || '请适当精简场景描述，或将部分技能拆分为多个场景。',
        code,
      };
    case 'E_NOT_FOUND':
      return {
        title: '找不到对应的技能或场景',
        message: rawMsg,
        hint: rawHint || '请刷新列表确认该条目是否已被移除。',
        code,
      };
    default:
      return {
        title: '操作未能完成',
        message: rawMsg,
        hint: rawHint,
        code,
      };
  }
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
      '无法连接本地 SkillScene 服务，请确认服务进程仍在运行。',
      {
        ok: false,
        data: null,
        warnings: [],
        errors: [{ code: 'E_IO', message: err?.message || '网络连接失败' }],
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
        errors: [{ code: 'E_INTERNAL', message: `服务返回了无法解析的响应 (HTTP ${response.status})` }],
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
        : [{ code: 'E_INTERNAL', message: `请求未成功 (HTTP ${response.status})` }],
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
    const human = humanizeError(envelope.errors[0]);
    throw new ApiError(human.message, envelope, response.status);
  }

  return envelope;
}

// ============================================================================
// Accessible Toast, Help Popover, Focus-Trapped Modal & Drawer
// ============================================================================

function showToast(title, detail = '', tone = 'ok', durationMs = 4400) {
  const stack = document.getElementById('toast-stack');
  if (!stack) return;

  const isError = tone === 'err';
  const toast = document.createElement('div');
  toast.className = `toast toast--${tone}`;
  toast.setAttribute('role', isError ? 'alert' : 'status');
  toast.setAttribute('aria-live', isError ? 'assertive' : 'polite');

  const body = document.createElement('div');
  body.className = 'toast-body';

  const dot = document.createElement('span');
  dot.className = `status-dot toast-dot status-dot--${tone === 'ok' ? 'ok' : tone === 'warn' ? 'warn' : 'err'}`;
  dot.setAttribute('aria-hidden', 'true');
  body.appendChild(dot);

  const textWrap = document.createElement('div');
  const titleEl = document.createElement('div');
  titleEl.textContent = title;
  textWrap.appendChild(titleEl);

  if (detail) {
    const subEl = document.createElement('div');
    subEl.className = 'toast-sub';
    subEl.textContent = detail;
    textWrap.appendChild(subEl);
  }
  body.appendChild(textWrap);

  const closeBtn = document.createElement('button');
  closeBtn.className = 'btn-icon';
  closeBtn.type = 'button';
  closeBtn.setAttribute('aria-label', '关闭提示');
  closeBtn.textContent = '×';
  closeBtn.style.width = '24px';
  closeBtn.style.height = '24px';
  closeBtn.style.flexShrink = '0';
  closeBtn.addEventListener('click', () => toast.remove());

  toast.appendChild(body);
  toast.appendChild(closeBtn);
  stack.appendChild(toast);

  // Error toasts persist until manually dismissed
  if (!isError && durationMs > 0) {
    window.setTimeout(() => {
      if (toast.isConnected) toast.remove();
    }, durationMs);
  }
}

function handleApiError(err, fallbackTitle = '操作未能完成') {
  if (err instanceof ApiError) {
    const h = humanizeError(err.errors[0] || { code: err.code, message: err.message, hint: err.hint });
    showToast(h.title || fallbackTitle, [h.message, h.hint].filter(Boolean).join(' '), 'err', 0);
  } else {
    showToast(fallbackTitle, err?.message || String(err), 'err', 0);
  }
}

function getFocusableElements(container) {
  if (!container) return [];
  return Array.from(
    container.querySelectorAll(
      'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), summary, [tabindex]:not([tabindex="-1"])',
    ),
  ).filter((el) => el.offsetParent !== null);
}

function syncOverlayInert() {
  const shell = document.getElementById('app-shell');
  const drawer = document.getElementById('skill-drawer');
  const top = state.overlayStack[state.overlayStack.length - 1] || null;

  if (shell) shell.inert = top !== null;
  if (drawer) drawer.inert = top === 'modal';
}

function pushOverlay(kind, dialogEl) {
  if (!state.overlayStack.includes(kind)) {
    state.previousFocus[kind] = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    state.overlayStack.push(kind);
  }
  syncOverlayInert();
  window.requestAnimationFrame(() => {
    const focusables = getFocusableElements(dialogEl);
    if (focusables.length > 0) {
      focusables[0].focus();
    } else if (dialogEl) {
      dialogEl.focus();
    }
  });
}

function popOverlay(kind) {
  const idx = state.overlayStack.lastIndexOf(kind);
  if (idx !== -1) {
    state.overlayStack.splice(idx, 1);
  }
  syncOverlayInert();
  const prev = state.previousFocus[kind];
  state.previousFocus[kind] = null;
  if (prev && prev.isConnected && !prev.closest('[inert]')) {
    prev.focus();
  }
}

function openModal({
  title = '提示',
  bodyHtml = '',
  footerHtml = '',
  wide = false,
  splitFooter = false,
  onOpen = null,
}) {
  closeOverflowMenu();
  const backdrop = document.getElementById('modal-backdrop');
  const dialog = document.getElementById('modal-dialog');
  const footer = document.getElementById('modal-footer');
  document.getElementById('modal-title').textContent = title;
  document.getElementById('modal-body').innerHTML = bodyHtml;
  footer.innerHTML = footerHtml;
  footer.classList.toggle('modal-footer--split', Boolean(splitFooter));
  dialog.classList.toggle('modal-dialog--wide', Boolean(wide));
  backdrop.classList.remove('is-hidden');
  pushOverlay('modal', dialog);

  // Prevent any form inside modal from accidentally reloading the page on Enter
  dialog.querySelectorAll('form').forEach((form) => {
    form.addEventListener('submit', (e) => e.preventDefault());
  });

  if (typeof onOpen === 'function') {
    onOpen(dialog);
  }
}

function closeModal() {
  const backdrop = document.getElementById('modal-backdrop');
  if (backdrop.classList.contains('is-hidden')) return;
  backdrop.classList.add('is-hidden');
  document.getElementById('modal-body').innerHTML = '';
  const footer = document.getElementById('modal-footer');
  footer.innerHTML = '';
  footer.classList.remove('modal-footer--split');
  popOverlay('modal');
}

function openDrawerShell(title, idText, bodyHtml) {
  closeOverflowMenu();
  const drawer = document.getElementById('skill-drawer');
  document.getElementById('drawer-skill-title').textContent = title || '技能详情';
  document.getElementById('drawer-skill-id').textContent = idText || '';
  document.getElementById('skill-drawer-body').innerHTML = bodyHtml;
  document.getElementById('drawer-backdrop').classList.remove('is-hidden');
  drawer.classList.remove('is-hidden');
  pushOverlay('drawer', drawer);
}

function requestCloseDrawer() {
  const drawer = document.getElementById('skill-drawer');
  if (drawer.classList.contains('is-hidden')) return;
  if (state.drawerNoteDirty) {
    openModal({
      title: '个人备忘尚未保存',
      bodyHtml: '<div class="notice-box notice-box--warn">你刚刚修改了个人备忘但还未保存，关闭抽屉将丢失这段文字。</div>',
      footerHtml: `
        <button class="btn btn-secondary" data-modal-close type="button">继续编辑</button>
        <button class="btn btn-danger" id="btn-discard-drawer-note" type="button">放弃修改并关闭</button>
      `,
      onOpen: () => {
        document.getElementById('btn-discard-drawer-note')?.addEventListener('click', () => {
          state.drawerNoteDirty = false;
          closeModal();
          forceCloseDrawer();
        });
      },
    });
    return;
  }
  forceCloseDrawer();
}

function forceCloseDrawer() {
  state.drawerNoteDirty = false;
  state.drawerSkillId = null;
  document.getElementById('drawer-backdrop').classList.add('is-hidden');
  document.getElementById('skill-drawer').classList.add('is-hidden');
  popOverlay('drawer');
}

function closeOverflowMenu() {
  if (state.openOverflowMenu) {
    state.openOverflowMenu.menu.remove();
    state.openOverflowMenu.trigger.setAttribute('aria-expanded', 'false');
    state.openOverflowMenu = null;
  }
}

function showHelpPopover(triggerEl) {
  const pop = document.getElementById('help-popover');
  const text = triggerEl?.getAttribute('data-help-tip');
  if (!pop || !text) return;
  pop.textContent = text;
  pop.classList.remove('is-hidden');
  const rect = triggerEl.getBoundingClientRect();
  const popRect = pop.getBoundingClientRect();
  const left = clamp(rect.left, 12, window.innerWidth - popRect.width - 12);
  const top = rect.bottom + 8 + popRect.height > window.innerHeight
    ? Math.max(12, rect.top - popRect.height - 8)
    : rect.bottom + 8;
  pop.style.left = `${left}px`;
  pop.style.top = `${top}px`;
}

function hideHelpPopover() {
  document.getElementById('help-popover')?.classList.add('is-hidden');
}

// ============================================================================
// Domain Normalization (Plain-Language 3-State Model)
// ============================================================================

function normalizeCapabilities(rawCaps) {
  if (!Array.isArray(rawCaps)) return [];
  return rawCaps.map((c) => String(c).toLowerCase());
}

function isPureKnowledgeCaps(caps) {
  return caps.length === 0 || (caps.length === 1 && caps[0] === 'pure_knowledge');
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
    if (isGlobalDirect) directScopes.push('global');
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
    if (isProjDirect) directScopes.push('project');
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

  let mounts;
  if (raw.mounts && (Array.isArray(raw.mounts.direct_scopes) || Array.isArray(raw.mounts.scenes))) {
    mounts = {
      directScopes: raw.mounts.direct_scopes || [],
      sceneRefs: raw.mounts.scenes || [],
    };
  } else {
    mounts = computeMountsFromConfig(raw.id, isPure, config);
  }

  const isAlwaysOn = mounts.directScopes.length > 0;
  const isGrouped = mounts.sceneRefs.length > 0;
  const isStashed = !isAlwaysOn && !isGrouped;

  return {
    ...raw,
    capabilities: caps,
    isPure,
    hasScripts,
    risk_level: risk,
    trusted,
    mounts,
    isAlwaysOn,
    isGrouped,
    isStashed,
  };
}

function renderHumanStateBadge(skill) {
  if (skill.isAlwaysOn) {
    const scopeHint =
      skill.mounts.directScopes.length === 1 && skill.mounts.directScopes[0] === 'project'
        ? '常驻开启 · 本项目'
        : '常驻开启';
    return `<span class="badge badge-blue">${scopeHint}</span>`;
  }
  if (skill.isGrouped) {
    const firstScene = skill.mounts.sceneRefs[0].scene_id;
    const more = skill.mounts.sceneRefs.length > 1 ? ` +${skill.mounts.sceneRefs.length - 1}` : '';
    return `<span class="badge badge-green">场景：${escapeHtml(firstScene)}${more}</span>`;
  }
  return '<span class="badge badge-neutral" title="不占对话上下文，需要时 AI 仍可按需搜到">暂存（未常驻）</span>';
}

function renderHumanSecondaryBadge(skill) {
  if (skill.hasScripts) {
    if (skill.trusted) {
      return '<span class="badge badge-blue" title="已审阅脚本并绑定当前文件指纹，内容如被篡改将自动失效">含脚本 · 已信任</span>';
    }
    return '<span class="badge badge-red" title="此技能包含可执行脚本，建议查看后点击信任">含脚本 · 待审阅</span>';
  }
  if (!skill.isPure) {
    return '<span class="badge badge-yellow" title="包含工具权限或特殊运行配置，同步时会自动以独立方式运行">独立运行</span>';
  }
  return '';
}

function renderActionBadge(action) {
  const a = String(action || '').toLowerCase();
  switch (a) {
    case 'create':
      return '<span class="badge badge-green">新增</span>';
    case 'update':
      return '<span class="badge badge-blue">更新</span>';
    case 'remove':
      return '<span class="badge badge-red">移除</span>';
    case 'retained_shared':
      return '<span class="badge badge-yellow">共享保留</span>';
    default:
      return '<span class="badge badge-neutral">无变化</span>';
  }
}

// ============================================================================
// Sync Status Banner & Safe Auto-Sync
// ============================================================================

async function refreshSyncStatus() {
  try {
    const env = await api('/api/sync-status');
    state.syncStatus = env.data || { in_sync: true, pending_changes: 0, drift_count: 0, affected_tools: [], affected_scopes: [] };
    renderSyncBanner();
  } catch {
    // Keep silent if backend temporarily unreachable
  }
}

function renderSyncBanner() {
  const banner = document.getElementById('global-sync-banner');
  const titleEl = document.getElementById('sync-banner-title');
  const detailEl = document.getElementById('sync-banner-detail');
  const navDot = document.getElementById('nav-sync-dot');
  const st = state.syncStatus;

  const hasPending = Boolean(st && !st.in_sync && (st.pending_changes > 0 || st.drift_count > 0));
  if (navDot) navDot.classList.toggle('is-hidden', !hasPending);

  if (!banner) return;
  if (!hasPending) {
    banner.classList.add('is-hidden');
    return;
  }

  const count = st.pending_changes || st.drift_count || 1;
  titleEl.textContent = `有 ${count} 项配置改动尚未同步到 AI 工具`;
  const tools = Array.isArray(st.affected_tools) && st.affected_tools.length > 0
    ? `涉及：${st.affected_tools.map(humanizeToolName).join('、')}`
    : '点击“立即同步”或先查看变更清单';
  detailEl.textContent = tools;
  banner.classList.remove('is-hidden');
}

async function runSafeQuickSync(isAuto = false) {
  const hasProject = Boolean(state.config?.has_project);
  const scope = hasProject ? 'all' : 'global';
  const btn = document.getElementById('btn-banner-sync');
  if (btn && !isAuto) {
    btn.disabled = true;
    btn.textContent = '同步中…';
  }

  try {
    // Strictly NEVER enable takeover or force in quick/auto sync
    const env = await api('/api/compile', {
      method: 'POST',
      body: {
        scope,
        dry_run: false,
        takeover: false,
        force: false,
        shared: false,
      },
      allowErrorEnvelope: true,
    });

    if (env.ok) {
      await refreshSyncStatus();
      if (state.activeView === 'sync') {
        state.deployLastResult = { kind: 'compile', dry_run: false, report: env.data || {}, env };
        renderDeployDiff(state.deployLastResult);
        await loadSnapshots();
      }
      showToast(
        isAuto ? '已自动同步到 AI 工具' : '已同步到 AI 工具',
        '所有受管配置已保持最新。',
        'ok',
      );
      return true;
    }

    // Conflict or shared-directory gate hit: stop immediately & guide user to Sync view
    const human = humanizeError(env.errors[0]);
    showToast(
      isAuto ? '自动同步已暂停，需要你确认' : human.title,
      `${human.message} 请在“同步到 AI 工具”页面确认后执行。`,
      'warn',
      6500,
    );
    if (!isAuto) {
      switchView('sync');
      renderDeployGuardrail(env, 'compile', false);
    }
    return false;
  } catch (err) {
    handleApiError(err, '同步未能完成');
    return false;
  } finally {
    if (btn && !isAuto) {
      btn.disabled = false;
      btn.textContent = '立即同步';
    }
  }
}

async function afterSafeMutation() {
  await refreshSyncStatus();
  if (state.autoSync && state.syncStatus && !state.syncStatus.in_sync) {
    await runSafeQuickSync(true);
  }
}

// ============================================================================
// Routing (3 + 1 Navigation + URL Hash + Unsaved Guard)
// ============================================================================

function parseHashRoute() {
  const raw = (window.location.hash || '').replace(/^#/, '').trim();
  if (!raw) return { view: 'library', sceneParam: null };
  const [head, ...rest] = raw.split('/');
  const sceneParam = rest.length > 0 ? decodeURIComponent(rest.join('/')) : null;
  if (head === 'scenes') return { view: 'scenes', sceneParam };
  if (head === 'sync' || head === 'deploy') return { view: 'sync', sceneParam: null };
  if (head === 'health' || head === 'overview' || head === 'search') return { view: 'health', sceneParam: null };
  return { view: 'library', sceneParam: null };
}

function updateUrlHash(viewName, sceneKey = null) {
  const targetHash =
    viewName === 'scenes' && sceneKey
      ? `#scenes/${encodeURIComponent(sceneKey)}`
      : `#${viewName}`;
  if (window.location.hash !== targetHash) {
    try {
      window.history.replaceState(null, '', targetHash);
    } catch {
      window.location.hash = targetHash;
    }
  }
}

function confirmDiscardSceneDirty(onProceed) {
  if (!state.sceneDirty) {
    onProceed();
    return;
  }
  openModal({
    title: '当前场景有未保存的修改',
    bodyHtml: '<div class="notice-box notice-box--warn">你修改了场景说明或触发设置但还没有点击“保存修改”，离开将丢失这些更改。</div>',
    footerHtml: `
      <button class="btn btn-secondary" data-modal-close type="button">留在当前场景</button>
      <button class="btn btn-danger" id="btn-discard-scene-dirty" type="button">放弃修改</button>
    `,
    onOpen: () => {
      document.getElementById('btn-discard-scene-dirty')?.addEventListener('click', () => {
        setSceneDirty(false);
        closeModal();
        onProceed();
      });
    },
  });
}

function switchView(viewName, opts = {}) {
  const valid = ['library', 'scenes', 'sync', 'health'];
  if (!valid.includes(viewName)) viewName = 'library';

  const execute = () => {
    closeOverflowMenu();
    hideHelpPopover();
    state.activeView = viewName;

    document.querySelectorAll('#primary-nav .nav-item').forEach((btn) => {
      const active = btn.dataset.view === viewName;
      btn.classList.toggle('is-active', active);
      btn.setAttribute('aria-selected', active ? 'true' : 'false');
      btn.setAttribute('tabindex', active ? '0' : '-1');
    });

    document.querySelectorAll('.view').forEach((panel) => {
      panel.classList.toggle('is-active', panel.dataset.viewPanel === viewName);
    });

    if (opts.sceneKey) {
      state.selectedSceneKey = opts.sceneKey;
    }
    if (!opts.skipHash) {
      updateUrlHash(viewName, viewName === 'scenes' ? state.selectedSceneKey : null);
    }

    if (viewName === 'library') {
      loadLibrary();
    } else if (viewName === 'scenes') {
      loadScenes(opts.sceneKey || null);
    } else if (viewName === 'sync') {
      loadSyncView().then(() => {
        if (opts.autoPreview) runDeployOp('compile', true);
      });
    } else if (viewName === 'health') {
      loadHealthView();
    }
  };

  if (state.activeView === 'scenes' && viewName !== 'scenes' && state.sceneDirty) {
    confirmDiscardSceneDirty(execute);
  } else {
    execute();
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

  const projectRoot = cfg?.project_root || ov?.project_root || '';
  const hasProject = Boolean(cfg?.has_project ?? ov?.has_project ?? false);

  const dot = document.getElementById('workspace-dot');
  const label = document.getElementById('workspace-mode-label');
  const pathEl = document.getElementById('sidebar-project-path');
  if (dot && label && pathEl) {
    dot.className = `status-dot ${hasProject ? 'status-dot--ok' : 'status-dot--warn'}`;
    label.textContent = hasProject ? '当前项目工作区' : '全局工作区';
    pathEl.textContent = projectRoot || '未初始化项目配置';
    pathEl.title = projectRoot || '当前工作目录不含项目技能配置文件';
  }

  // Disable project scope segmented buttons cleanly when no project config exists
  syncProjectScopeButtons(hasProject);

  const libCount = state.library.length || ov?.counts?.library_total || 0;
  const libBadge = document.getElementById('nav-count-library');
  if (libBadge) libBadge.textContent = String(libCount);

  const sceneItems = collectAllScenes(cfg);
  const sceneBadge = document.getElementById('nav-count-scenes');
  if (sceneBadge) sceneBadge.textContent = String(sceneItems.length);

  const docSummary = ov?.doctor?.summary;
  const healthPill = document.getElementById('nav-health-pill');
  if (healthPill && docSummary) {
    const issueCount = (docSummary.errors || 0) + (docSummary.warnings || 0);
    healthPill.textContent = String(issueCount);
    healthPill.classList.toggle('is-hidden', issueCount === 0);
  }
}

function syncProjectScopeButtons(hasProject) {
  document.querySelectorAll('#deploy-scope-tabs [data-scope="project"], #health-scope-tabs [data-scope="project"]').forEach((btn) => {
    btn.disabled = !hasProject;
    btn.title = hasProject ? '仅统计或同步当前项目配置' : '当前目录未配置项目技能，仅可用全局模式';
  });
  if (!hasProject) {
    if (state.deployScope === 'project') {
      state.deployScope = 'global';
      syncSegmentedActive('#deploy-scope-tabs', 'data-scope', 'global');
    }
    if (state.healthScope === 'project') {
      state.healthScope = 'global';
      syncSegmentedActive('#health-scope-tabs', 'data-scope', 'global');
    }
  }
}

function syncSegmentedActive(selector, attr, activeValue) {
  document.querySelectorAll(`${selector} .seg-btn`).forEach((btn) => {
    const isActive = btn.getAttribute(attr) === activeValue;
    btn.classList.toggle('is-active', isActive);
    btn.setAttribute('aria-pressed', isActive ? 'true' : 'false');
  });
}

// ============================================================================
// Core Data Loaders
// ============================================================================

function normalizeToolEntry(raw) {
  const globalDir = raw.global_skills_dir || raw.global_rel_dir || '';
  const projectDir =
    raw.project_skills_dir !== undefined
      ? raw.project_skills_dir || ''
      : raw.project_native_rel_dir || '';
  return {
    key: String(raw.key || ''),
    display_name: String(raw.display_name || raw.key || ''),
    category: String(raw.category || (raw.is_custom ? 'custom' : 'coding')).toLowerCase(),
    is_custom: Boolean(raw.is_custom),
    detected: Boolean(raw.detected),
    detected_path: raw.detected_path || null,
    global_skills_dir: globalDir,
    global_display_dir: formatToolGlobalDir(globalDir),
    project_skills_dir: projectDir,
    supports_shared_agents_dir: Boolean(raw.supports_shared_agents_dir),
    supports_symlink: raw.supports_symlink !== false,
    recursive_scan: Boolean(raw.recursive_scan),
  };
}

function rebuildToolsLookup(toolsList) {
  const map = new Map();
  for (const item of toolsList) {
    if (item && item.key) map.set(item.key, item);
  }
  state.toolsByKey = map;
}

function getAllCatalogTools() {
  if (Array.isArray(state.toolsCatalog?.tools) && state.toolsCatalog.tools.length > 0) {
    return state.toolsCatalog.tools;
  }
  if (Array.isArray(state.config?.available_tools) && state.config.available_tools.length > 0) {
    return state.config.available_tools.map(normalizeToolEntry);
  }
  return TOP5_TOOLS.map(normalizeToolEntry);
}

function getTargetPersistScope() {
  if (state.deployScope === 'project' && state.config?.has_project) {
    return 'project';
  }
  return 'global';
}

function getPersistedTargetsForScope(scope = getTargetPersistScope()) {
  if (scope === 'project' && state.config?.has_project) {
    const projTargets =
      state.toolsCatalog?.project_targets || state.config?.project?.targets || null;
    if (Array.isArray(projTargets) && projTargets.length > 0) return projTargets;
  }
  const globalTargets =
    state.toolsCatalog?.global_targets || state.config?.global?.defaults?.targets || null;
  if (Array.isArray(globalTargets) && globalTargets.length > 0) return globalTargets;
  return ['claude-code', 'codex', 'antigravity'];
}

function areTargetsModifiedFromPersisted() {
  const saved = new Set(getPersistedTargetsForScope());
  if (saved.size !== state.deployTargets.size) return true;
  for (const k of state.deployTargets) {
    if (!saved.has(k)) return true;
  }
  return false;
}

async function loadToolsCatalog() {
  try {
    const env = await api('/api/tools');
    const data = env.data || {};
    const normalizedTools = Array.isArray(data.tools) ? data.tools.map(normalizeToolEntry) : [];
    state.toolsCatalog = {
      total: Number(data.total ?? normalizedTools.length),
      builtin_total: Number(data.builtin_total ?? normalizedTools.filter((t) => !t.is_custom).length),
      custom_total: Number(data.custom_total ?? normalizedTools.filter((t) => t.is_custom).length),
      detected_count: Number(data.detected_count ?? normalizedTools.filter((t) => t.detected).length),
      global_targets: Array.isArray(data.global_targets) ? data.global_targets : [],
      project_targets: Array.isArray(data.project_targets) ? data.project_targets : null,
      tools: normalizedTools,
    };
    rebuildToolsLookup(normalizedTools);

    if (!state.deployTargetsInitialized) {
      const configured = getPersistedTargetsForScope();
      if (configured.length > 0) {
        state.deployTargets = new Set(configured);
      }
      state.deployTargetsInitialized = true;
    }
    return state.toolsCatalog;
  } catch {
    return state.toolsCatalog;
  }
}

async function loadConfig() {
  try {
    const env = await api('/api/config');
    state.config = env.data || {};
    if (
      state.toolsByKey.size === 0 &&
      Array.isArray(state.config.available_tools) &&
      state.config.available_tools.length > 0
    ) {
      rebuildToolsLookup(state.config.available_tools.map(normalizeToolEntry));
    }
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
// VIEW 1: MY SKILLS (DEFAULT LANDING PAGE)
// ============================================================================

async function loadLibrary() {
  try {
    await loadConfig();
    await fetchLibraryData();
    renderLibrary();
  } catch (err) {
    handleApiError(err, '读取技能库失败');
  }
}

function hasActiveLibraryFilters() {
  return (
    state.libSearch.trim().length > 0 ||
    state.libStateFilter !== 'all' ||
    state.libTypeFilter !== 'all'
  );
}

function resetLibraryFilters() {
  state.libSearch = '';
  state.libStateFilter = 'all';
  state.libTypeFilter = 'all';
  const input = document.getElementById('lib-search-input');
  if (input) input.value = '';
  const sel = document.getElementById('lib-type-filter');
  if (sel) sel.value = 'all';
  syncSegmentedActive('#lib-state-filter', 'data-state', 'all');
  renderLibrary();
}

function getFilteredLibrary() {
  const q = state.libSearch.trim().toLowerCase();
  const stFilter = state.libStateFilter;
  const typeFilter = state.libTypeFilter;

  return state.library.filter((skill) => {
    if (stFilter === 'always_on' && !skill.isAlwaysOn) return false;
    if (stFilter === 'grouped' && !skill.isGrouped) return false;
    if (stFilter === 'stashed' && !skill.isStashed) return false;

    if (typeFilter === 'scripts_unreviewed' && !(skill.hasScripts && !skill.trusted)) return false;
    if (typeFilter === 'scripts_reviewed' && !(skill.hasScripts && skill.trusted)) return false;
    if (typeFilter === 'pure_doc' && !skill.isPure) return false;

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
  const resetBtn = document.getElementById('btn-lib-reset-filters');
  const filtered = getFilteredLibrary();

  countEl.textContent =
    state.library.length === 0
      ? '尚未添加技能'
      : hasActiveLibraryFilters()
        ? `筛选结果 ${filtered.length} / 共 ${state.library.length} 个技能`
        : `共 ${state.library.length} 个技能`;

  if (resetBtn) resetBtn.classList.toggle('is-hidden', !hasActiveLibraryFilters());

  // 3-Step Onboarding Card for empty library
  if (state.library.length === 0) {
    grid.innerHTML = `
      <div class="onboarding-card">
        <h2 class="onboarding-title">欢迎使用 SkillScene，3 步理顺你的 AI 技能</h2>
        <p class="muted-text" style="margin:0;">把散落在各个 AI 工具里的技能集中收纳，只让当前需要的技能进入对话上下文。</p>
        <div class="onboarding-steps">
          <div class="onboarding-step">
            <div class="onboarding-step-num">步骤 1</div>
            <h3 class="onboarding-step-title">扫描本机已有技能</h3>
            <p class="onboarding-step-desc">自动发现 Claude Code、Codex、Antigravity、Cursor 里已安装的技能并一键收纳。</p>
          </div>
          <div class="onboarding-step">
            <div class="onboarding-step-num">步骤 2</div>
            <h3 class="onboarding-step-title">设为常驻或按场景分组</h3>
            <p class="onboarding-step-desc">高频工具设为常驻开启，按主题编成场景包，其余留在暂存库零占用。</p>
          </div>
          <div class="onboarding-step">
            <div class="onboarding-step-num">步骤 3</div>
            <h3 class="onboarding-step-title">安全同步到 AI 工具</h3>
            <p class="onboarding-step-desc">先预览将要更新的文件再一键同步，每次同步自动留存快照随时可退回。</p>
          </div>
        </div>
        <div class="inline-actions">
          <button class="btn btn-primary" id="empty-btn-scan" type="button">扫描本机已有技能</button>
          <button class="btn btn-secondary" id="empty-btn-add" type="button">从本地路径或 Git 添加</button>
        </div>
      </div>
    `;
    document.getElementById('empty-btn-scan')?.addEventListener('click', openScanModal);
    document.getElementById('empty-btn-add')?.addEventListener('click', openAddSkillModal);
    return;
  }

  if (filtered.length === 0) {
    grid.innerHTML = `
      <div class="empty-state">
        <h2>没有找到符合条件的技能</h2>
        <p>试试换个关键词，或重置当前的筛选条件。</p>
        <button class="btn btn-secondary btn-sm" id="empty-btn-reset" type="button">重置筛选</button>
      </div>
    `;
    document.getElementById('empty-btn-reset')?.addEventListener('click', resetLibraryFilters);
    return;
  }

  grid.innerHTML = filtered
    .map((skill) => {
      const noteText = typeof skill.note === 'string' ? skill.note.trim() : '';
      const noteStripHtml = noteText
        ? `
          <button class="skill-card-note" data-lib-action="edit-note" data-id="${escapeAttr(skill.id)}" type="button" title="点击编辑个人备忘">
            <svg class="skill-card-note-icon" width="14" height="14" viewBox="0 0 20 20" fill="none" aria-hidden="true">
              <path d="M13.5 3.5L16.5 6.5L7 16H4V13L13.5 3.5Z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/>
            </svg>
            <span class="skill-card-note-text">${escapeHtml(noteText)}</span>
          </button>
        `
        : '';

      const secondaryBadge = renderHumanSecondaryBadge(skill);
      const primaryToggleBtn = skill.isAlwaysOn
        ? `<button class="btn btn-secondary btn-xs" data-lib-action="stash" data-id="${escapeAttr(skill.id)}" type="button">移回暂存</button>`
        : `<button class="btn btn-secondary btn-xs" data-lib-action="always-on" data-id="${escapeAttr(skill.id)}" type="button">设为常驻</button>`;

      return `
        <article class="skill-card">
          <div>
            <div class="skill-card-name">${escapeHtml(skill.name || skill.id)}</div>
            <div class="skill-card-id">${escapeHtml(skill.id)}</div>
            <p class="skill-card-desc">${escapeHtml(skill.description || '暂无简介')}</p>
            ${noteStripHtml}
            <div class="skill-card-badges">
              ${renderHumanStateBadge(skill)}
              ${secondaryBadge}
            </div>
          </div>

          <div class="skill-card-footer">
            <div class="skill-card-primary-actions">
              ${primaryToggleBtn}
              <button class="btn btn-secondary btn-xs" data-lib-action="edit-note" data-id="${escapeAttr(skill.id)}" type="button">${noteText ? '编辑备注' : '备注'}</button>
            </div>
            <div class="menu-anchor">
              <button
                class="btn btn-secondary btn-xs"
                data-lib-menu="${escapeAttr(skill.id)}"
                type="button"
                aria-haspopup="menu"
                aria-expanded="false"
                aria-label="更多操作：${escapeAttr(skill.name || skill.id)}"
              >更多</button>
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

      if (action === 'always-on') {
        setSkillAlwaysOn(skill.id, 'global');
      } else if (action === 'stash') {
        moveSkillToStash(skill);
      } else if (action === 'edit-note') {
        openSkillDrawer(skill.id, { focusNote: true });
      }
    });
  });

  grid.querySelectorAll('[data-lib-menu]').forEach((trigger) => {
    trigger.addEventListener('click', (e) => {
      e.stopPropagation();
      const id = trigger.getAttribute('data-lib-menu');
      const skill = state.library.find((s) => s.id === id);
      if (!skill) return;

      if (state.openOverflowMenu && state.openOverflowMenu.trigger === trigger) {
        closeOverflowMenu();
        return;
      }
      openCardOverflowMenu(trigger, skill);
    });
  });
}

function openCardOverflowMenu(trigger, skill) {
  closeOverflowMenu();
  const menu = document.createElement('div');
  menu.className = 'overflow-menu';
  menu.setAttribute('role', 'menu');

  const items = [
    { label: '加入场景分组…', action: () => openAddSkillToSceneModal(skill) },
  ];

  for (const ref of skill.mounts.sceneRefs) {
    items.push({
      label: `移出场景：${ref.scene_id}`,
      action: () => removeSkillFromSceneQuick(ref.scene_id, skill.id, ref.scope || 'global'),
    });
  }

  if (skill.hasScripts) {
    items.push({
      label: skill.trusted ? '撤销脚本信任' : '审阅并信任脚本',
      action: () => toggleSkillTrust(skill),
    });
  }

  items.push({ label: '查看详情与文档', action: () => openSkillDrawer(skill.id) });
  items.push({ sep: true });
  items.push({
    label: '删除技能…',
    danger: true,
    action: () => openDeleteSkillModal(skill),
  });

  for (const entry of items) {
    if (entry.sep) {
      const sep = document.createElement('div');
      sep.className = 'overflow-menu-sep';
      sep.setAttribute('role', 'separator');
      menu.appendChild(sep);
      continue;
    }
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = `overflow-menu-item${entry.danger ? ' overflow-menu-item--danger' : ''}`;
    btn.setAttribute('role', 'menuitem');
    btn.textContent = entry.label;
    btn.addEventListener('click', () => {
      closeOverflowMenu();
      entry.action();
    });
    menu.appendChild(btn);
  }

  trigger.parentElement.appendChild(menu);
  trigger.setAttribute('aria-expanded', 'true');
  state.openOverflowMenu = { menu, trigger };
}

async function toggleSkillTrust(skill) {
  const nextTrusted = !skill.trusted;
  try {
    await api(`/api/library/${encodeURIComponent(skill.id)}/trust`, {
      method: 'POST',
      body: { trusted: nextTrusted },
    });
    showToast(
      nextTrusted ? `已信任脚本：${skill.name || skill.id}` : `已撤销脚本信任：${skill.name || skill.id}`,
      nextTrusted ? '当前文件内容已锁定，若脚本后续被改动将自动失效。' : '已恢复为待审阅状态。',
      'ok',
    );
    await fetchLibraryData();
    if (state.activeView === 'library') renderLibrary();
    if (state.activeView === 'health') loadHealthView();
    await refreshSyncStatus();
  } catch (err) {
    handleApiError(err, '更新脚本信任状态失败');
  }
}

async function setSkillAlwaysOn(skillId, scope = 'global') {
  try {
    await api('/api/direct/promote', {
      method: 'POST',
      body: { skill_id: skillId, scope },
    });
    showToast(`已设为常驻开启：${skillId}`, '别忘了同步到 AI 工具生效。', 'ok');
    await loadConfig();
    await fetchLibraryData();
    if (state.activeView === 'library') renderLibrary();
    if (state.activeView === 'health') loadHealthView();
    await afterSafeMutation();
  } catch (err) {
    handleApiError(err, '设为常驻失败');
  }
}

async function moveSkillToStash(skill) {
  // Properly handle both global and project direct mounts
  const scopes =
    skill.mounts.directScopes.length > 0 ? [...skill.mounts.directScopes] : ['global'];
  try {
    for (const sc of scopes) {
      await api('/api/direct/demote', {
        method: 'POST',
        body: { skill_id: skill.id, scope: sc, to: 'tier2' },
      });
    }
    showToast(`已移回暂存：${skill.name || skill.id}`, '不再占常驻上下文，需要时 AI 仍可按需搜到。', 'ok');
    await loadConfig();
    await fetchLibraryData();
    if (state.activeView === 'library') renderLibrary();
    if (state.activeView === 'health') loadHealthView();
    await afterSafeMutation();
  } catch (err) {
    handleApiError(err, '移回暂存失败');
  }
}

async function removeSkillFromSceneQuick(sceneId, skillId, scope = 'global') {
  try {
    await api(
      `/api/scenes/${encodeURIComponent(sceneId)}/skills/${encodeURIComponent(skillId)}?scope=${encodeURIComponent(scope)}`,
      { method: 'DELETE' },
    );
    showToast(`已从场景“${sceneId}”移出 ${skillId}`, '', 'ok');
    await loadConfig();
    await fetchLibraryData();
    if (state.activeView === 'library') renderLibrary();
    if (state.activeView === 'scenes') renderScenesView();
    await afterSafeMutation();
  } catch (err) {
    handleApiError(err, '移出场景失败');
  }
}

// ---- Scan & Batch Adopt Modal (Strictly hides already-synced items) ----
async function openScanModal() {
  openModal({
    title: '扫描本机 AI 工具中的已有技能',
    wide: true,
    bodyHtml: '<div class="empty-inline">正在扫描本机已安装的 AI 工具目录…</div>',
    footerHtml: '<button class="btn btn-secondary" data-modal-close type="button">关闭</button>',
  });

  try {
    const env = await api('/api/library/scan', { method: 'POST', body: {} });
    const report = env.data || {};
    const discovered = Array.isArray(report.discovered) ? report.discovered : [];
    const scannedRoots = Array.isArray(report.scanned_roots) ? report.scanned_roots : [];

    // Filter out skills already in store with matching content; never render synced items
    const actionable = discovered.filter((d) => !(d.already_in_store && d.store_sha256_matches));
    const itemKey = (d) => d.canonical_path || d.suggested_id;
    const selectedPaths = new Set(actionable.map(itemKey));
    let filterQuery = '';

    const renderScanBody = () => {
      const modalBody = document.getElementById('modal-body');
      if (!modalBody) return;

      if (actionable.length === 0) {
        modalBody.innerHTML = `
          <div class="notice-box">已扫描 ${scannedRoots.length} 个本机目录，暂未发现需要导入的新技能。</div>
        `;
        return;
      }

      const checkedCount = actionable.filter((d) => selectedPaths.has(itemKey(d))).length;
      const q = filterQuery.trim().toLowerCase();
      const visibleItems = q
        ? actionable.filter((d) => {
            const toolsText = Array.isArray(d.found_in_tools)
              ? d.found_in_tools.map(humanizeToolName).join(' ')
              : '';
            const hay = `${d.name || ''} ${d.suggested_id || ''} ${d.description || ''} ${toolsText}`.toLowerCase();
            return hay.includes(q);
          })
        : actionable;

      const filterBarHtml =
        actionable.length > 6
          ? `
            <div class="search-field" style="margin-bottom:10px;">
              <svg class="search-field-icon" width="16" height="16" viewBox="0 0 20 20" fill="none" aria-hidden="true">
                <circle cx="9" cy="9" r="5.5" stroke="currentColor" stroke-width="1.8"/>
                <path d="M13.2 13.2L17 17" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>
              </svg>
              <label for="scan-filter-input" class="sr-only">筛选发现的技能</label>
              <input
                type="search"
                id="scan-filter-input"
                class="input-plain"
                value="${escapeAttr(filterQuery)}"
                placeholder="按名称、简介或来源工具筛选…"
                autocomplete="off"
              >
            </div>
          `
          : '';

      const html = `
        <div class="scan-batch-bar">
          <div class="inline-actions">
            <label class="checkbox-inline" for="scan-select-all">
              <input type="checkbox" id="scan-select-all" ${checkedCount > 0 && checkedCount === actionable.length ? 'checked' : ''}>
              <span class="tabular">全选可导入项（已选 ${checkedCount} / ${actionable.length} 项）</span>
            </label>
          </div>
          <button class="btn btn-primary btn-sm" id="btn-adopt-batch" type="button" ${checkedCount === 0 ? 'disabled' : ''}>
            一键全部导入 (${checkedCount} 项)
          </button>
        </div>

        ${filterBarHtml}

        <div id="scan-items-list" class="scan-items-scroll">
          ${
            visibleItems.length === 0
              ? '<div class="empty-inline">没有匹配当前关键词的待导入技能。</div>'
              : visibleItems
                  .map((item) => {
                    const targetKey = itemKey(item);
                    const statusBadge = item.already_in_store
                      ? '<span class="badge badge-yellow">本地有更新</span>'
                      : '<span class="badge badge-blue">未收纳</span>';
                    const toolsText = Array.isArray(item.found_in_tools)
                      ? item.found_in_tools.map(humanizeToolName).join('、')
                      : '';

                    return `
                      <div class="scan-item-row">
                        <div class="inline-actions" style="align-items:flex-start; flex:1; min-width:0;">
                          <input
                            type="checkbox"
                            data-scan-check="${escapeAttr(targetKey)}"
                            aria-label="选择导入 ${escapeAttr(item.suggested_id || item.name)}"
                            ${selectedPaths.has(targetKey) ? 'checked' : ''}
                            style="margin-top:4px; accent-color:var(--ink-primary); width:15px; height:15px;"
                          >
                          <div style="min-width:0; flex:1;">
                            <div class="inline-actions" style="margin-bottom:4px;">
                              <strong>${escapeHtml(item.name || item.suggested_id)}</strong>
                              ${statusBadge}
                            </div>
                            <div class="muted-text">${escapeHtml(item.description || '暂无简介')}</div>
                            <div class="mono-meta" style="margin-top:4px;">发现于：${escapeHtml(toolsText || '本机目录')}</div>
                          </div>
                        </div>
                        <div style="flex-shrink:0;">
                          <button class="btn btn-secondary btn-xs" data-adopt-key="${escapeAttr(targetKey)}" type="button">
                            ${item.already_in_store ? '更新' : '导入'}
                          </button>
                        </div>
                      </div>
                    `;
                  })
                  .join('')
          }
        </div>
      `;

      modalBody.innerHTML = html;

      const filterEl = document.getElementById('scan-filter-input');
      if (filterEl) {
        filterEl.addEventListener('input', (e) => {
          filterQuery = e.target.value;
          const pos = e.target.selectionStart;
          renderScanBody();
          const next = document.getElementById('scan-filter-input');
          if (next) {
            next.focus();
            if (typeof pos === 'number') next.setSelectionRange(pos, pos);
          }
        });
      }

      document.getElementById('scan-select-all')?.addEventListener('change', (e) => {
        selectedPaths.clear();
        if (e.target.checked) {
          for (const d of actionable) selectedPaths.add(itemKey(d));
        }
        renderScanBody();
      });

      document.querySelectorAll('[data-scan-check]').forEach((chk) => {
        chk.addEventListener('change', () => {
          const key = chk.getAttribute('data-scan-check');
          if (chk.checked) selectedPaths.add(key);
          else selectedPaths.delete(key);
          renderScanBody();
        });
      });

      document.getElementById('btn-adopt-batch')?.addEventListener('click', async () => {
        const targets = actionable.filter((d) => selectedPaths.has(itemKey(d))).map(itemKey);
        if (targets.length === 0) return;
        const btn = document.getElementById('btn-adopt-batch');
        btn.disabled = true;
        btn.textContent = '正在批量导入…';
        try {
          const batchEnv = await api('/api/library/adopt-batch', {
            method: 'POST',
            body: { targets, overwrite: true },
          });
          const adopted = batchEnv.data?.adopted || [];
          const failed = batchEnv.data?.failed || [];
          await fetchLibraryData();
          if (state.activeView === 'library') renderLibrary();
          await refreshSyncStatus();

          if (failed.length === 0) {
            closeModal();
            showToast(`已成功导入 ${adopted.length} 个技能`, '现在可以在“我的技能”中按需开启或分组。', 'ok');
          } else {
            showToast(
              `已导入 ${adopted.length} 个，${failed.length} 个失败`,
              failed.map((f) => `${f.target}: ${f.error}`).join('；'),
              'warn',
              7000,
            );
            openScanModal();
          }
        } catch (err) {
          btn.disabled = false;
          btn.textContent = `一键全部导入 (${targets.length} 项)`;
          handleApiError(err, '批量导入失败');
        }
      });

      document.querySelectorAll('[data-adopt-key]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const key = btn.getAttribute('data-adopt-key');
          const idx = actionable.findIndex((d) => itemKey(d) === key);
          if (idx === -1) return;
          const item = actionable[idx];
          btn.disabled = true;
          btn.textContent = '导入中…';
          try {
            await api('/api/library/adopt', {
              method: 'POST',
              body: {
                target: key,
                overwrite: Boolean(item.already_in_store && !item.store_sha256_matches),
              },
            });
            actionable.splice(idx, 1);
            selectedPaths.delete(key);
            showToast(`已导入技能：${item.name || item.suggested_id}`, '', 'ok');
            await fetchLibraryData();
            if (state.activeView === 'library') renderLibrary();
            await refreshSyncStatus();
            if (actionable.length === 0) {
              closeModal();
              showToast('全部发现的技能已导入完成', '', 'ok');
            } else {
              renderScanBody();
            }
          } catch (err) {
            btn.disabled = false;
            btn.textContent = '重试';
            handleApiError(err, '导入技能失败');
          }
        });
      });
    };

    renderScanBody();
  } catch (err) {
    document.getElementById('modal-body').innerHTML = `
      <div class="notice-box notice-box--err">${escapeHtml(err.message || '扫描失败')}</div>
    `;
  }
}

// ---- Add Skill Modal (Single Skill or Multi-Skill Folder / Git Repo Batch Import) ----
function renderInspectedSkillBadges(skill) {
  const badges = [];
  if (skill.already_in_store) {
    badges.push('<span class="badge badge-yellow">本地有更新</span>');
  } else {
    badges.push('<span class="badge badge-blue">新技能</span>');
  }
  const caps = normalizeCapabilities(skill.capabilities);
  const risk = String(skill.risk_level || '').toLowerCase();
  const hasScripts =
    caps.includes('has_scripts') ||
    caps.includes('dynamic_command_preprocess') ||
    risk === 'scripts_unreviewed' ||
    risk === 'scripts_reviewed';
  if (hasScripts) {
    badges.push('<span class="badge badge-yellow">含可执行脚本</span>');
  } else if (!isPureKnowledgeCaps(caps)) {
    badges.push('<span class="badge badge-neutral">独立运行</span>');
  }
  return badges.join('');
}

function resolveBatchSubpath(baseSubpath, relPath) {
  const base = String(baseSubpath || '').trim().replace(/^\/+|\/+$/g, '');
  const rel = String(relPath || '').trim().replace(/^\/+|\/+$/g, '');
  if (!base) return rel || '.';
  if (!rel || rel === '.') return base;
  if (rel === base || rel.startsWith(`${base}/`)) return rel;
  return `${base}/${rel}`;
}

function openAddSkillModal() {
  const canPickFolderInitial = Boolean(state.overview?.can_pick_folder);

  openModal({
    title: '添加技能（支持单技能或文件夹批量导入）',
    wide: true,
    splitFooter: true,
    bodyHtml: `
      <form id="add-skill-form" class="form-stack">
        <div class="form-field">
          <label for="add-source-input">本地文件夹路径或 Git 仓库地址</label>
          <div class="add-source-row">
            <input
              type="text"
              id="add-source-input"
              class="input-field mono"
              placeholder="~/my-skills、/path/to/folder 或 https://github.com/org/repo.git"
              autocomplete="off"
              required
            >
            <button
              class="btn btn-secondary btn-sm ${canPickFolderInitial ? '' : 'is-hidden'}"
              id="btn-pick-folder"
              type="button"
            >选择文件夹…</button>
            <button class="btn btn-secondary btn-sm" id="btn-inspect-source" type="button">扫描目录</button>
          </div>
          <span class="field-hint">支持单个技能目录、包含多个技能的文件夹，或 Git 仓库地址；已入库且内容一致的技能会自动隐藏。</span>
        </div>

        <details class="disclosure-panel disclosure-panel--compact" id="add-advanced-details">
          <summary class="disclosure-summary">
            <span>高级选项</span>
            <span class="muted-text">单技能自定义标识、限定子目录与分支</span>
          </summary>
          <div class="disclosure-body">
            <div class="form-row-2">
              <div class="form-field">
                <label for="add-id-input">单技能自定义标识（可选）</label>
                <input type="text" id="add-id-input" class="input-field mono" placeholder="仅单技能生效，留空自动命名">
              </div>
              <div class="form-field">
                <label for="add-subpath-input">限定子目录（可选）</label>
                <input type="text" id="add-subpath-input" class="input-field mono" placeholder="例如 skills/frontend">
              </div>
            </div>
            <div class="form-field" style="margin-top:10px;">
              <label for="add-ref-input">Git 分支或标签（可选）</label>
              <input type="text" id="add-ref-input" class="input-field mono" placeholder="例如 main 或 v1.0.0">
            </div>
          </div>
        </details>

        <div id="add-preview-area" class="add-preview-area"></div>
      </form>
    `,
    footerHtml: `
      <span class="muted-text tabular" id="add-modal-footer-status">输入路径后可先扫描预览，或直接点击导入</span>
      <div class="inline-actions">
        <button class="btn btn-secondary" data-modal-close type="button">取消</button>
        <button class="btn btn-primary" id="btn-submit-add-skill" type="button">扫描并导入</button>
      </div>
    `,
    onOpen: () => {
      const sourceInput = document.getElementById('add-source-input');
      const idInput = document.getElementById('add-id-input');
      const subpathInput = document.getElementById('add-subpath-input');
      const refInput = document.getElementById('add-ref-input');
      const pickBtn = document.getElementById('btn-pick-folder');
      const inspectBtn = document.getElementById('btn-inspect-source');
      const previewArea = document.getElementById('add-preview-area');
      const footerStatus = document.getElementById('add-modal-footer-status');
      const submitBtn = document.getElementById('btn-submit-add-skill');

      let inspectedSignature = null;
      let inspectedReport = null;
      let actionableSkills = [];
      const selectedRelPaths = new Set();
      let previewFilter = '';
      let isScanning = false;
      let isImporting = false;
      let lastFailedNotices = [];

      // If overview hasn't loaded yet, hydrate can_pick_folder silently
      if (!state.overview) {
        api('/api/overview?scope=all')
          .then((env) => {
            state.overview = env.data || {};
            if (state.overview.can_pick_folder && pickBtn && pickBtn.isConnected) {
              pickBtn.classList.remove('is-hidden');
            }
          })
          .catch(() => {});
      }

      const currentInputs = () => ({
        source: sourceInput.value.trim(),
        id: idInput.value.trim(),
        subpath: subpathInput.value.trim(),
        gitRef: refInput.value.trim(),
      });

      const currentSignature = () => {
        const { source, subpath, gitRef } = currentInputs();
        return `${source}||${subpath}||${gitRef}`;
      };

      const renderPreviewAndFooter = () => {
        const failHtml =
          lastFailedNotices.length > 0
            ? `<div class="notice-box notice-box--warn"><strong>部分项目导入失败：</strong>${escapeHtml(
                lastFailedNotices.map((f) => `${f.rel_path || '根目录'}: ${f.error}`).join('；'),
              )}</div>`
            : '';

        if (isScanning) {
          previewArea.innerHTML = '<div class="empty-inline">正在扫描目录中的技能…</div>';
          footerStatus.textContent = '正在扫描来源目录…';
          submitBtn.disabled = true;
          submitBtn.textContent = '扫描中…';
          return;
        }

        if (!inspectedReport) {
          previewArea.innerHTML = failHtml;
          footerStatus.textContent = '输入路径后可先扫描预览，或直接点击导入';
          submitBtn.disabled = isImporting;
          submitBtn.textContent = isImporting ? '处理中…' : '扫描并导入';
          return;
        }

        // Case 1: Single skill directory / repo
        if (inspectedReport.is_single_skill) {
          const single = Array.isArray(inspectedReport.skills) ? inspectedReport.skills[0] : null;
          if (!single) {
            previewArea.innerHTML = `${failHtml}<div class="notice-box">未在该位置发现有效的技能说明文件。</div>`;
            footerStatus.textContent = '未发现可导入技能';
            submitBtn.disabled = true;
            submitBtn.textContent = '无可导入技能';
            return;
          }

          if (single.already_in_store && single.store_sha256_matches) {
            previewArea.innerHTML = `${failHtml}<div class="notice-box">该技能已入库且内容一致，无需重复导入。</div>`;
            footerStatus.textContent = '该技能已在库中且内容一致';
            submitBtn.disabled = true;
            submitBtn.textContent = '无需重复导入';
            return;
          }

          const sizeHint =
            typeof single.body_bytes === 'number' && single.body_bytes > 0
              ? `<span class="mono-meta tabular">${formatBytes(single.body_bytes)}</span>`
              : '';
          previewArea.innerHTML = `
            ${failHtml}
            <div class="add-single-card">
              <div class="add-single-card-head">
                <div class="inline-actions">
                  <strong>${escapeHtml(single.name || single.suggested_id)}</strong>
                  <span class="mono-meta">${escapeHtml(single.suggested_id || '')}</span>
                  ${renderInspectedSkillBadges(single)}
                </div>
                ${sizeHint}
              </div>
              <div class="muted-text">${escapeHtml(single.description || '暂无简介')}</div>
            </div>
          `;
          footerStatus.textContent = single.already_in_store
            ? '检测到本地内容有更新，可覆盖更新'
            : '发现 1 个可导入的新技能';
          submitBtn.disabled = isImporting;
          submitBtn.textContent = isImporting
            ? '导入中…'
            : single.already_in_store
              ? '覆盖更新'
              : '确认导入';
          return;
        }

        // Case 2: Multi-skill folder or Git repo (strictly hide already-synced items!)
        if ((inspectedReport.total_found || 0) === 0) {
          previewArea.innerHTML = `${failHtml}<div class="notice-box">该目录下未发现包含技能说明的文件夹，请确认路径是否正确。</div>`;
          footerStatus.textContent = '未发现可导入技能';
          submitBtn.disabled = true;
          submitBtn.textContent = '无可导入技能';
          return;
        }

        if (actionableSkills.length === 0) {
          previewArea.innerHTML = `${failHtml}<div class="notice-box">该目录中的技能均已入库且内容一致，无需重复导入。</div>`;
          footerStatus.textContent = '目录内所有技能均已入库';
          submitBtn.disabled = true;
          submitBtn.textContent = '无需重复导入';
          return;
        }

        const selectedCount = actionableSkills.filter((s) => selectedRelPaths.has(s.rel_path)).length;
        const q = previewFilter.trim().toLowerCase();
        const visibleList = q
          ? actionableSkills.filter((s) => {
              const hay = `${s.name || ''} ${s.suggested_id || ''} ${s.description || ''} ${s.rel_path || ''}`.toLowerCase();
              return hay.includes(q);
            })
          : actionableSkills;

        const filterInputHtml =
          actionableSkills.length > 6
            ? `
              <div class="search-field">
                <svg class="search-field-icon" width="16" height="16" viewBox="0 0 20 20" fill="none" aria-hidden="true">
                  <circle cx="9" cy="9" r="5.5" stroke="currentColor" stroke-width="1.8"/>
                  <path d="M13.2 13.2L17 17" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>
                </svg>
                <label for="add-preview-filter" class="sr-only">筛选可导入技能</label>
                <input
                  type="search"
                  id="add-preview-filter"
                  class="input-plain"
                  value="${escapeAttr(previewFilter)}"
                  placeholder="按技能名称、简介或子目录路径筛选…"
                  autocomplete="off"
                >
              </div>
            `
            : '';

        previewArea.innerHTML = `
          ${failHtml}
          <div class="scan-batch-bar" style="margin-bottom:0;">
            <label class="checkbox-inline" for="add-select-all">
              <input type="checkbox" id="add-select-all" ${selectedCount > 0 && selectedCount === actionableSkills.length ? 'checked' : ''}>
              <span class="tabular">全选可导入项（已选 ${selectedCount} / ${actionableSkills.length} 项）</span>
            </label>
            <span class="muted-text">${inspectedReport.source_kind === 'git' ? 'Git 仓库批量导入' : '本地文件夹批量导入'}</span>
          </div>

          ${filterInputHtml}

          <div class="add-batch-list" id="add-batch-list">
            ${
              visibleList.length === 0
                ? '<div class="empty-inline">没有匹配当前关键词的可导入技能。</div>'
                : visibleList
                    .map((s) => {
                      const safeRel = escapeAttr(s.rel_path);
                      const checked = selectedRelPaths.has(s.rel_path);
                      return `
                        <div class="scan-item-row">
                          <label class="inline-actions" style="align-items:flex-start; flex:1; min-width:0; cursor:pointer;">
                            <input
                              type="checkbox"
                              data-batch-rel="${safeRel}"
                              aria-label="选择导入 ${escapeAttr(s.name || s.suggested_id)}"
                              ${checked ? 'checked' : ''}
                              style="margin-top:4px; accent-color:var(--ink-primary); width:15px; height:15px; flex-shrink:0;"
                            >
                            <div style="min-width:0; flex:1;">
                              <div class="inline-actions" style="margin-bottom:4px;">
                                <strong>${escapeHtml(s.name || s.suggested_id)}</strong>
                                ${renderInspectedSkillBadges(s)}
                              </div>
                              <div class="muted-text">${escapeHtml(s.description || '暂无简介')}</div>
                              <div class="mono-meta" style="margin-top:4px;">目录：${escapeHtml(s.rel_path)}</div>
                            </div>
                          </label>
                        </div>
                      `;
                    })
                    .join('')
            }
          </div>
        `;

        footerStatus.textContent = `已选 ${selectedCount} / ${actionableSkills.length} 个可导入技能`;
        submitBtn.disabled = isImporting || selectedCount === 0;
        submitBtn.textContent = isImporting ? '批量导入中…' : `批量导入（${selectedCount} 个技能）`;

        const filterEl = document.getElementById('add-preview-filter');
        if (filterEl) {
          filterEl.addEventListener('input', (e) => {
            previewFilter = e.target.value;
            const pos = e.target.selectionStart;
            renderPreviewAndFooter();
            const next = document.getElementById('add-preview-filter');
            if (next) {
              next.focus();
              if (typeof pos === 'number') next.setSelectionRange(pos, pos);
            }
          });
        }

        document.getElementById('add-select-all')?.addEventListener('change', (e) => {
          selectedRelPaths.clear();
          if (e.target.checked) {
            for (const s of actionableSkills) selectedRelPaths.add(s.rel_path);
          }
          renderPreviewAndFooter();
        });

        previewArea.querySelectorAll('[data-batch-rel]').forEach((chk) => {
          chk.addEventListener('change', () => {
            const rel = chk.getAttribute('data-batch-rel');
            if (chk.checked) selectedRelPaths.add(rel);
            else selectedRelPaths.delete(rel);
            renderPreviewAndFooter();
          });
        });
      };

      const runInspectSource = async () => {
        const { source, subpath, gitRef } = currentInputs();
        if (!source) {
          showToast('请先填写本地文件夹路径或 Git 地址', '', 'warn');
          sourceInput.focus();
          return null;
        }

        isScanning = true;
        lastFailedNotices = [];
        if (inspectBtn) inspectBtn.disabled = true;
        renderPreviewAndFooter();

        try {
          const payload = { source };
          if (subpath) payload.subpath = subpath;
          if (gitRef) payload.git_ref = gitRef;

          const env = await api('/api/library/inspect-source', {
            method: 'POST',
            body: payload,
          });
          const data = env.data || {};
          inspectedSignature = currentSignature();
          inspectedReport = data;
          const allFound = Array.isArray(data.skills) ? data.skills : [];
          // Strictly filter out already-synced items
          actionableSkills = allFound.filter(
            (s) => !(s.already_in_store && s.store_sha256_matches),
          );
          selectedRelPaths.clear();
          for (const s of actionableSkills) selectedRelPaths.add(s.rel_path);
          previewFilter = '';
          isScanning = false;
          renderPreviewAndFooter();
          return data;
        } catch (err) {
          isScanning = false;
          inspectedReport = null;
          inspectedSignature = null;
          actionableSkills = [];
          selectedRelPaths.clear();
          renderPreviewAndFooter();
          previewArea.innerHTML = `<div class="notice-box notice-box--err">${escapeHtml(err.message || '扫描目录失败')}</div>`;
          handleApiError(err, '扫描来源目录失败');
          return null;
        } finally {
          if (inspectBtn) inspectBtn.disabled = false;
        }
      };

      const executeSingleImport = async (single) => {
        const { source, id, subpath, gitRef } = currentInputs();
        isImporting = true;
        renderPreviewAndFooter();
        try {
          const payload = { source, overwrite: Boolean(single?.already_in_store) };
          if (id) payload.id = id;
          if (subpath) payload.subpath = subpath;
          if (gitRef) payload.git_ref = gitRef;

          const env = await api('/api/library/add', { method: 'POST', body: payload });
          const addedId = env.data?.record?.id || env.data?.id || id || single?.suggested_id || '新技能';
          closeModal();
          showToast(
            single?.already_in_store ? `已更新技能：${addedId}` : `已添加到技能库：${addedId}`,
            '新添加的技能默认留在暂存库，你可以随时开启或分组。',
            'ok',
          );
          await fetchLibraryData();
          if (state.activeView === 'library') renderLibrary();
          await refreshSyncStatus();
        } catch (err) {
          isImporting = false;
          renderPreviewAndFooter();
          handleApiError(err, '添加技能失败');
        }
      };

      const executeBatchImport = async () => {
        const { source, subpath: baseSubpath, gitRef } = currentInputs();
        const picked = actionableSkills.filter((s) => selectedRelPaths.has(s.rel_path));
        if (picked.length === 0) return;

        isImporting = true;
        lastFailedNotices = [];
        renderPreviewAndFooter();

        try {
          const subpaths = picked.map((s) => resolveBatchSubpath(baseSubpath, s.rel_path));
          const payload = {
            source,
            subpaths,
            overwrite: true,
            skip_existing: true,
          };
          if (gitRef) payload.git_ref = gitRef;

          const env = await api('/api/library/add-batch', {
            method: 'POST',
            body: payload,
          });
          const data = env.data || {};
          const added = Array.isArray(data.added) ? data.added : [];
          const skipped = Array.isArray(data.skipped) ? data.skipped : [];
          const failed = Array.isArray(data.failed) ? data.failed : [];

          await fetchLibraryData();
          if (state.activeView === 'library') renderLibrary();
          await refreshSyncStatus();

          if (failed.length === 0) {
            closeModal();
            const detail =
              skipped.length > 0
                ? `另有 ${skipped.length} 个已入库项自动跳过。`
                : '默认留在暂存库，你可以随时设为常驻或编入场景。';
            showToast(`已成功导入 ${added.length} 个技能`, detail, 'ok');
          } else {
            isImporting = false;
            lastFailedNotices = failed;
            showToast(
              `成功导入 ${added.length} 个，${failed.length} 个失败`,
              '请查看窗口内的失败原因并按需重试。',
              'warn',
              7000,
            );
            await runInspectSource();
            lastFailedNotices = failed;
            renderPreviewAndFooter();
          }
        } catch (err) {
          isImporting = false;
          renderPreviewAndFooter();
          handleApiError(err, '批量导入失败');
        }
      };

      const handlePrimarySubmit = async () => {
        if (isScanning || isImporting) return;
        const { source } = currentInputs();
        if (!source) {
          showToast('请填写本地文件夹路径或 Git 地址', '', 'warn');
          sourceInput.focus();
          return;
        }

        // Intuitive fallback: if user didn't click "扫描目录" first, inspect automatically
        if (!inspectedReport || inspectedSignature !== currentSignature()) {
          const report = await runInspectSource();
          if (!report) return;

          if (report.is_single_skill) {
            const single = Array.isArray(report.skills) ? report.skills[0] : null;
            if (!single) return;
            if (single.already_in_store && single.store_sha256_matches) {
              showToast('该技能已入库且内容一致', '无需重复导入。', 'ok');
              return;
            }
            if (!single.already_in_store) {
              // Single brand-new skill: import immediately in one click
              await executeSingleImport(single);
            }
            // If locally updated single skill, keep preview visible so user confirms "覆盖更新"
            return;
          }

          // Multi-skill folder/repo: preview list is now expanded & pre-selected for 1-click confirm
          if (actionableSkills.length === 0 && (report.total_found || 0) > 0) {
            showToast('目录中的技能均已入库且内容一致', '无需重复导入。', 'ok');
          }
          return;
        }

        // Already inspected current source -> execute import
        if (inspectedReport.is_single_skill) {
          const single = Array.isArray(inspectedReport.skills) ? inspectedReport.skills[0] : null;
          if (!single || (single.already_in_store && single.store_sha256_matches)) return;
          await executeSingleImport(single);
        } else {
          await executeBatchImport();
        }
      };

      const invalidatePreview = () => {
        if (inspectedSignature !== null && inspectedSignature !== currentSignature()) {
          inspectedReport = null;
          inspectedSignature = null;
          actionableSkills = [];
          selectedRelPaths.clear();
          lastFailedNotices = [];
          renderPreviewAndFooter();
        }
      };

      sourceInput?.addEventListener('input', invalidatePreview);
      subpathInput?.addEventListener('input', invalidatePreview);
      refInput?.addEventListener('input', invalidatePreview);

      inspectBtn?.addEventListener('click', runInspectSource);

      pickBtn?.addEventListener('click', async () => {
        pickBtn.disabled = true;
        pickBtn.textContent = '选择中…';
        try {
          const env = await api('/api/system/pick-folder', { method: 'POST', body: {} });
          const data = env.data || {};
          if (data.supported === false) {
            pickBtn.classList.add('is-hidden');
            return;
          }
          if (!data.cancelled && data.path) {
            sourceInput.value = data.path;
            invalidatePreview();
            await runInspectSource();
          }
        } catch (err) {
          handleApiError(err, '打开文件夹选择器失败');
        } finally {
          pickBtn.disabled = false;
          pickBtn.textContent = '选择文件夹…';
        }
      });

      document.getElementById('add-skill-form')?.addEventListener('submit', (e) => {
        e.preventDefault();
        handlePrimarySubmit();
      });
      submitBtn?.addEventListener('click', handlePrimarySubmit);

      renderPreviewAndFooter();
    },
  });
}

// ---- Assign Skill to Scene Modal (with Inline New Scene Creation!) ----
function openAddSkillToSceneModal(skill) {
  const allScenes = collectAllScenes(state.config);
  const hasScenes = allScenes.length > 0;

  openModal({
    title: `将“${skill.name || skill.id}”加入场景分组`,
    bodyHtml: `
      <form id="assign-scene-form" class="form-stack">
        ${
          skill.isPure
            ? ''
            : '<div class="notice-box">此技能包含脚本或特殊权限，加入场景后会自动以独立方式运行，完整保留原有功能。</div>'
        }

        <div class="form-field">
          <div class="field-label-row">
            <label for="assign-scene-select">选择目标场景</label>
            <button class="btn-link" id="btn-toggle-inline-scene" type="button">${hasScenes ? '+ 新建一个场景' : '当前暂无场景，直接在下方新建'}</button>
          </div>
          <select id="assign-scene-select" class="input-field ${hasScenes ? '' : 'is-hidden'}">
            ${allScenes
              .map(
                (sc) =>
                  `<option value="${escapeAttr(sc.key)}">${escapeHtml(sc.id)}（${sc.scope === 'project' ? '当前项目' : '全局'}）</option>`,
              )
              .join('')}
          </select>
        </div>

        <div id="inline-new-scene-box" class="delete-options-box ${hasScenes ? 'is-hidden' : ''}">
          <div class="form-field">
            <label for="inline-scene-id">新场景标识名（小写字母与连字符）</label>
            <input type="text" id="inline-scene-id" class="input-field mono" maxlength="58" placeholder="例如：ui-polish、product-design">
          </div>
          <div class="form-field">
            <label for="inline-scene-desc">何时启用这个新场景？</label>
            <textarea id="inline-scene-desc" class="textarea-input" rows="2" placeholder="用一两句话说明什么任务适合启用这组技能…"></textarea>
          </div>
        </div>

        <div class="form-field">
          <label for="assign-usewhen-input">何时优先用这个技能（可选）</label>
          <input type="text" id="assign-usewhen-input" class="input-field" placeholder="例如：排查页面布局错位或微调交互动画时">
        </div>

        <div class="form-field">
          <label for="assign-note-input">给 AI 的场景补充提示（可选）</label>
          <input type="text" id="assign-note-input" class="input-field" placeholder="例如：只改视觉细节，不要重写底层接口">
        </div>
      </form>
    `,
    footerHtml: `
      <button class="btn btn-secondary" data-modal-close type="button">取消</button>
      <button class="btn btn-primary" id="btn-confirm-assign-scene" type="button">确认加入</button>
    `,
    onOpen: () => {
      let creatingNew = !hasScenes;
      const toggleBtn = document.getElementById('btn-toggle-inline-scene');
      const selectEl = document.getElementById('assign-scene-select');
      const inlineBox = document.getElementById('inline-new-scene-box');

      toggleBtn?.addEventListener('click', () => {
        if (!hasScenes) return;
        creatingNew = !creatingNew;
        inlineBox.classList.toggle('is-hidden', !creatingNew);
        selectEl.classList.toggle('is-hidden', creatingNew);
        toggleBtn.textContent = creatingNew ? '返回选择已有场景' : '+ 新建一个场景';
      });

      const submit = async () => {
        const useWhen = document.getElementById('assign-usewhen-input').value.trim();
        const note = document.getElementById('assign-note-input').value.trim();
        const btn = document.getElementById('btn-confirm-assign-scene');
        btn.disabled = true;

        try {
          let targetScope = 'global';
          let targetSceneId = '';

          if (creatingNew) {
            const newId = document.getElementById('inline-scene-id').value.trim();
            const newDesc = document.getElementById('inline-scene-desc').value.trim();
            if (!SCENE_ID_RE.test(newId) || newId.length > 58) {
              showToast('场景标识名格式不正确', '请仅使用小写字母、数字和单连字符，例如 ui-polish。', 'warn');
              btn.disabled = false;
              return;
            }
            if (!newDesc) {
              showToast('请填写“何时启用这个新场景？”', '', 'warn');
              btn.disabled = false;
              return;
            }
            await api('/api/scenes', {
              method: 'POST',
              body: { id: newId, description: newDesc, mode: 'explicit', scope: 'global' },
            });
            targetSceneId = newId;
            targetScope = 'global';
          } else {
            const parsed = parseSceneKey(selectEl.value);
            targetScope = parsed.scope;
            targetSceneId = parsed.id;
          }

          const payload = { skill_id: skill.id, mount: 'auto', scope: targetScope };
          if (useWhen) payload.use_when = useWhen;
          if (note) payload.note = note;

          await api(`/api/scenes/${encodeURIComponent(targetSceneId)}/skills`, {
            method: 'POST',
            body: payload,
          });
          closeModal();
          showToast(`已加入场景“${targetSceneId}”`, '', 'ok');
          await loadConfig();
          await fetchLibraryData();
          if (state.activeView === 'library') renderLibrary();
          if (state.activeView === 'scenes') renderScenesView();
          await afterSafeMutation();
        } catch (err) {
          btn.disabled = false;
          handleApiError(err, '加入场景失败');
        }
      };

      document.getElementById('assign-scene-form')?.addEventListener('submit', submit);
      document.getElementById('btn-confirm-assign-scene')?.addEventListener('click', submit);
    },
  });
}

// ---- Delete Skill Modal (Plain Language + Reference Cleanup + Safe Optional Sync) ----
function formatPrunedSummary(prunedFrom) {
  if (!prunedFrom || typeof prunedFrom !== 'object') return '';
  const parts = [];
  if (prunedFrom.global_direct) parts.push('全局常驻');
  if (Array.isArray(prunedFrom.global_scenes) && prunedFrom.global_scenes.length > 0) {
    parts.push(`全局场景(${prunedFrom.global_scenes.join('、')})`);
  }
  if (prunedFrom.project_direct) parts.push('项目常驻');
  if (Array.isArray(prunedFrom.project_scenes) && prunedFrom.project_scenes.length > 0) {
    parts.push(`项目场景(${prunedFrom.project_scenes.join('、')})`);
  }
  return parts.length > 0 ? `已一并移出：${parts.join('、')}` : '';
}

function openDeleteSkillModal(skill) {
  const refs = [];
  if (skill.mounts.directScopes.length > 0) refs.push('常驻开启');
  for (const r of skill.mounts.sceneRefs) refs.push(`场景“${r.scene_id}”`);

  openModal({
    title: `删除技能：${skill.name || skill.id}`,
    bodyHtml: `
      <div class="form-stack">
        <div class="notice-box notice-box--err">
          将从本机技能库永久删除 <strong>${escapeHtml(skill.name || skill.id)}</strong> 及其索引记录。
        </div>
        ${
          refs.length > 0
            ? `<div class="notice-box notice-box--warn">该技能目前正处于：<strong>${escapeHtml(refs.join('、'))}</strong>。</div>`
            : ''
        }
        <div class="delete-options-box">
          <label class="checkbox-inline" for="delete-prune-refs-check">
            <input type="checkbox" id="delete-prune-refs-check" checked>
            <span>同时从“常驻开启”与所有场景分组中移除</span>
          </label>
          <label class="checkbox-inline" for="delete-auto-compile-check">
            <input type="checkbox" id="delete-auto-compile-check">
            <span>删除后立即同步到已启用的 AI 工具（仅更新受管文件）</span>
          </label>
        </div>
        <label class="checkbox-inline" for="confirm-delete-skill-check">
          <input type="checkbox" id="confirm-delete-skill-check">
          <span>我确认永久删除 <strong>${escapeHtml(skill.id)}</strong></span>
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
          const env = await api(
            `/api/library/${encodeURIComponent(skill.id)}?prune_refs=${pruneRefs ? 'true' : 'false'}`,
            { method: 'DELETE' },
          );
          const prunedMsg = formatPrunedSummary(env.data?.pruned_from);

          await loadConfig();
          await fetchLibraryData();
          if (state.activeView === 'library') renderLibrary();

          if (autoCompile) {
            btn.textContent = '正在同步到 AI 工具…';
            const compileEnv = await api('/api/compile', {
              method: 'POST',
              body: {
                scope: state.config?.has_project ? 'all' : 'global',
                dry_run: false,
                force: false,
                shared: false,
                takeover: false,
              },
              allowErrorEnvelope: true,
            });

            await refreshSyncStatus();
            if (compileEnv.ok) {
              closeModal();
              showToast(`已删除 ${skill.name || skill.id} 并完成同步`, prunedMsg, 'ok', 5000);
              return;
            }

            const human = humanizeError(compileEnv.errors[0]);
            statusBox.innerHTML = `
              <div class="notice-box notice-box--warn">
                <div><strong>技能已从本地库删除</strong>${prunedMsg ? `（${escapeHtml(prunedMsg)}）` : ''}，但自动同步需要你确认：${escapeHtml(human.title)}</div>
                <div style="margin-top:8px;">
                  <button class="btn btn-primary btn-sm" id="btn-delete-goto-sync" type="button">前往同步页确认</button>
                </div>
              </div>
            `;
            btn.textContent = '已删除';
            btn.disabled = true;
            document.getElementById('btn-delete-goto-sync')?.addEventListener('click', () => {
              closeModal();
              switchView('sync', { autoPreview: true });
            });
            return;
          }

          closeModal();
          showToast(`已删除技能：${skill.name || skill.id}`, prunedMsg, 'ok', 5000);
          await afterSafeMutation();
        } catch (err) {
          btn.disabled = false;
          btn.textContent = '永久删除';
          handleApiError(err, '删除技能失败');
        }
      });
    },
  });
}

// ---- Skill Detail Drawer (Personal Note Pinned Above SKILL.md, Technical Info Collapsed) ----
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
  if (state.activeView === 'library') renderLibrary();
}

async function openSkillDrawer(skillId, opts = {}) {
  state.drawerSkillId = skillId;
  state.drawerNoteDirty = false;
  openDrawerShell('正在加载…', skillId, '<div class="empty-inline">正在读取技能详情与说明文档…</div>');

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
    const updatedText = noteUpdatedAt ? `上次更新：${formatDateCn(noteUpdatedAt)}` : '尚未添加备忘';
    const capNames = normalized.capabilities.map((c) => CAPABILITY_LABELS[c] || c).join('、');

    const bodyHtml = `
      <div class="inline-actions">
        ${renderHumanStateBadge(normalized)}
        ${renderHumanSecondaryBadge(normalized)}
      </div>

      <div class="inline-actions">
        ${
          normalized.isAlwaysOn
            ? '<button class="btn btn-secondary btn-sm" id="drawer-btn-stash" type="button">移回暂存</button>'
            : '<button class="btn btn-secondary btn-sm" id="drawer-btn-always-on" type="button">设为常驻开启</button>'
        }
        <button class="btn btn-secondary btn-sm" id="drawer-btn-add-scene" type="button">加入场景分组</button>
        ${
          normalized.hasScripts
            ? `<button class="btn ${normalized.trusted ? 'btn-secondary' : 'btn-trust'} btn-sm" id="drawer-btn-trust" type="button">${
                normalized.trusted ? '撤销脚本信任' : '审阅并信任脚本'
              }</button>`
            : ''
        }
      </div>

      <!-- 1. Personal Note (Pinned First!) -->
      <section class="drawer-note-card" aria-label="个人备忘">
        <div class="drawer-note-head">
          <label class="drawer-note-title" for="drawer-note-input">
            <svg width="15" height="15" viewBox="0 0 20 20" fill="none" aria-hidden="true">
              <path d="M13.5 3.5L16.5 6.5L7 16H4V13L13.5 3.5Z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/>
            </svg>
            <span>个人备忘（本地备注）</span>
          </label>
          <span class="muted-text">仅存本机，不修改原文档</span>
        </div>
        <textarea
          id="drawer-note-input"
          class="textarea-input drawer-note-textarea"
          rows="3"
          placeholder="记录适用场景、注意事项或个人用法（按 Cmd/Ctrl + Enter 保存）…"
        ></textarea>
        <div class="drawer-note-footer">
          <span class="muted-text tabular" id="drawer-note-updated">${escapeHtml(updatedText)}</span>
          <div class="inline-actions">
            <button class="btn btn-secondary btn-xs" id="drawer-btn-clear-note" type="button" ${currentNote ? '' : 'disabled'}>清空</button>
            <button class="btn btn-primary btn-xs" id="drawer-btn-save-note" type="button">保存备忘</button>
          </div>
        </div>
      </section>

      <!-- 2. SKILL.md & Resource Files -->
      ${
        scriptFiles.length > 0
          ? `
          <div>
            <div class="control-label" style="margin-bottom:6px;">包含的可执行脚本（${scriptFiles.length} 个）</div>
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
            <div class="control-label" style="margin-bottom:6px;">附带参考文件（点击安全查看）</div>
            <div class="resource-chip-list" id="drawer-resource-chips">
              <button class="resource-chip is-active" data-drawer-res="" type="button">主文档 (SKILL.md)</button>
              ${resourceFiles
                .map((f) => `<button class="resource-chip" data-drawer-res="${escapeAttr(f)}" type="button">${escapeHtml(f)}</button>`)
                .join('')}
            </div>
          </div>
        `
          : ''
      }

      <div class="faux-window">
        <div class="faux-window-bar">
          <span class="mono-meta" id="drawer-viewer-filename">SKILL.md</span>
          <div class="inline-actions">
            <span class="mono-meta tabular" id="drawer-viewer-size">${escapeHtml(formatBytes(utf8Bytes(rawSkillMd)))}</span>
            <button class="btn btn-secondary btn-xs" id="drawer-btn-copy-md" type="button">复制内容</button>
          </div>
        </div>
        <pre class="code-viewer" id="drawer-viewer-content"></pre>
      </div>

      <!-- 3. Technical Details (Collapsed by Default) -->
      <details class="disclosure-panel">
        <summary class="disclosure-summary">
          <span>技术信息</span>
          <span class="muted-text">来源、体积与文件指纹</span>
        </summary>
        <div class="disclosure-body">
          <div class="kv-grid">
            <div class="kv-cell">
              <div class="kv-key">来源方式</div>
              <div class="kv-val mono">${escapeHtml(rec.source_type || 'local')}</div>
            </div>
            <div class="kv-cell">
              <div class="kv-key">内容指纹</div>
              <div class="kv-val mono">${escapeHtml(shortSha(rec.content_sha256))}</div>
            </div>
            <div class="kv-cell">
              <div class="kv-key">文档体积</div>
              <div class="kv-val mono tabular">${escapeHtml(formatBytes(rec.body_bytes))}</div>
            </div>
            <div class="kv-cell">
              <div class="kv-key">更新时间</div>
              <div class="kv-val tabular">${escapeHtml(formatDateCn(rec.updated_at))}</div>
            </div>
            <div class="kv-cell" style="grid-column: 1 / -1;">
              <div class="kv-key">检测到的特性</div>
              <div class="kv-val">${escapeHtml(capNames || '纯文档')}</div>
            </div>
            <div class="kv-cell" style="grid-column: 1 / -1;">
              <div class="kv-key">本地存储路径</div>
              <div class="kv-val mono">${escapeHtml(detail.skill_root || rec.source_uri || '无')}</div>
            </div>
          </div>
        </div>
      </details>
    `;

    openDrawerShell(rec.name || rec.id, rec.id, bodyHtml);
    const viewerEl = document.getElementById('drawer-viewer-content');
    viewerEl.textContent = rawSkillMd;

    const noteInput = document.getElementById('drawer-note-input');
    const noteUpdatedEl = document.getElementById('drawer-note-updated');
    const clearNoteBtn = document.getElementById('drawer-btn-clear-note');
    const saveNoteBtn = document.getElementById('drawer-btn-save-note');
    let savedBaseline = currentNote || '';

    if (noteInput) {
      noteInput.value = savedBaseline;
      noteInput.addEventListener('input', () => {
        state.drawerNoteDirty = noteInput.value !== savedBaseline;
      });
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
        savedBaseline = savedNote;
        state.drawerNoteDirty = false;
        if (noteInput) noteInput.value = savedNote;
        if (noteUpdatedEl) {
          noteUpdatedEl.textContent = savedUpdatedAt
            ? `上次更新：${formatDateCn(savedUpdatedAt)}`
            : '尚未添加备忘';
        }
        if (clearNoteBtn) clearNoteBtn.disabled = !savedNote;
        syncLocalSkillNoteState(skillId, savedNote || null, savedUpdatedAt);
        showToast(
          data.cleared ? '已清空个人备忘' : '已保存个人备忘',
          '仅存在本机，原技能文档保持不变。',
          'ok',
        );
      } catch (err) {
        if (clearNoteBtn) clearNoteBtn.disabled = !(noteInput && noteInput.value.trim());
        handleApiError(err, '保存个人备忘失败');
      } finally {
        if (saveNoteBtn) {
          saveNoteBtn.disabled = false;
          saveNoteBtn.textContent = '保存备忘';
        }
      }
    };

    saveNoteBtn?.addEventListener('click', () => persistNote(noteInput ? noteInput.value : ''));
    clearNoteBtn?.addEventListener('click', () => persistNote(''));
    noteInput?.addEventListener('keydown', (e) => {
      if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') {
        e.preventDefault();
        persistNote(noteInput.value);
      }
    });

    document.getElementById('drawer-btn-copy-md')?.addEventListener('click', () => {
      copyToClipboard(viewerEl.textContent || '', '已复制文档内容');
    });
    document.getElementById('drawer-btn-always-on')?.addEventListener('click', async () => {
      await setSkillAlwaysOn(skillId, 'global');
      openSkillDrawer(skillId);
    });
    document.getElementById('drawer-btn-stash')?.addEventListener('click', async () => {
      await moveSkillToStash(normalized);
      openSkillDrawer(skillId);
    });
    document.getElementById('drawer-btn-add-scene')?.addEventListener('click', () => {
      openAddSkillToSceneModal(normalized);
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
        viewerEl.textContent = '正在读取附带文件…';
        try {
          const resEnv = await api(
            `/api/load/${encodeURIComponent(skillId)}?resource=${encodeURIComponent(resPath)}`,
          );
          const payload = resEnv.data || {};
          document.getElementById('drawer-viewer-filename').textContent = payload.resource_path || resPath;
          document.getElementById('drawer-viewer-size').textContent = formatBytes(
            payload.size_bytes ?? utf8Bytes(payload.content || ''),
          );
          viewerEl.textContent = payload.content ?? '';
        } catch (err) {
          viewerEl.textContent = `无法读取文件：${err.message}`;
        }
      });
    });

    if (opts.focusNote && noteInput) {
      window.setTimeout(() => {
        noteInput.focus();
        noteInput.setSelectionRange(noteInput.value.length, noteInput.value.length);
      }, 60);
    }
  } catch (err) {
    openDrawerShell('读取失败', skillId, `<div class="notice-box notice-box--err">${escapeHtml(err.message)}</div>`);
  }
}

// ============================================================================
// VIEW 2: SCENES (GLOBAL + PROJECT SUPPORT, CLEAN EDITOR)
// ============================================================================

function makeSceneKey(scope, id) {
  return `${scope}:${id}`;
}

function parseSceneKey(key) {
  if (!key) return { scope: 'global', id: '' };
  const idx = key.indexOf(':');
  if (idx === -1) return { scope: 'global', id: key };
  return { scope: key.slice(0, idx), id: key.slice(idx + 1) };
}

function collectAllScenes(config) {
  const list = [];
  const gScenes = config?.global?.scenes || {};
  for (const [id, sc] of Object.entries(gScenes)) {
    list.push({
      key: makeSceneKey('global', id),
      scope: 'global',
      id,
      trigger: sc.trigger || { mode: 'explicit', description: '' },
      skills: Array.isArray(sc.skills) ? sc.skills : [],
    });
  }

  const proj = config?.project;
  if (proj) {
    const projIds = new Set();
    for (const ext of proj.extends || []) {
      if (typeof ext === 'string' && ext.startsWith('global:')) {
        projIds.add(ext.slice('global:'.length));
      }
    }
    for (const id of Object.keys(proj.scenes || {})) {
      projIds.add(id);
    }

    for (const id of Array.from(projIds).sort()) {
      const base = gScenes[id];
      const patch = proj.scenes?.[id] || {};
      const trigger = patch.trigger || base?.trigger || { mode: 'explicit', description: '' };
      const removes = new Set(patch.remove || []);
      const map = new Map();
      if (base && (proj.extends || []).includes(`global:${id}`)) {
        for (const m of base.skills || []) {
          if (!removes.has(m.id)) map.set(m.id, { ...m });
        }
      }
      for (const m of patch.add || []) {
        map.set(m.id, { ...m });
      }
      list.push({
        key: makeSceneKey('project', id),
        scope: 'project',
        id,
        trigger,
        skills: Array.from(map.values()),
      });
    }
  }

  return list;
}

function findSelectedScene() {
  const all = collectAllScenes(state.config);
  return all.find((s) => s.key === state.selectedSceneKey) || null;
}

function setSceneDirty(dirty) {
  state.sceneDirty = Boolean(dirty);
  document.getElementById('scene-dirty-pill')?.classList.toggle('is-hidden', !state.sceneDirty);
}

async function loadScenes(requestedKey = null) {
  try {
    await Promise.all([loadConfig(), fetchLibraryData()]);
    const all = collectAllScenes(state.config);

    if (requestedKey) {
      const normalizedKey = requestedKey.includes(':') ? requestedKey : makeSceneKey('global', requestedKey);
      if (all.some((s) => s.key === normalizedKey)) {
        state.selectedSceneKey = normalizedKey;
      }
    }
    if (!state.selectedSceneKey || !all.some((s) => s.key === state.selectedSceneKey)) {
      state.selectedSceneKey = all[0]?.key || null;
    }

    setSceneDirty(false);
    renderScenesView();
    if (state.selectedSceneKey) {
      updateUrlHash('scenes', state.selectedSceneKey);
      await loadScenePreview(state.selectedSceneKey);
    }
  } catch (err) {
    handleApiError(err, '读取场景配置失败');
  }
}

function updateSceneLengthStatus(text) {
  const bytes = utf8Bytes(text);
  const chars = charCount(text);
  const dot = document.getElementById('scene-desc-dot');
  const summary = document.getElementById('scene-desc-summary');
  const wrap = document.getElementById('scene-desc-status');

  let tone = 'ok';
  let label = '长度适中';
  if (chars > 1024) {
    tone = 'err';
    label = '超出字数上限，请精简后再保存';
  } else if (bytes > 256) {
    tone = 'warn';
    label = '略长：建议把核心词放在前两句';
  } else if (bytes > 220) {
    tone = 'warn';
    label = '偏长：建议核心词放在前两句';
  }

  if (dot) dot.className = `status-dot status-dot--${tone}`;
  if (summary) summary.textContent = label;
  if (wrap) wrap.title = `当前 ${chars} 字（${bytes} 字节），推荐核心词在 220 字节内，上限 1,024 字`;
}

function renderScenesView() {
  const all = collectAllScenes(state.config);
  document.getElementById('scenes-total-count').textContent = `${all.length} 个`;

  const listEl = document.getElementById('scene-list');
  if (all.length === 0) {
    listEl.innerHTML = '<div class="empty-inline">还没有场景，点击右上角“新建场景”。</div>';
  } else {
    const globalList = all.filter((s) => s.scope === 'global');
    const projectList = all.filter((s) => s.scope === 'project');

    const renderGroupItems = (items) =>
      items
        .map((sc) => {
          const desc = sc.trigger?.description || '';
          const bytes = utf8Bytes(desc);
          const chars = charCount(desc);
          const dotTone = chars > 1024 ? 'err' : bytes > 220 ? 'warn' : 'ok';
          const selected = sc.key === state.selectedSceneKey ? 'is-selected' : '';
          return `
            <button class="scene-list-item ${selected}" data-select-scene="${escapeAttr(sc.key)}" type="button">
              <div class="scene-list-top">
                <span class="scene-list-name">${escapeHtml(sc.id)}</span>
                <span class="status-dot status-dot--${dotTone}" aria-hidden="true"></span>
              </div>
              <div class="scene-list-meta">
                <span class="tabular">${sc.skills.length} 个技能</span>
                <span>${sc.scope === 'project' ? '当前项目' : '全局'}</span>
              </div>
            </button>
          `;
        })
        .join('');

    let html = '';
    if (projectList.length > 0) {
      html += '<div class="scene-group-label">全局场景</div>';
      html += renderGroupItems(globalList);
      html += '<div class="scene-group-label">当前项目场景</div>';
      html += renderGroupItems(projectList);
    } else {
      html += renderGroupItems(globalList);
    }
    listEl.innerHTML = html;

    listEl.querySelectorAll('[data-select-scene]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const nextKey = btn.getAttribute('data-select-scene');
        if (!nextKey || nextKey === state.selectedSceneKey) return;
        confirmDiscardSceneDirty(() => {
          state.selectedSceneKey = nextKey;
          state.expandedMembers.clear();
          setSceneDirty(false);
          updateUrlHash('scenes', nextKey);
          renderScenesView();
          loadScenePreview(nextKey);
        });
      });
    });
  }

  const emptyEl = document.getElementById('scene-empty-selection');
  const workspaceEl = document.getElementById('scene-workspace');
  const selected = findSelectedScene();

  if (!selected) {
    emptyEl.classList.remove('is-hidden');
    workspaceEl.classList.add('is-hidden');
    return;
  }

  emptyEl.classList.add('is-hidden');
  workspaceEl.classList.remove('is-hidden');

  document.getElementById('scene-edit-title').textContent = selected.id;
  document.getElementById('scene-edit-scope-badge').textContent =
    selected.scope === 'project' ? '当前项目' : '全局';
  document.getElementById('scene-preview-bar-title').textContent = `场景入口文档 (${selected.id})`;

  const descInput = document.getElementById('scene-desc-input');
  descInput.value = selected.trigger?.description || '';
  document.getElementById('scene-mode-select').value = selected.trigger?.mode || 'explicit';
  document.getElementById('scene-notfor-input').value = selected.trigger?.not_for || '';
  updateSceneLengthStatus(descInput.value);

  renderSceneMembers(selected);
}

function renderSceneMembers(scene) {
  const container = document.getElementById('scene-member-list');
  const members = scene.skills || [];
  if (members.length === 0) {
    container.innerHTML =
      '<div class="empty-inline">这个场景还没有包含任何技能，点击右上角“从技能库添加”。</div>';
    return;
  }

  const previewMap = new Map();
  if (state.scenePreview?.scene_id === scene.id && Array.isArray(state.scenePreview.members)) {
    for (const pm of state.scenePreview.members) {
      previewMap.set(pm.skill_id, pm);
    }
  }

  container.innerHTML = members
    .map((m) => {
      const libSkill = state.library.find((s) => s.id === m.id);
      const pm = previewMap.get(m.id);
      const mount = (m.mount || pm?.requested_mount || 'auto').toLowerCase();
      const isPure = libSkill ? libSkill.isPure : true;
      const isDirect = libSkill ? libSkill.mounts.directScopes.includes(scene.scope) : false;
      const resolved = String(
        pm?.resolved_mount || resolveClientMountMode(isPure, isDirect, mount, state.config),
      ).toLowerCase();

      let hintBadge = '';
      if (!libSkill) {
        hintBadge = '<span class="badge badge-red">技能库中不存在</span>';
      } else if (resolved === 'direct_reference') {
        hintBadge = '<span class="badge badge-blue" title="该技能同时已设为常驻开启，场景内会直接复用">已常驻</span>';
      } else if (resolved === 'stub') {
        hintBadge =
          '<span class="badge badge-yellow" title="此技能含脚本或特殊权限，同步时会自动以独立方式运行，完整保留功能">含脚本 · 独立运行</span>';
      } else if (resolved === 'blocked') {
        hintBadge = '<span class="badge badge-red">需设为独立运行或常驻</span>';
      }

      const expanded = state.expandedMembers.has(m.id);
      const safeId = escapeAttr(m.id);

      return `
        <div class="member-row" data-member-id="${safeId}">
          <div class="member-row-top">
            <div class="member-identity">
              <span class="member-name">${escapeHtml(libSkill?.name || m.id)}</span>
              <span class="mono-meta">${escapeHtml(m.id)}</span>
              ${hintBadge}
            </div>
            <div class="inline-actions">
              <button class="btn btn-secondary btn-xs" data-member-tweak="${safeId}" aria-expanded="${expanded ? 'true' : 'false'}" type="button">${expanded ? '收起微调' : '微调触发'}</button>
              <button class="btn btn-secondary btn-xs" data-member-inspect="${safeId}" type="button">查看</button>
              <button class="btn btn-danger-ghost btn-xs" data-member-remove="${safeId}" type="button">移除</button>
            </div>
          </div>

          <div class="member-tweak-panel ${expanded ? '' : 'is-hidden'}" data-tweak-box="${safeId}">
            <div class="form-row-2">
              <div class="form-field">
                <label for="m-usewhen-${safeId}">何时优先用这个技能</label>
                <input type="text" id="m-usewhen-${safeId}" class="input-field" data-member-usewhen value="${escapeAttr(m.use_when || '')}" placeholder="例如：优化组件渲染性能时优先查阅">
              </div>
              <div class="form-field">
                <label for="m-note-${safeId}">给 AI 的场景补充提示</label>
                <input type="text" id="m-note-${safeId}" class="input-field" data-member-note value="${escapeAttr(m.note || '')}" placeholder="例如：本项目已升级 React 19">
              </div>
            </div>
            <details class="disclosure-panel">
              <summary class="disclosure-summary"><span>高级挂载方式</span><span class="muted-text">默认自动即可</span></summary>
              <div class="disclosure-body">
                <div class="form-field">
                  <label for="m-mount-${safeId}">同步时的挂载方式</label>
                  <select id="m-mount-${safeId}" class="input-field" data-member-mount>
                    <option value="auto" ${mount === 'auto' ? 'selected' : ''}>自动选择（推荐：纯文档合并，脚本技能独立运行）</option>
                    <option value="inline" ${mount === 'inline' ? 'selected' : ''}>合并到场景文档（仅限纯文档技能）</option>
                    <option value="stub" ${mount === 'stub' ? 'selected' : ''}>强制独立副本运行</option>
                  </select>
                </div>
              </div>
            </details>
            <div class="inline-actions" style="justify-content:flex-end;">
              <button class="btn btn-primary btn-xs" data-member-save="${safeId}" type="button">保存成员设置</button>
            </div>
          </div>
        </div>
      `;
    })
    .join('');

  container.querySelectorAll('[data-member-tweak]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const id = btn.getAttribute('data-member-tweak');
      if (state.expandedMembers.has(id)) state.expandedMembers.delete(id);
      else state.expandedMembers.add(id);
      renderSceneMembers(scene);
    });
  });

  container.querySelectorAll('[data-member-inspect]').forEach((btn) => {
    btn.addEventListener('click', () => openSkillDrawer(btn.getAttribute('data-member-inspect')));
  });

  container.querySelectorAll('[data-member-save]').forEach((btn) => {
    btn.addEventListener('click', () => saveSceneMemberRow(scene, btn.getAttribute('data-member-save')));
  });

  container.querySelectorAll('[data-member-remove]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const skillId = btn.getAttribute('data-member-remove');
      btn.disabled = true;
      try {
        await api(
          `/api/scenes/${encodeURIComponent(scene.id)}/skills/${encodeURIComponent(skillId)}?scope=${encodeURIComponent(scene.scope)}`,
          { method: 'DELETE' },
        );
        showToast(`已从“${scene.id}”移出 ${skillId}`, '', 'ok');
        await loadConfig();
        await fetchLibraryData();
        renderScenesView();
        await loadScenePreview(scene.key);
        await afterSafeMutation();
      } catch (err) {
        btn.disabled = false;
        handleApiError(err, '移除成员失败');
      }
    });
  });
}

async function saveSceneMemberRow(scene, skillId) {
  const row = document.querySelector(`.member-row[data-member-id="${CSS.escape(skillId)}"]`);
  if (!row) return;
  const mount = row.querySelector('[data-member-mount]')?.value || 'auto';
  const useWhen = row.querySelector('[data-member-usewhen]')?.value?.trim() || '';
  const note = row.querySelector('[data-member-note]')?.value?.trim() || '';

  try {
    await api(`/api/scenes/${encodeURIComponent(scene.id)}/skills`, {
      method: 'POST',
      body: {
        skill_id: skillId,
        scope: scene.scope,
        mount,
        use_when: useWhen || null,
        note: note || null,
      },
    });
    showToast(`已更新成员“${skillId}”的触发设置`, '', 'ok');
    await loadConfig();
    await fetchLibraryData();
    await loadScenePreview(scene.key);
    renderScenesView();
    await afterSafeMutation();
  } catch (err) {
    handleApiError(err, '更新成员设置失败');
  }
}

async function saveCurrentSceneMeta() {
  const selected = findSelectedScene();
  if (!selected) return;
  const description = document.getElementById('scene-desc-input').value.trim();
  const mode = document.getElementById('scene-mode-select').value;
  const notFor = document.getElementById('scene-notfor-input').value.trim();

  if (!description) {
    showToast('请填写“何时启用这组技能？”', '', 'warn');
    return;
  }
  if (charCount(description) > 1024) {
    showToast('场景描述超出 1,024 字上限', '请适当精简后再保存。', 'err');
    return;
  }

  const btn = document.getElementById('btn-save-scene');
  btn.disabled = true;
  try {
    await api(`/api/scenes/${encodeURIComponent(selected.id)}`, {
      method: 'PUT',
      body: {
        scope: selected.scope,
        description,
        mode,
        not_for: notFor,
      },
    });
    setSceneDirty(false);
    showToast(`已保存场景“${selected.id}”`, '', 'ok');
    await loadConfig();
    renderScenesView();
    await loadScenePreview(selected.key);
    await afterSafeMutation();
  } catch (err) {
    handleApiError(err, '保存场景失败');
  } finally {
    btn.disabled = false;
  }
}

async function loadScenePreview(sceneKey) {
  const { scope, id } = parseSceneKey(sceneKey);
  if (!id) return;

  const codeEl = document.getElementById('scene-preview-code');
  const sizeLabel = document.getElementById('scene-preview-size-label');
  const sizePill = document.getElementById('scene-preview-size-pill');
  const sizeBar = document.getElementById('scene-preview-size-bar');
  const progressbar = document.getElementById('scene-preview-progressbar');
  const warnBox = document.getElementById('scene-preview-warnings');
  const stubsBox = document.getElementById('scene-preview-stubs');

  codeEl.textContent = '正在生成文档预览…';
  warnBox.innerHTML = '';
  stubsBox.innerHTML = '';

  try {
    const env = await api(
      `/api/scenes/${encodeURIComponent(id)}/preview?scope=${encodeURIComponent(scope)}`,
      { allowErrorEnvelope: true },
    );

    if (!env.ok) {
      const human = humanizeError(env.errors[0]);
      warnBox.innerHTML = `
        <div class="notice-box notice-box--err">
          <strong>${escapeHtml(human.title)}</strong>：${escapeHtml(human.message)}
        </div>
      `;
      codeEl.textContent = '暂时无法生成预览，请根据上方提示调整成员设置。';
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
    if (sizePill) sizePill.textContent = `${kb} KB / ${maxKb} KB`;
    sizeBar.style.width = `${pct}%`;
    sizeBar.className = `progress-fill ${progressToneClass(pct)}`;
    if (progressbar) progressbar.setAttribute('aria-valuenow', String(Math.round(pct)));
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
          <strong>伴随独立运行的技能（${stubs.length} 个）：</strong>
          <div class="pill-group" style="margin-top:6px;">
            ${stubs
              .map(
                (st) =>
                  `<span class="badge badge-yellow">${escapeHtml(typeof st === 'string' ? st : st.artifact_name || st.skill_id)}</span>`,
              )
              .join('')}
          </div>
        </div>
      `;
    }

    const selected = findSelectedScene();
    if (selected && selected.key === sceneKey) {
      renderSceneMembers(selected);
    }
  } catch (err) {
    codeEl.textContent = `预览加载失败：${err.message}`;
  }
}

function openCreateSceneModal() {
  const hasProject = Boolean(state.config?.has_project);
  openModal({
    title: '新建场景分组',
    bodyHtml: `
      <form id="create-scene-form" class="form-stack">
        <div class="form-row-2">
          <div class="form-field">
            <label for="new-scene-id">场景标识名</label>
            <input type="text" id="new-scene-id" class="input-field mono" required maxlength="58" placeholder="例如：ui-polish、product-design">
            <span class="field-hint">仅用小写字母、数字和单连字符。</span>
          </div>
          <div class="form-field">
            <label for="new-scene-scope">适用范围</label>
            <select id="new-scene-scope" class="input-field">
              <option value="global">全局（所有项目可用）</option>
              <option value="project" ${hasProject ? '' : 'disabled'}>当前项目${hasProject ? '' : '（未初始化项目配置）'}</option>
            </select>
          </div>
        </div>
        <div class="form-field">
          <label for="new-scene-desc">何时启用这组技能？</label>
          <textarea id="new-scene-desc" class="textarea-input" rows="3" required placeholder="用一两句话描述什么任务适合启用这个场景，核心词请尽量靠前…"></textarea>
        </div>
      </form>
    `,
    footerHtml: `
      <button class="btn btn-secondary" data-modal-close type="button">取消</button>
      <button class="btn btn-primary" id="btn-submit-create-scene" type="button">创建场景</button>
    `,
    onOpen: () => {
      const submit = async () => {
        const id = document.getElementById('new-scene-id').value.trim();
        const scope = document.getElementById('new-scene-scope').value;
        const description = document.getElementById('new-scene-desc').value.trim();

        if (!SCENE_ID_RE.test(id) || id.length > 58) {
          showToast('场景标识名格式不正确', '请仅使用小写字母、数字和连字符。', 'warn');
          return;
        }
        if (!description) {
          showToast('请填写“何时启用这组技能？”', '', 'warn');
          return;
        }

        const btn = document.getElementById('btn-submit-create-scene');
        btn.disabled = true;
        try {
          await api('/api/scenes', {
            method: 'POST',
            body: { id, description, mode: 'explicit', scope },
          });
          closeModal();
          showToast(`已新建场景“${id}”`, '现在可以往里面添加技能了。', 'ok');
          state.selectedSceneKey = makeSceneKey(scope, id);
          await loadScenes(state.selectedSceneKey);
          await afterSafeMutation();
        } catch (err) {
          btn.disabled = false;
          handleApiError(err, '新建场景失败');
        }
      };

      document.getElementById('create-scene-form')?.addEventListener('submit', submit);
      document.getElementById('btn-submit-create-scene')?.addEventListener('click', submit);
    },
  });
}

function openDeleteSceneModal(scene) {
  openModal({
    title: `删除场景“${scene.id}”`,
    bodyHtml: `
      <div class="notice-box notice-box--warn">
        删除场景分组不会删掉本地技能库里的技能本体；系统也会自动保留一份历史快照，随时可以恢复。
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
          await api(
            `/api/scenes/${encodeURIComponent(scene.id)}?scope=${encodeURIComponent(scene.scope)}`,
            { method: 'DELETE' },
          );
          closeModal();
          setSceneDirty(false);
          state.selectedSceneKey = null;
          showToast(`已删除场景“${scene.id}”`, '', 'ok');
          await loadScenes();
          await afterSafeMutation();
        } catch (err) {
          btn.disabled = false;
          handleApiError(err, '删除场景失败');
        }
      });
    },
  });
}

function openAddMemberToSceneModal(scene) {
  const existingIds = new Set((scene.skills || []).map((m) => m.id));
  const available = state.library.filter((s) => !existingIds.has(s.id));

  if (available.length === 0) {
    showToast('没有可添加的技能', '技能库中的技能已全部在该场景中，或技能库为空。', 'warn');
    return;
  }

  openModal({
    title: `向“${scene.id}”添加技能`,
    wide: true,
    bodyHtml: `
      <div class="form-stack">
        <div class="search-field">
          <label for="picker-search-input" class="sr-only">搜索要添加的技能</label>
          <input type="search" id="picker-search-input" class="input-plain" placeholder="搜索技能名称或简介…">
        </div>
        <div id="picker-skill-list" style="max-height:360px; overflow-y:auto;"></div>
      </div>
    `,
    footerHtml: '<button class="btn btn-secondary" data-modal-close type="button">完成</button>',
    onOpen: () => {
      const searchInput = document.getElementById('picker-search-input');
      const listEl = document.getElementById('picker-skill-list');

      const renderList = () => {
        const q = searchInput.value.trim().toLowerCase();
        const items = available.filter(
          (s) =>
            !existingIds.has(s.id) &&
            (!q || `${s.id} ${s.name} ${s.description || ''} ${s.note || ''}`.toLowerCase().includes(q)),
        );
        if (items.length === 0) {
          listEl.innerHTML = '<div class="empty-inline">没有匹配的技能</div>';
          return;
        }
        listEl.innerHTML = items
          .map(
            (s) => `
            <div class="scan-item-row">
              <div style="min-width:0; flex:1;">
                <div class="inline-actions" style="margin-bottom:4px;">
                  <strong>${escapeHtml(s.name || s.id)}</strong>
                  ${renderHumanSecondaryBadge(s)}
                </div>
                <div class="muted-text">${escapeHtml(s.description || '暂无简介')}</div>
              </div>
              <button class="btn btn-primary btn-xs" data-pick-add="${escapeAttr(s.id)}" type="button">添加</button>
            </div>
          `,
          )
          .join('');

        listEl.querySelectorAll('[data-pick-add]').forEach((btn) => {
          btn.addEventListener('click', async () => {
            const skillId = btn.getAttribute('data-pick-add');
            btn.disabled = true;
            btn.textContent = '添加中…';
            try {
              await api(`/api/scenes/${encodeURIComponent(scene.id)}/skills`, {
                method: 'POST',
                body: { skill_id: skillId, scope: scene.scope, mount: 'auto' },
              });
              existingIds.add(skillId);
              showToast(`已将 ${skillId} 加入“${scene.id}”`, '', 'ok');
              renderList();
              await loadConfig();
              await fetchLibraryData();
              renderScenesView();
              await loadScenePreview(scene.key);
              await afterSafeMutation();
            } catch (err) {
              btn.disabled = false;
              btn.textContent = '重试';
              handleApiError(err, '添加技能失败');
            }
          });
        });
      };

      searchInput.addEventListener('input', renderList);
      renderList();
    },
  });
}

// ============================================================================
// VIEW 3: SYNC TO AI TOOLS & SNAPSHOT RESTORE
// ============================================================================

async function loadSyncView() {
  await Promise.all([loadToolsCatalog(), loadConfig(), loadSnapshots(), refreshSyncStatus()]);
  renderDeployControls();
}

const MAX_MAIN_EXTRA_DETECTED = 5;

function getMainVisibleTools(allTools) {
  const selectedAndDetected = [];
  const selectedOnly = [];
  const detectedOnly = [];

  for (const t of allTools) {
    const isSel = state.deployTargets.has(t.key);
    const isDet = Boolean(t.detected);
    if (isSel && isDet) selectedAndDetected.push(t);
    else if (isSel) selectedOnly.push(t);
    else if (isDet) detectedOnly.push(t);
  }

  const extraDetected = detectedOnly.slice(0, MAX_MAIN_EXTRA_DETECTED);
  const hiddenDetectedCount = Math.max(0, detectedOnly.length - MAX_MAIN_EXTRA_DETECTED);
  const combined = [...selectedAndDetected, ...selectedOnly, ...extraDetected];
  if (combined.length > 0) {
    return { visible: combined, hiddenDetectedCount };
  }

  // Fallback to 5 popular defaults when nothing is selected or detected
  const fallbackKeys = new Set(TOP5_TOOLS.map((t) => t.key));
  const fallback = allTools.filter((t) => fallbackKeys.has(t.key));
  return {
    visible: fallback.length > 0 ? fallback : allTools.slice(0, 5),
    hiddenDetectedCount: 0,
  };
}

function formatToolChipPathHint(tool) {
  const globalDir = tool.global_display_dir || formatToolGlobalDir(tool.global_skills_dir);
  const projectDir = tool.project_skills_dir || '';
  if (state.deployScope === 'global' || !projectDir) {
    if (!projectDir && state.deployScope !== 'global') {
      return `仅全局 · ${globalDir}`;
    }
    return globalDir;
  }
  return `${projectDir}${tool.supports_shared_agents_dir ? ' · 共用目录' : ''}`;
}

function updateTargetsSaveBar() {
  const bar = document.getElementById('deploy-targets-save-bar');
  const note = document.getElementById('deploy-targets-save-note');
  const saveBtn = document.getElementById('btn-save-default-targets');
  if (!bar || !note || !saveBtn) return;

  const modified = areTargetsModifiedFromPersisted();
  const emptySelection = state.deployTargets.size === 0;
  bar.classList.toggle('is-hidden', !modified && !emptySelection);

  const scopeLabel = getTargetPersistScope() === 'project' ? '当前项目默认列表' : '全局默认同步列表';
  if (emptySelection) {
    note.textContent = '请至少选择 1 个 AI 工具，再保存或同步。';
    saveBtn.disabled = true;
  } else {
    note.textContent = `已调整为 ${state.deployTargets.size} 个同步目标，可保存为${scopeLabel}，下次打开自动记住。`;
    saveBtn.disabled = false;
  }
}

async function saveTargetsForCurrentScope(targetKeys, opts = {}) {
  const keys = Array.isArray(targetKeys) ? targetKeys.filter(Boolean) : [];
  if (keys.length === 0) {
    showToast('请至少选择一个 AI 工具', '', 'warn');
    return false;
  }
  const scope = getTargetPersistScope();
  try {
    const env = await api('/api/tools/targets', {
      method: 'PUT',
      body: { scope, targets: keys },
    });
    const saved = Array.isArray(env.data?.targets) ? env.data.targets : keys;
    state.deployTargets = new Set(saved);
    state.deployTargetsInitialized = true;
    resetTakeoverConfirmation();
    await Promise.all([loadToolsCatalog(), loadConfig(), refreshSyncStatus()]);
    if (state.activeView === 'sync') {
      renderDeployControls();
      await loadSnapshots();
    }
    if (!opts.silentToast) {
      const scopeText = scope === 'project' ? '当前项目' : '全局';
      showToast(
        `已保存${scopeText}默认同步工具（${saved.length} 个）`,
        '后续打开页面与一键同步都会自动使用这组 AI 工具。',
        'ok',
      );
    }
    return true;
  } catch (err) {
    handleApiError(err, '保存默认同步列表失败');
    return false;
  }
}

function matchesToolSearch(tool, rawQuery) {
  const q = String(rawQuery || '').trim().toLowerCase();
  if (!q) return true;
  const aliases = TOOL_SEARCH_ALIASES[tool.key] || [];
  const catLabel = TOOL_CATEGORY_LABELS[tool.category] || '';
  const hay = [
    tool.display_name,
    tool.key,
    tool.global_display_dir,
    tool.global_skills_dir,
    tool.project_skills_dir,
    catLabel,
    tool.category === 'assistant' ? 'assistant lobster 龙虾 个人助手' : 'coding 编程',
    ...aliases,
  ]
    .filter(Boolean)
    .join(' ')
    .toLowerCase();
  return hay.includes(q);
}

async function openToolPickerModal(initialCategory = 'all') {
  await loadToolsCatalog();
  const draftSelected = new Set(state.deployTargets);
  const validCategories = new Set(['all', 'detected', 'coding', 'assistant', 'custom']);
  let activeCategory =
    typeof initialCategory === 'string' && validCategories.has(initialCategory)
      ? initialCategory
      : 'all';
  let searchQuery = '';
  let customPanelOpen = false;
  let pendingDeleteKey = null;
  let keyManuallyEdited = false;

  const scopeLabel = getTargetPersistScope() === 'project' ? '当前项目' : '全局';

  openModal({
    title: '选择要同步的 AI 工具',
    wide: true,
    splitFooter: true,
    bodyHtml: `
      <div class="tool-picker-shell">
        <div class="tool-picker-toolbar">
          <div class="search-field">
            <svg class="search-field-icon" width="16" height="16" viewBox="0 0 20 20" fill="none" aria-hidden="true">
              <circle cx="9" cy="9" r="5.5" stroke="currentColor" stroke-width="1.8"/>
              <path d="M13.2 13.2L17 17" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>
            </svg>
            <label for="tool-picker-search" class="sr-only">搜索 AI 工具名称、别名或路径</label>
            <input
              type="search"
              id="tool-picker-search"
              class="input-plain"
              placeholder="搜索工具名、别名（如 cursor / windsurf / 龙虾）或目录路径…"
              autocomplete="off"
            >
          </div>
          <button class="btn btn-secondary btn-sm" id="btn-toggle-custom-tool-form" type="button" aria-expanded="false">+ 添加自定义目录</button>
        </div>

        <div class="tool-picker-cats" id="tool-picker-cats" role="group" aria-label="按工具分类筛选"></div>

        <div class="tool-picker-custom-panel is-hidden" id="custom-tool-form-panel">
          <div class="tool-picker-custom-head">
            <h3 class="tool-picker-custom-title">添加自定义 AI 工具目录</h3>
            <button class="btn-link" id="btn-cancel-custom-tool-form" type="button">收起</button>
          </div>
          <form id="custom-tool-form" class="form-stack">
            <div class="form-row-2">
              <div class="form-field">
                <label for="custom-tool-name">工具展示名称</label>
                <input type="text" id="custom-tool-name" class="input-field" placeholder="例如：My Local Agent" required>
              </div>
              <div class="form-field">
                <label for="custom-tool-key">唯一标识（小写字母与连字符）</label>
                <input type="text" id="custom-tool-key" class="input-field mono" maxlength="64" placeholder="例如：my-local-agent" required>
              </div>
            </div>
            <div class="form-row-2">
              <div class="form-field">
                <label for="custom-tool-global-dir">全局技能目录（必填）</label>
                <input type="text" id="custom-tool-global-dir" class="input-field mono" placeholder="例如：~/.my-agent/skills" required>
              </div>
              <div class="form-field">
                <label for="custom-tool-project-dir">项目内技能目录（可选）</label>
                <input type="text" id="custom-tool-project-dir" class="input-field mono" placeholder="例如：.my-agent/skills">
              </div>
            </div>
            <div class="inline-actions" style="justify-content:space-between; flex-wrap:wrap;">
              <label class="checkbox-inline" for="custom-tool-copy-only">
                <input type="checkbox" id="custom-tool-copy-only">
                <span>仅使用物理文件复制（适合不支持快捷方式的工具）</span>
              </label>
              <button class="btn btn-primary btn-sm" id="btn-submit-custom-tool" type="submit">保存自定义工具并勾选</button>
            </div>
          </form>
        </div>

        <div class="tool-picker-list" id="tool-picker-list" role="region" aria-label="支持的 AI 工具列表"></div>
      </div>
    `,
    footerHtml: `
      <span class="muted-text tabular" id="tool-picker-footer-summary">已选 ${draftSelected.size} 个 AI 工具（保存到${escapeHtml(scopeLabel)}默认列表）</span>
      <div class="inline-actions">
        <button class="btn btn-secondary" data-modal-close type="button">取消</button>
        <button class="btn btn-primary" id="btn-tool-picker-save" type="button">保存同步工具 (${draftSelected.size})</button>
      </div>
    `,
    onOpen: () => {
      const searchEl = document.getElementById('tool-picker-search');
      const toggleCustomBtn = document.getElementById('btn-toggle-custom-tool-form');
      const cancelCustomBtn = document.getElementById('btn-cancel-custom-tool-form');
      const customPanel = document.getElementById('custom-tool-form-panel');
      const customForm = document.getElementById('custom-tool-form');
      const customNameInput = document.getElementById('custom-tool-name');
      const customKeyInput = document.getElementById('custom-tool-key');
      const customGlobalInput = document.getElementById('custom-tool-global-dir');
      const customProjectInput = document.getElementById('custom-tool-project-dir');
      const customCopyOnly = document.getElementById('custom-tool-copy-only');
      const saveBtn = document.getElementById('btn-tool-picker-save');

      const setCustomPanelOpen = (open) => {
        customPanelOpen = Boolean(open);
        customPanel.classList.toggle('is-hidden', !customPanelOpen);
        toggleCustomBtn.setAttribute('aria-expanded', customPanelOpen ? 'true' : 'false');
        toggleCustomBtn.textContent = customPanelOpen ? '收起自定义表单' : '+ 添加自定义目录';
        if (customPanelOpen) {
          customNameInput.focus();
        }
      };

      const updateFooter = () => {
        const count = draftSelected.size;
        const summaryEl = document.getElementById('tool-picker-footer-summary');
        if (summaryEl) {
          summaryEl.textContent =
            count === 0
              ? '请至少勾选 1 个 AI 工具'
              : `已选 ${count} 个 AI 工具（将保存为${scopeLabel}默认同步列表）`;
        }
        if (saveBtn) {
          saveBtn.disabled = count === 0;
          saveBtn.textContent = `保存同步工具 (${count})`;
        }
      };

      const renderCategories = (allTools) => {
        const counts = {
          all: allTools.length,
          detected: allTools.filter((t) => t.detected).length,
          coding: allTools.filter((t) => !t.is_custom && t.category === 'coding').length,
          assistant: allTools.filter((t) => !t.is_custom && t.category === 'assistant').length,
          custom: allTools.filter((t) => t.is_custom || t.category === 'custom').length,
        };
        const tabs = [
          { id: 'all', label: '全部', count: counts.all },
          { id: 'detected', label: '本机已安装', count: counts.detected },
          { id: 'coding', label: '编程工具', count: counts.coding },
          { id: 'assistant', label: '个人助手', count: counts.assistant },
          { id: 'custom', label: '自定义', count: counts.custom },
        ];
        const catsEl = document.getElementById('tool-picker-cats');
        catsEl.innerHTML = tabs
          .map(
            (tab) => `
              <button
                class="cat-pill-btn ${activeCategory === tab.id ? 'is-active' : ''}"
                data-picker-cat="${tab.id}"
                aria-pressed="${activeCategory === tab.id ? 'true' : 'false'}"
                type="button"
              >
                <span>${tab.label}</span>
                <span class="cat-pill-count">${tab.count}</span>
              </button>
            `,
          )
          .join('');
        catsEl.querySelectorAll('[data-picker-cat]').forEach((btn) => {
          btn.addEventListener('click', () => {
            activeCategory = btn.getAttribute('data-picker-cat') || 'all';
            pendingDeleteKey = null;
            renderPicker();
          });
        });
      };

      const renderPicker = () => {
        const allTools = getAllCatalogTools();
        renderCategories(allTools);
        updateFooter();

        const filtered = allTools.filter((t) => {
          if (activeCategory === 'detected' && !t.detected) return false;
          if (activeCategory === 'coding' && (t.is_custom || t.category !== 'coding')) return false;
          if (activeCategory === 'assistant' && (t.is_custom || t.category !== 'assistant')) return false;
          if (activeCategory === 'custom' && !(t.is_custom || t.category === 'custom')) return false;
          return matchesToolSearch(t, searchQuery);
        });

        // Sort detected & selected near top when browsing without search query
        const sorted = [...filtered].sort((a, b) => {
          if (searchQuery.trim()) return 0;
          const score = (item) =>
            (draftSelected.has(item.key) ? 2 : 0) + (item.detected ? 1 : 0);
          return score(b) - score(a);
        });

        const listEl = document.getElementById('tool-picker-list');
        if (sorted.length === 0) {
          listEl.innerHTML = `
            <div class="empty-inline">
              ${
                activeCategory === 'custom'
                  ? '尚未添加自定义工具目录，点击上方“+ 添加自定义目录”即可注册任意本地路径。'
                  : '没有匹配到符合条件的 AI 工具，试试换个名称或点击上方“+ 添加自定义目录”。'
              }
            </div>
          `;
          return;
        }

        listEl.innerHTML = sorted
          .map((t) => {
            const checked = draftSelected.has(t.key);
            const safeKey = escapeAttr(t.key);
            const catText = t.is_custom
              ? '自定义'
              : TOOL_CATEGORY_LABELS[t.category] || '编程工具';
            const detectedPill = t.detected
              ? '<span class="tool-pill tool-pill--detected"><span class="tool-dot" aria-hidden="true"></span>本机已安装</span>'
              : '';
            const customPill = t.is_custom
              ? '<span class="tool-pill tool-pill--custom">自定义</span>'
              : `<span class="tool-pill tool-pill--cat">${escapeHtml(catText)}</span>`;
            const copyPill = !t.supports_symlink
              ? '<span class="tool-pill tool-pill--cat" title="此工具不支持符号链接，同步时自动复制完整文件">物理复制</span>'
              : '';
            const projPathHtml = t.project_skills_dir
              ? `<span>项目：${escapeHtml(t.project_skills_dir)}${t.supports_shared_agents_dir ? ' · 共用目录' : ''}</span>`
              : '<span>仅全局目录</span>';

            const deleteHtml = t.is_custom
              ? pendingDeleteKey === t.key
                ? `
                  <div class="tool-picker-row-actions">
                    <button class="btn btn-danger btn-xs" data-confirm-del-custom="${safeKey}" type="button">确认删除</button>
                    <button class="btn btn-secondary btn-xs" data-cancel-del-custom type="button">取消</button>
                  </div>
                `
                : `
                  <div class="tool-picker-row-actions">
                    <button class="btn btn-danger-ghost btn-xs" data-del-custom="${safeKey}" type="button">删除</button>
                  </div>
                `
              : '';

            return `
              <div class="tool-picker-row ${checked ? 'is-selected' : ''}">
                <label class="tool-picker-row-label">
                  <input type="checkbox" data-picker-key="${safeKey}" ${checked ? 'checked' : ''}>
                  <div class="tool-picker-row-main">
                    <div class="tool-picker-row-top">
                      <span class="tool-picker-row-name">${escapeHtml(t.display_name)}</span>
                      <span class="mono-meta">${escapeHtml(t.key)}</span>
                      ${detectedPill}
                      ${customPill}
                      ${copyPill}
                    </div>
                    <div class="tool-picker-row-paths">
                      <span>全局：${escapeHtml(t.global_display_dir || formatToolGlobalDir(t.global_skills_dir))}</span>
                      ${projPathHtml}
                    </div>
                  </div>
                </label>
                ${deleteHtml}
              </div>
            `;
          })
          .join('');

        listEl.querySelectorAll('[data-picker-key]').forEach((chk) => {
          chk.addEventListener('change', () => {
            const key = chk.getAttribute('data-picker-key');
            if (!key) return;
            if (chk.checked) draftSelected.add(key);
            else draftSelected.delete(key);
            chk.closest('.tool-picker-row')?.classList.toggle('is-selected', chk.checked);
            updateFooter();
          });
        });

        listEl.querySelectorAll('[data-del-custom]').forEach((btn) => {
          btn.addEventListener('click', (e) => {
            e.preventDefault();
            e.stopPropagation();
            pendingDeleteKey = btn.getAttribute('data-del-custom');
            renderPicker();
          });
        });

        listEl.querySelectorAll('[data-cancel-del-custom]').forEach((btn) => {
          btn.addEventListener('click', (e) => {
            e.preventDefault();
            e.stopPropagation();
            pendingDeleteKey = null;
            renderPicker();
          });
        });

        listEl.querySelectorAll('[data-confirm-del-custom]').forEach((btn) => {
          btn.addEventListener('click', async (e) => {
            e.preventDefault();
            e.stopPropagation();
            const key = btn.getAttribute('data-confirm-del-custom');
            if (!key) return;
            btn.disabled = true;
            btn.textContent = '删除中…';
            try {
              await api(`/api/tools/custom/${encodeURIComponent(key)}`, { method: 'DELETE' });
              draftSelected.delete(key);
              state.deployTargets.delete(key);
              pendingDeleteKey = null;
              await Promise.all([loadToolsCatalog(), loadConfig(), refreshSyncStatus()]);
              if (state.activeView === 'sync') renderDeployControls();
              showToast(`已移除自定义工具「${key}」`, '', 'ok');
              renderPicker();
            } catch (err) {
              btn.disabled = false;
              btn.textContent = '确认删除';
              handleApiError(err, '删除自定义工具失败');
            }
          });
        });
      };

      toggleCustomBtn?.addEventListener('click', () => setCustomPanelOpen(!customPanelOpen));
      cancelCustomBtn?.addEventListener('click', () => setCustomPanelOpen(false));

      customNameInput?.addEventListener('input', () => {
        if (!keyManuallyEdited) {
          customKeyInput.value = slugifyToolKey(customNameInput.value);
        }
      });
      customKeyInput?.addEventListener('input', () => {
        keyManuallyEdited = customKeyInput.value.trim().length > 0;
      });

      customForm?.addEventListener('submit', async (e) => {
        e.preventDefault();
        const displayName = customNameInput.value.trim();
        const key = customKeyInput.value.trim().toLowerCase();
        const globalDir = customGlobalInput.value.trim();
        const projectDir = customProjectInput.value.trim();
        const supportsSymlink = !Boolean(customCopyOnly.checked);

        if (!displayName) {
          showToast('请填写工具展示名称', '', 'warn');
          customNameInput.focus();
          return;
        }
        if (!SCENE_ID_RE.test(key) || key.length > 64) {
          showToast('唯一标识格式不正确', '请仅使用小写字母、数字和单连字符，例如 my-agent。', 'warn');
          customKeyInput.focus();
          return;
        }
        if (!globalDir) {
          showToast('请填写全局技能目录路径', '例如 ~/.my-agent/skills 或绝对路径。', 'warn');
          customGlobalInput.focus();
          return;
        }

        const submitBtn = document.getElementById('btn-submit-custom-tool');
        submitBtn.disabled = true;
        submitBtn.textContent = '保存中…';
        try {
          const payload = {
            key,
            display_name: displayName,
            global_skills_dir: globalDir,
            category: 'custom',
            supports_symlink: supportsSymlink,
          };
          if (projectDir) payload.project_skills_dir = projectDir;

          const res = await api('/api/tools/custom', {
            method: 'POST',
            body: payload,
          });
          const createdKey = res.data?.key || key;
          draftSelected.add(createdKey);
          await Promise.all([loadToolsCatalog(), loadConfig()]);

          customForm.reset();
          keyManuallyEdited = false;
          setCustomPanelOpen(false);
          searchQuery = '';
          if (searchEl) searchEl.value = '';
          activeCategory = 'all';
          showToast(`已添加自定义工具「${displayName}」并加入选中列表`, '点击右下角“保存同步工具”即可持久生效。', 'ok');
          renderPicker();
        } catch (err) {
          handleApiError(err, '添加自定义工具失败');
        } finally {
          submitBtn.disabled = false;
          submitBtn.textContent = '保存自定义工具并勾选';
        }
      });

      searchEl?.addEventListener('input', () => {
        searchQuery = searchEl.value;
        pendingDeleteKey = null;
        renderPicker();
      });

      saveBtn?.addEventListener('click', async () => {
        if (draftSelected.size === 0) return;
        saveBtn.disabled = true;
        saveBtn.textContent = '保存中…';
        const ok = await saveTargetsForCurrentScope(Array.from(draftSelected));
        if (ok) {
          closeModal();
        } else {
          updateFooter();
        }
      });

      renderPicker();
    },
  });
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
      confirmLabel.textContent = `我已核对下方待清理清单（共 ${state.deploy.takeoverPreviewCount} 项旧快捷方式或未托管目录，原有文件夹会先自动备份），确认执行接管同步`;
    } else {
      confirmBar.classList.add('is-hidden');
      confirmChk.checked = false;
    }
  }

  if (applyBtn) {
    applyBtn.textContent = state.deploy.takeover ? '执行全量接管并同步' : '同步到所选 AI 工具';
  }
}

function renderDeployControls() {
  const allTools = getAllCatalogTools();
  const { visible: visibleTools, hiddenDetectedCount } = getMainVisibleTools(allTools);
  const detectedCount =
    state.toolsCatalog?.detected_count ?? allTools.filter((t) => t.detected).length;
  const customCount =
    state.toolsCatalog?.custom_total ?? allTools.filter((t) => t.is_custom).length;
  const totalSupported = state.toolsCatalog?.total ?? allTools.length;

  const summaryEl = document.getElementById('deploy-targets-summary');
  if (summaryEl) {
    const customPart = customCount > 0 ? `（含 ${customCount} 个自定义）` : '';
    summaryEl.textContent = `已选 ${state.deployTargets.size} 个 · 本机检测到 ${detectedCount} 个 · 共支持 ${totalSupported} 个工具${customPart}`;
  }

  const selectDetBtn = document.getElementById('btn-select-detected-tools');
  if (selectDetBtn) {
    selectDetBtn.classList.toggle('is-hidden', detectedCount === 0 || detectedCount > 10);
  }

  const listEl = document.getElementById('deploy-targets-list');
  const overflowChipHtml =
    hiddenDetectedCount > 0
      ? `
        <button class="target-chip target-chip--more" id="btn-more-detected-tools" type="button">
          <div class="target-chip-body">
            <div class="target-chip-head">
              <span class="target-chip-title tabular">+ 还有 ${hiddenDetectedCount} 个本机已检测工具</span>
            </div>
            <div class="target-chip-path">点击打开「本机已安装」列表按需勾选</div>
          </div>
        </button>
      `
      : '';

  listEl.innerHTML =
    visibleTools
      .map((t) => {
        const checked = state.deployTargets.has(t.key);
        const displayName = t.display_name || humanizeToolName(t.key);
        const pathHint = formatToolChipPathHint(t);
        const pillHtml = t.detected
          ? '<span class="tool-pill tool-pill--detected"><span class="tool-dot" aria-hidden="true"></span>本机已安装</span>'
          : t.is_custom
            ? '<span class="tool-pill tool-pill--custom">自定义</span>'
            : '';
        return `
          <label class="target-chip ${checked ? 'is-checked' : ''}">
            <input type="checkbox" data-deploy-target="${escapeAttr(t.key)}" ${checked ? 'checked' : ''}>
            <div class="target-chip-body">
              <div class="target-chip-head">
                <span class="target-chip-title">${escapeHtml(displayName)}</span>
                ${pillHtml}
              </div>
              <div class="target-chip-path" title="${escapeAttr(pathHint)}">${escapeHtml(pathHint)}</div>
            </div>
          </label>
        `;
      })
      .join('') + overflowChipHtml;

  document.getElementById('btn-more-detected-tools')?.addEventListener('click', () => {
    openToolPickerModal('detected');
  });

  listEl.querySelectorAll('[data-deploy-target]').forEach((input) => {
    input.addEventListener('change', () => {
      const key = input.getAttribute('data-deploy-target');
      if (input.checked) state.deployTargets.add(key);
      else state.deployTargets.delete(key);
      input.closest('.target-chip')?.classList.toggle('is-checked', input.checked);
      if (summaryEl) {
        const customPart = customCount > 0 ? `（含 ${customCount} 个自定义）` : '';
        summaryEl.textContent = `已选 ${state.deployTargets.size} 个 · 本机检测到 ${detectedCount} 个 · 共支持 ${totalSupported} 个工具${customPart}`;
      }
      resetTakeoverConfirmation();
      updateTargetsSaveBar();
    });
  });

  updateTargetsSaveBar();

  const hasProject = Boolean(state.config?.has_project);
  const proj = state.config?.project;
  const noteEl = document.getElementById('strategy-status-note');
  const gitSel = document.getElementById('strategy-git-select');
  const agentsSel = document.getElementById('strategy-agents-select');
  const saveBtn = document.getElementById('btn-save-strategy');

  if (hasProject && proj) {
    noteEl.textContent = `当前项目：${proj.project || state.config.project_root || ''}`;
    gitSel.value = proj.git_strategy || 'local-exclude';
    agentsSel.value = proj.agents_md || 'off';
    gitSel.disabled = false;
    agentsSel.disabled = false;
    saveBtn.disabled = false;
  } else {
    noteEl.textContent = '当前目录尚未配置项目技能（仅使用全局同步）';
    gitSel.disabled = true;
    agentsSel.disabled = true;
    saveBtn.disabled = true;
  }

  syncTakeoverUi();
}

async function saveProjectStrategy() {
  const gitStrategy = document.getElementById('strategy-git-select').value;
  const agentsMd = document.getElementById('strategy-agents-select').value;
  const btn = document.getElementById('btn-save-strategy');
  btn.disabled = true;
  try {
    await api('/api/project/strategy', {
      method: 'POST',
      body: { git_strategy: gitStrategy, agents_md: agentsMd },
    });
    showToast('已保存项目协作设置', '', 'ok');
    await loadConfig();
    renderDeployControls();
    await refreshSyncStatus();
  } catch (err) {
    handleApiError(err, '保存项目设置失败');
  } finally {
    btn.disabled = false;
  }
}

function openCleanConfirmModal() {
  const targets = Array.from(state.deployTargets);
  if (targets.length === 0) {
    showToast('请先选择至少一个 AI 工具', '', 'warn');
    return;
  }
  const scopeText =
    state.deployScope === 'global'
      ? '仅全局目录'
      : state.deployScope === 'project'
        ? '仅当前项目目录'
        : '全局与当前项目目录';
  const toolsText = targets.map(humanizeToolName).join('、');

  openModal({
    title: '确认清理已同步的宿主目录？',
    bodyHtml: `
      <div class="form-stack">
        <div class="notice-box notice-box--warn">
          将从 <strong>${escapeHtml(toolsText)}</strong>（${escapeHtml(scopeText)}）移除由 SkillScene 写入的受管文件。本机技能库与你原本的个人文件都不会受影响，且会自动创建一份恢复快照。
        </div>
        <label class="checkbox-inline" for="confirm-clean-exec-chk">
          <input type="checkbox" id="confirm-clean-exec-chk">
          <span>我已确认清理上述 AI 工具中的受管技能目录</span>
        </label>
      </div>
    `,
    footerHtml: `
      <button class="btn btn-secondary" data-modal-close type="button">取消</button>
      <button class="btn btn-danger" id="btn-modal-exec-clean" disabled type="button">确认清理</button>
    `,
    onOpen: () => {
      const chk = document.getElementById('confirm-clean-exec-chk');
      const btn = document.getElementById('btn-modal-exec-clean');
      chk.addEventListener('change', () => {
        btn.disabled = !chk.checked;
      });
      btn.addEventListener('click', () => {
        closeModal();
        runDeployOp('clean', false);
      });
    },
  });
}

async function runDeployOp(kind, dryRun, opts = {}) {
  const targets = Array.from(state.deployTargets);
  if (targets.length === 0) {
    showToast('请至少选择一个 AI 工具', '', 'warn');
    return;
  }

  const shared = Boolean(document.getElementById('flag-shared')?.checked);
  const force = Boolean(document.getElementById('flag-force')?.checked);
  const allowDowngrade = Boolean(document.getElementById('flag-downgrade')?.checked);
  const takeover = Boolean(state.deploy.takeover);

  // Takeover requires preview + explicit acknowledgement before applying
  if (kind === 'compile' && !dryRun && takeover && !opts.bypassTakeoverGate) {
    const key = currentTakeoverKey();
    if (state.deploy.takeoverPreviewKey !== key) {
      openModal({
        title: '全量接管前请先预览清理清单',
        bodyHtml: `
          <div class="notice-box notice-box--warn">
            你已开启“接管并清理旧技能目录”，此操作会清理所选工具目录中不属于 SkillScene 的旧快捷方式与文件夹（原有文件夹会先自动备份，系统目录自动跳过）。请先预览待清理清单再确认执行。
          </div>
        `,
        footerHtml: `
          <button class="btn btn-secondary" data-modal-close type="button">取消</button>
          <button class="btn btn-primary" id="btn-modal-run-takeover-preview" type="button">先预览待清理清单</button>
        `,
        onOpen: () => {
          document.getElementById('btn-modal-run-takeover-preview')?.addEventListener('click', () => {
            closeModal();
            runDeployOp('compile', true);
          });
        },
      });
      return;
    }

    if (state.deploy.takeoverPreviewCount > 0 && !state.deploy.takeoverConfirmed) {
      showToast(
        '请先勾选接管清理确认框',
        `本次接管将清理 ${state.deploy.takeoverPreviewCount} 项旧条目，核对清单并勾选确认后再执行。`,
        'warn',
        5500,
      );
      document.getElementById('flag-takeover-confirm')?.focus();
      return;
    }
  }

  const guardrailBox = document.getElementById('deploy-guardrail-box');
  guardrailBox.classList.add('is-hidden');
  guardrailBox.innerHTML = '';

  const diffBody = document.getElementById('deploy-diff-body');
  diffBody.innerHTML = `<div class="empty-inline">正在${dryRun ? '生成变更预览' : kind === 'compile' ? '同步到 AI 工具' : '清理宿主目录'}…</div>`;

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
      diffBody.innerHTML = '<div class="empty-inline">操作已暂停，请查看上方的确认提示。</div>';
      return;
    }

    const report = env.data || {};
    state.deployLastResult = { kind, dry_run: dryRun, report, env };

    if (kind === 'compile' && takeover) {
      const takeoverCount = Array.isArray(report.takeover_removed) ? report.takeover_removed.length : 0;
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

    if (!dryRun) {
      showToast(
        kind === 'compile' ? '已同步到所选 AI 工具' : '宿主目录清理完成',
        '系统已自动保留快照，随时可一键恢复。',
        'ok',
      );
      await Promise.all([loadSnapshots(), refreshSyncStatus()]);
    } else {
      showToast('预览清单已更新', '核对下方变更无误后即可点击同步。', 'ok');
    }
  } catch (err) {
    handleApiError(err, '执行失败');
    diffBody.innerHTML = `<div class="notice-box notice-box--err">${escapeHtml(err.message)}</div>`;
  }
}

function renderDeployGuardrail(env, kind, dryRun) {
  const box = document.getElementById('deploy-guardrail-box');
  const first = env.errors[0] || { code: 'E_INTERNAL', message: '需要确认' };
  const human = humanizeError(first);
  const details = first.details || {};

  let extraHtml = '';
  let checkboxId = '';
  let checkboxLabel = '';
  let flagToSync = null;
  let dangerClass = '';

  if (human.code === 'E_SHARED_DIR_IMPACT') {
    const affected = Array.isArray(details.affected_tools) ? details.affected_tools : [];
    extraHtml = affected.length
      ? `<div class="pill-group" style="margin-top:8px;">${affected
          .map((t) => `<span class="badge badge-yellow">${escapeHtml(humanizeToolName(t))}</span>`)
          .join('')}</div>`
      : '';
    checkboxId = 'guardrail-confirm-shared';
    checkboxLabel = '我已知晓上述 AI 工具共用同一技能目录，确认一并更新';
    flagToSync = 'flag-shared';
  } else if (human.code === 'E_TARGET_CONFLICT') {
    dangerClass = 'guardrail-card--danger';
    checkboxId = 'guardrail-confirm-force';
    checkboxLabel = '确认覆盖已存在的同名文件（系统会先自动备份原文件再替换）';
    flagToSync = 'flag-force';
  } else if (human.code === 'E_CAPABILITY_VIOLATION') {
    dangerClass = 'guardrail-card--danger';
    checkboxId = 'guardrail-confirm-downgrade';
    checkboxLabel = '确认按纯文本降级合并（不推荐，更建议在场景中保持自动独立运行）';
    flagToSync = 'flag-downgrade';
  } else {
    dangerClass = 'guardrail-card--danger';
  }

  box.innerHTML = `
    <div class="guardrail-card ${dangerClass}">
      <div class="guardrail-title">
        <span>${escapeHtml(human.title)}</span>
      </div>
      <div class="guardrail-msg">${escapeHtml(human.message)}</div>
      ${human.hint ? `<div class="muted-text">${escapeHtml(human.hint)}</div>` : ''}
      ${extraHtml}
      ${
        checkboxId
          ? `
          <div class="guardrail-confirm">
            <label class="checkbox-inline" for="${checkboxId}">
              <input type="checkbox" id="${checkboxId}">
              <span>${escapeHtml(checkboxLabel)}</span>
            </label>
            <button class="btn btn-primary btn-sm" id="btn-guardrail-retry" disabled type="button">
              确认并继续${dryRun ? '预览' : ''}
            </button>
          </div>
        `
          : ''
      }
      <div class="guardrail-code-foot">参考码：${escapeHtml(human.code)}</div>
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
      const targetFlag = document.getElementById(flagToSync);
      if (targetFlag) targetFlag.checked = true;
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

  subtitle.textContent = `${kind === 'compile' ? '同步变更' : '清理变更'} · ${
    dry_run ? '当前仅为预览，尚未改动任何磁盘文件' : '已完成写入'
  }`;

  const badges = [];
  badges.push(
    dry_run
      ? '<span class="badge badge-yellow">预览模式</span>'
      : '<span class="badge badge-green">已应用</span>',
  );
  if (takeoverRemoved.length > 0) {
    badges.push(`<span class="badge badge-yellow">接管清理 ${takeoverRemoved.length} 项</span>`);
  }
  badgesEl.innerHTML = badges.join('');

  let html = '';
  if (warnings.length > 0) {
    html += warnings
      .map((w) => `<div class="notice-box notice-box--warn">${escapeHtml(w)}</div>`)
      .join('');
  }

  const alwaysOnActions = actions.filter((a) => String(a.tier).toLowerCase() === 'tier0');
  const standaloneActions = actions.filter((a) => {
    const t = String(a.tier).toLowerCase();
    return t === 'tier0_stub' || t === 'tier0-stub' || t === 'stub';
  });
  const sceneActions = actions.filter((a) => String(a.tier).toLowerCase() === 'tier1');

  const renderGroup = (title, badgeHtml, rows) => {
    if (rows.length === 0) return '';
    return `
      <div class="diff-group">
        <div class="diff-group-head">
          <div class="inline-actions">
            <strong>${escapeHtml(title)}</strong>
            ${badgeHtml}
          </div>
          <span class="mono-meta tabular">${rows.length} 项</span>
        </div>
        <div>
          ${rows
            .map((r) => {
              const tools =
                Array.isArray(r.owner_tools) && r.owner_tools.length > 0
                  ? r.owner_tools.map(humanizeToolName).join('、')
                  : humanizeToolName(r.primary_tool);
              return `
                <div class="diff-row">
                  <div>${renderActionBadge(r.action)}</div>
                  <div>
                    <div style="font-weight:600; color:var(--ink-primary);">${escapeHtml(r.artifact_name)}</div>
                    <div class="muted-text">${escapeHtml(tools)}</div>
                  </div>
                  <div class="diff-path" title="${escapeAttr(r.target_path)}">${escapeHtml(r.target_path)}</div>
                </div>
              `;
            })
            .join('')}
        </div>
      </div>
    `;
  };

  html += renderGroup('常驻开启的技能', '<span class="badge badge-blue">常驻</span>', alwaysOnActions);
  html += renderGroup('独立运行的脚本技能', '<span class="badge badge-yellow">独立运行</span>', standaloneActions);
  html += renderGroup('场景分组包', '<span class="badge badge-green">场景</span>', sceneActions);
  html += renderGroup('待清理的旧受管文件', '<span class="badge badge-red">移除</span>', removed);

  if (takeoverRemoved.length > 0) {
    html += `
      <div class="diff-group">
        <div class="diff-group-head">
          <div class="inline-actions">
            <strong>${dry_run ? '接管模式计划清理的旧条目' : '接管模式已清理的旧条目'}</strong>
            <span class="badge badge-yellow">接管迁移</span>
          </div>
          <span class="mono-meta tabular">${takeoverRemoved.length} 项</span>
        </div>
        <div>
          ${takeoverRemoved
            .map((item) => {
              const kindStr = String(item.kind || 'file').toLowerCase();
              const kindBadge =
                kindStr === 'symlink'
                  ? '<span class="badge badge-yellow">快捷方式</span>'
                  : kindStr === 'directory'
                    ? '<span class="badge badge-red">文件夹</span>'
                    : '<span class="badge badge-neutral">文件</span>';
              const roleText =
                item.source_dir_role === 'additional_scan_dir' ? '公共共享目录' : '应用主目录';
              const targetLine = item.symlink_target
                ? `<div class="takeover-meta-line">原指向：${escapeHtml(item.symlink_target)}</div>`
                : '';
              const backupLine = item.backup_path
                ? `<div class="takeover-meta-line">已备份至：${escapeHtml(item.backup_path)}</div>`
                : dry_run && kindStr !== 'symlink'
                  ? '<div class="takeover-meta-line">执行前将自动完整备份原文件夹</div>'
                  : '';

              return `
                <div class="takeover-diff-row">
                  <div>${kindBadge}</div>
                  <div>
                    <div style="font-weight:600; color:var(--ink-primary);">${escapeHtml(item.entry_name)}</div>
                    <div class="muted-text">${roleText}</div>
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

  html += renderGroup('因其他工具仍在使用而保留', '<span class="badge badge-yellow">保留</span>', retained);

  if (agentsChanges.length > 0) {
    html += `
      <div class="notice-box">
        <strong>项目指引文件更新：</strong>
        ${agentsChanges
          .map(
            (c) =>
              `${escapeHtml(c.rel_path || c.file_path || c.path || 'AGENTS.md')} (${escapeHtml(c.status || c.action || '已更新')})`,
          )
          .join('；')}
      </div>
    `;
  }

  if (keptCopies.length > 0) {
    html += `
      <div class="notice-box notice-box--ok">
        <strong>已自动备份原有文件（${keptCopies.length} 份）：</strong>
        ${keptCopies.map((k) => escapeHtml(k.backup_path)).join('；')}
      </div>
    `;
  }

  if (!html) {
    html = '<div class="empty-inline">所有已选 AI 工具均已是最新状态，无需变更。</div>';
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
      listEl.innerHTML = '<div class="empty-inline">暂无历史快照。修改配置或执行同步时会自动生成。</div>';
      return;
    }

    listEl.innerHTML = items
      .map(
        (snap, idx) => `
        <div class="snapshot-row">
          <div>
            <div class="inline-actions">
              <span class="snapshot-title">${escapeHtml(humanizeReason(snap.reason))}</span>
              ${idx === 0 ? '<span class="badge badge-blue">最近一次</span>' : ''}
              <span class="badge badge-neutral">${snap.scope === 'project' ? '当前项目' : snap.scope === 'global' ? '全局' : '全部'}</span>
            </div>
            <div class="snapshot-meta tabular">
              <span>${escapeHtml(formatDateCn(snap.created_at))}</span>
              <span>· 同步记录 ${snap.deployment_count ?? 0} 条</span>
              ${snap.kept_copy_count > 0 ? `<span>· 含原文件备份 ${snap.kept_copy_count} 份</span>` : ''}
            </div>
          </div>
          <button class="btn btn-secondary btn-sm" data-undo-snap="${escapeAttr(snap.id)}" type="button">恢复到此版本</button>
        </div>
      `,
      )
      .join('');

    listEl.querySelectorAll('[data-undo-snap]').forEach((btn) => {
      btn.addEventListener('click', () => openUndoConfirmModal(btn.getAttribute('data-undo-snap')));
    });
  } catch (err) {
    listEl.innerHTML = `<div class="notice-box notice-box--err">${escapeHtml(err.message)}</div>`;
  }
}

function openUndoConfirmModal(snapshotId = null) {
  const snap = snapshotId
    ? state.snapshots.find((s) => s.id === snapshotId)
    : state.snapshots[0];
  const label = snap
    ? `${humanizeReason(snap.reason)}（${formatDateCn(snap.created_at)}）`
    : '最近一次可用快照';

  openModal({
    title: '确认恢复到历史快照？',
    bodyHtml: `
      <div class="form-stack">
        <div class="notice-box notice-box--warn">
          将恢复 <strong>${escapeHtml(label)}</strong> 中的全部技能与场景配置，并自动重新同步到已启用的 AI 工具。
        </div>
        <div id="undo-guardrail-box"></div>
        <div class="delete-options-box">
          <label class="checkbox-inline" for="undo-flag-shared">
            <input type="checkbox" id="undo-flag-shared">
            <span>允许更新多个工具共用的技能目录</span>
          </label>
          <label class="checkbox-inline" for="undo-flag-force">
            <input type="checkbox" id="undo-flag-force">
            <span>允许覆盖同名冲突文件（先自动备份原文件）</span>
          </label>
        </div>
      </div>
    `,
    footerHtml: `
      <button class="btn btn-secondary" data-modal-close type="button">取消</button>
      <button class="btn btn-primary" id="btn-confirm-undo" type="button">确认恢复</button>
    `,
    onOpen: () => {
      const btn = document.getElementById('btn-confirm-undo');
      const guardrailEl = document.getElementById('undo-guardrail-box');
      const sharedChk = document.getElementById('undo-flag-shared');
      const forceChk = document.getElementById('undo-flag-force');

      btn?.addEventListener('click', async () => {
        btn.disabled = true;
        btn.textContent = '正在恢复…';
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
            const first = env.errors[0] || { code: 'E_INTERNAL', message: '恢复失败' };
            const human = humanizeError(first);
            const affected = Array.isArray(first.details?.affected_tools)
              ? first.details.affected_tools
              : [];

            guardrailEl.innerHTML = `
              <div class="guardrail-card ${human.code === 'E_SHARED_DIR_IMPACT' ? '' : 'guardrail-card--danger'}">
                <div class="guardrail-title"><span>${escapeHtml(human.title)}</span></div>
                <div class="guardrail-msg">${escapeHtml(human.message)}</div>
                ${
                  affected.length
                    ? `<div class="pill-group" style="margin-top:6px;">${affected
                        .map((t) => `<span class="badge badge-yellow">${escapeHtml(humanizeToolName(t))}</span>`)
                        .join('')}</div>`
                    : ''
                }
                <div class="muted-text" style="margin-top:6px;">${escapeHtml(human.hint)}</div>
                <div class="guardrail-code-foot">参考码：${escapeHtml(human.code)}</div>
              </div>
            `;
            if (human.code === 'E_SHARED_DIR_IMPACT') sharedChk?.focus();
            if (human.code === 'E_TARGET_CONFLICT') forceChk?.focus();
            btn.disabled = false;
            btn.textContent = '确认恢复';
            return;
          }

          closeModal();
          showToast('已恢复到所选快照', '配置与 AI 工具目录均已同步还原。', 'ok', 5500);
          await Promise.all([loadConfig(), loadSnapshots(), fetchLibraryData(), refreshSyncStatus()]);
          if (state.activeView === 'sync') renderDeployControls();
          else if (state.activeView === 'library') renderLibrary();
          else if (state.activeView === 'scenes') renderScenesView();
          else if (state.activeView === 'health') loadHealthView();
        } catch (err) {
          btn.disabled = false;
          btn.textContent = '确认恢复';
          handleApiError(err, '恢复快照失败');
        }
      });
    },
  });
}

// ============================================================================
// VIEW 4: HEALTH, DIAGNOSTICS & ON-DEMAND SEARCH SIMULATOR
// ============================================================================

async function loadHealthView() {
  try {
    const [ovEnv] = await Promise.all([
      api(`/api/overview?scope=${encodeURIComponent(state.healthScope)}`),
      state.config ? Promise.resolve() : loadConfig(),
      fetchLibraryData(),
    ]);
    state.overview = ovEnv.data || {};
    updateSidebarChrome();
    renderHealthView();
    populateSearchSceneSelect();
  } catch (err) {
    handleApiError(err, '加载诊断数据失败');
  }
}

function progressToneClass(pct) {
  if (pct >= 100) return 'progress-fill--danger';
  if (pct >= 75) return 'progress-fill--warn';
  return 'progress-fill--ok';
}

function renderHealthView() {
  const ov = state.overview || {};
  const counts = ov.counts || {
    library_total: state.library.length,
    tier0_count: 0,
    tier0_stub_count: 0,
    tier1_scene_count: 0,
    tier2_pool_count: 0,
  };

  document.getElementById('kpi-library').textContent = String(counts.library_total);
  document.getElementById('kpi-always-on').textContent = String(counts.tier0_count);
  document.getElementById('kpi-scenes').textContent = String(counts.tier1_scene_count);
  document.getElementById('kpi-stashed').textContent = String(counts.tier2_pool_count);
  const subEl = document.getElementById('kpi-scenes-sub');
  if (subEl) {
    subEl.textContent =
      counts.tier0_stub_count > 0
        ? `含 ${counts.tier0_stub_count} 个独立运行脚本技能`
        : '按工作流聚合打包';
  }

  renderHealthBudgets(ov.host_budgets || [], counts);
  renderHealthDoctor(ov.doctor, counts.library_total);
  renderHealthAudit(ov.audit);
}

function renderHealthBudgets(budgets, counts) {
  const container = document.getElementById('health-budgets');
  if (!budgets || budgets.length === 0) {
    container.innerHTML =
      '<div class="bento-card" style="grid-column:1 / -1;"><div class="empty-inline">添加并启用技能后，这里会实时显示各 AI 工具的上下文占用情况。</div></div>';
    return;
  }

  container.innerHTML = budgets
    .map((hb) => {
      const tool = hb.tool || '';
      const pct = Number(hb.utilization_pct) || 0;
      const isCodex = tool === 'codex';
      const isClaude = tool === 'claude-code';
      const isAntigravity = tool === 'antigravity';

      let budgetTitle = '提示词空间占用';
      let metricText = '';
      let displayPct = pct;
      const subRows = [];

      if (isClaude) {
        budgetTitle = 'Claude Code 技能清单占比';
        metricText = `${(hb.description_chars ?? 0).toLocaleString()} / ${(hb.reference_budget ?? 16000).toLocaleString()} 字 (${pct.toFixed(1)}%)`;
        subRows.push(`
          <div class="budget-sub-row">
            <span>单个技能描述上限</span>
            <span class="mono tabular">1,536 字</span>
          </div>
        `);
      } else if (isCodex) {
        budgetTitle = 'Codex 技能目录总容量';
        metricText = `${(hb.description_bytes ?? 0).toLocaleString()} / ${(hb.reference_budget ?? 8000).toLocaleString()} B (${pct.toFixed(1)}%)`;
        const over256 = hb.codex_over_256b_count ?? 0;
        subRows.push(`
          <div class="budget-sub-row">
            <span>描述略长可能被截断的条目</span>
            <span class="badge ${over256 > 0 ? 'badge-yellow' : 'badge-green'} tabular">${over256} 项</span>
          </div>
        `);
        const totalNative = (hb.tier0_count ?? 0) + (hb.tier0_stub_count ?? counts.tier0_stub_count ?? 0);
        const warnLimit = hb.max_stub_entries_warn ?? 15;
        const exceeded = Boolean(hb.stub_noise_exceeded) || totalNative > warnLimit;
        subRows.push(`
          <div class="budget-sub-row">
            <span>常驻与独立脚本总条数</span>
            <span class="badge ${exceeded ? 'badge-yellow' : 'badge-neutral'} tabular">${totalNative} / ${warnLimit} 建议上限</span>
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
        const bodyKb = (maxBodyBytes / 1000).toFixed(1);
        const limitKb = Math.round(maxBodyLimit / 1000);
        const bodyPct = maxBodyLimit ? Math.round((maxBodyBytes / maxBodyLimit) * 1000) / 10 : 0;

        budgetTitle = 'Antigravity 估算上下文占用';
        metricText = `约 ${estTokens.toLocaleString()} / 20,000 tokens (${tokenPct.toFixed(1)}%)`;
        subRows.push(`
          <div class="budget-sub-row">
            <span>最大场景文档体积（上限 ${limitKb} KB）</span>
            <span class="mono tabular ${bodyPct > 85 ? 'badge badge-yellow' : ''}">${bodyKb} KB / ${limitKb} KB</span>
          </div>
        `);
      } else {
        metricText = `${(hb.description_chars ?? 0).toLocaleString()} / ${(hb.reference_budget ?? 16000).toLocaleString()} 字 (${pct.toFixed(1)}%)`;
      }

      const barWidth = clamp(displayPct, 0, 100);
      const statusBadge =
        displayPct >= 100
          ? '<span class="badge badge-red">超出建议</span>'
          : displayPct >= 75
            ? '<span class="badge badge-yellow">接近上限</span>'
            : '<span class="badge badge-green">充裕</span>';

      subRows.push(`
        <div class="budget-sub-row">
          <span>当前同步概览</span>
          <span class="tabular">常驻 ${hb.tier0_count ?? 0} · 场景 ${hb.tier1_scene_count ?? 0} · 已同步 ${hb.deployed_count ?? 0}</span>
        </div>
      `);

      const toolTitle = humanizeToolName(tool);
      return `
        <article class="budget-card">
          <div class="budget-card-head">
            <div class="budget-tool-name">${escapeHtml(toolTitle)}</div>
            ${statusBadge}
          </div>
          <div>
            <div class="budget-metric-row">
              <span class="muted-text">${escapeHtml(budgetTitle)}</span>
              <span class="mono tabular">${escapeHtml(metricText)}</span>
            </div>
            <div
              class="progress-track"
              style="margin-top:6px"
              role="progressbar"
              aria-label="${escapeAttr(toolTitle)} ${escapeAttr(budgetTitle)}"
              aria-valuemin="0"
              aria-valuemax="100"
              aria-valuenow="${Math.round(barWidth)}"
            >
              <div class="progress-fill ${progressToneClass(displayPct)}" style="width:${barWidth}%"></div>
            </div>
          </div>
          <div class="budget-sub-metrics">${subRows.join('')}</div>
        </article>
      `;
    })
    .join('');
}

function resolveFindingAction(finding) {
  const cat = String(finding.category || '').toLowerCase();
  const subj = String(finding.subject || '');

  if (cat === 'drift') {
    return { label: '前往同步', run: () => switchView('sync', { autoPreview: true }) };
  }
  if (subj.startsWith('scene-')) {
    const sid = subj.slice('scene-'.length);
    return { label: '打开该场景', run: () => switchView('scenes', { sceneKey: makeSceneKey('global', sid) }) };
  }
  if (subj.includes('/')) {
    const [sid, skillId] = subj.split('/');
    if (cat === 'unreviewed_script_stub' && state.library.some((s) => s.id === skillId)) {
      return { label: '查看并审阅', run: () => openSkillDrawer(skillId) };
    }
    if (collectAllScenes(state.config).some((s) => s.id === sid)) {
      return { label: '打开该场景', run: () => switchView('scenes', { sceneKey: makeSceneKey('global', sid) }) };
    }
  }
  if (state.library.some((s) => s.id === subj)) {
    return { label: '查看技能', run: () => openSkillDrawer(subj) };
  }
  return null;
}

function renderHealthDoctor(doctor, libraryTotal) {
  const pillsEl = document.getElementById('doctor-summary-pills');
  const listEl = document.getElementById('health-doctor-list');

  if (!doctor) {
    pillsEl.innerHTML = '';
    listEl.innerHTML = '<div class="empty-inline">暂无体检数据。</div>';
    return;
  }

  const summary = doctor.summary || { errors: 0, warnings: 0, info: 0 };
  pillsEl.innerHTML = `
    <span class="badge ${summary.errors > 0 ? 'badge-red' : 'badge-neutral'} tabular">阻塞问题 ${summary.errors}</span>
    <span class="badge ${summary.warnings > 0 ? 'badge-yellow' : 'badge-neutral'} tabular">优化建议 ${summary.warnings}</span>
  `;

  const findings = Array.isArray(doctor.findings) ? doctor.findings : [];

  // Never flash false green "HEALTHY" on a brand-new empty library
  if (libraryTotal === 0 && findings.length === 0) {
    listEl.innerHTML = `
      <div class="empty-inline">
        当前还没有收纳任何技能。前往“我的技能”扫描或添加技能后，这里会自动执行健康体检。
      </div>
    `;
    return;
  }

  if (findings.length === 0) {
    listEl.innerHTML = `
      <div class="doctor-healthy-banner">
        <span>配置状态良好：无冲突、无超限、已与 AI 工具保持同步。</span>
        <span class="badge badge-green">全部通过</span>
      </div>
    `;
    return;
  }

  listEl.innerHTML = findings
    .map((f, idx) => {
      const sev = String(f.severity || 'info').toLowerCase();
      const sevBadge =
        sev === 'error'
          ? '<span class="badge badge-red">需处理</span>'
          : sev === 'warning'
            ? '<span class="badge badge-yellow">建议优化</span>'
            : '<span class="badge badge-blue">提示</span>';
      const action = resolveFindingAction(f);
      const actionHtml = action
        ? `<button class="btn btn-secondary btn-xs" data-doctor-fix="${idx}" type="button">${escapeHtml(action.label)}</button>`
        : '';

      return `
        <div class="doctor-row">
          <div class="doctor-row-left">
            <div>${sevBadge}</div>
            <div class="doctor-main">
              <div class="doctor-top">
                <span class="doctor-subject">${escapeHtml(f.subject || '配置项')}</span>
              </div>
              <div class="doctor-msg">${escapeHtml(f.message || '')}</div>
              ${f.hint ? `<div class="doctor-hint">处理建议：${escapeHtml(f.hint)}</div>` : ''}
            </div>
          </div>
          ${actionHtml}
        </div>
      `;
    })
    .join('');

  listEl.querySelectorAll('[data-doctor-fix]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const idx = Number(btn.getAttribute('data-doctor-fix'));
      const f = findings[idx];
      const action = f ? resolveFindingAction(f) : null;
      if (action) action.run();
    });
  });
}

function renderHealthAudit(audit) {
  const t2Body = document.getElementById('audit-ondemand-body');
  const t2Window = document.getElementById('audit-t2-window');
  const stBody = document.getElementById('audit-static-body');
  const driftBadge = document.getElementById('audit-drift-badge');

  if (!audit) {
    t2Body.innerHTML = '<div class="empty-inline">暂无使用统计。</div>';
    stBody.innerHTML = '<div class="empty-inline">暂无静态清单。</div>';
    return;
  }

  const t2 = audit.tier2_observed || {};
  if (t2Window) t2Window.textContent = `近 ${t2.window_days ?? 30} 天`;

  const loads = Array.isArray(t2.loads) ? t2.loads : [];
  const candidates = Array.isArray(t2.promotion_candidates) ? t2.promotion_candidates : [];

  let t2Html = `
    <div class="audit-stat-strip">
      <div class="audit-mini-stat">
        <div class="audit-mini-val tabular">${t2.pool_total ?? 0}</div>
        <div class="audit-mini-label">暂存技能数</div>
      </div>
      <div class="audit-mini-stat">
        <div class="audit-mini-val tabular">${t2.active_count ?? 0}</div>
        <div class="audit-mini-label">曾被按需读取</div>
      </div>
      <div class="audit-mini-stat">
        <div class="audit-mini-val tabular">${t2.zero_load_count ?? 0}</div>
        <div class="audit-mini-label">近期零调用</div>
      </div>
    </div>
  `;

  if (candidates.length > 0) {
    t2Html += `
      <div class="notice-box notice-box--ok">
        <strong>高频按需技能（近期读取 3 次以上，可设为常驻）：</strong>
        <div style="margin-top:8px; display:flex; flex-wrap:wrap; gap:6px;">
          ${candidates
            .map(
              (c) => `
              <button class="btn btn-secondary btn-xs" data-promote-candidate="${escapeAttr(c.skill_id)}" type="button">
                ${escapeHtml(c.skill_id)} (${c.load_count}次) · 设为常驻
              </button>
            `,
            )
            .join('')}
        </div>
      </div>
    `;
  }

  if (loads.length === 0) {
    t2Html += '<div class="empty-inline">近期还没有 AI 按需检索读取暂存技能的记录。</div>';
  } else {
    t2Html += `
      <div class="table-scroll">
        <table class="data-table">
          <thead>
            <tr>
              <th>技能</th>
              <th>主文档读取</th>
              <th>附带文件读取</th>
              <th>最近使用</th>
            </tr>
          </thead>
          <tbody>
            ${loads
              .slice(0, 12)
              .map(
                (row) => `
                <tr>
                  <td class="mono">${escapeHtml(row.skill_id)}</td>
                  <td class="mono tabular">${row.load_count ?? 0}</td>
                  <td class="mono tabular">${row.resource_load_count ?? 0}</td>
                  <td class="tabular muted-text">${escapeHtml(formatDateCn(row.last_loaded_at))}</td>
                </tr>
              `,
              )
              .join('')}
          </tbody>
        </table>
      </div>
    `;
  }
  t2Body.innerHTML = t2Html;

  t2Body.querySelectorAll('[data-promote-candidate]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const skillId = btn.getAttribute('data-promote-candidate');
      if (skillId) setSkillAlwaysOn(skillId, 'global');
    });
  });

  const st = audit.tier0_tier1_static || {};
  if (driftBadge) {
    const dc = st.drift_count ?? 0;
    driftBadge.textContent = dc > 0 ? `待同步 ${dc}` : '已全部同步';
    driftBadge.className = `badge ${dc > 0 ? 'badge-yellow' : 'badge-green'} tabular`;
  }

  const items = Array.isArray(st.items) ? st.items : [];
  if (items.length === 0) {
    stBody.innerHTML = '<div class="empty-inline">当前还没有常驻开启或场景分组的技能。</div>';
  } else {
    stBody.innerHTML = `
      <div class="table-scroll">
        <table class="data-table">
          <thead>
            <tr>
              <th>状态</th>
              <th>名称</th>
              <th>描述体积</th>
              <th>已同步到</th>
            </tr>
          </thead>
          <tbody>
            ${items
              .map((item) => {
                const t = String(item.tier || '').toLowerCase();
                const labelBadge =
                  t === 'tier0'
                    ? '<span class="badge badge-blue">常驻开启</span>'
                    : t === 'tier0_stub'
                      ? '<span class="badge badge-yellow">独立脚本</span>'
                      : '<span class="badge badge-green">场景分组</span>';
                const tools =
                  Array.isArray(item.deployed_tools) && item.deployed_tools.length > 0
                    ? item.deployed_tools.map(humanizeToolName).join('、')
                    : '尚未同步';
                return `
                  <tr>
                    <td>${labelBadge}</td>
                    <td class="mono">${escapeHtml(item.id)}</td>
                    <td class="mono tabular">${item.description_bytes ?? 0} B</td>
                    <td class="muted-text">${escapeHtml(tools)}</td>
                  </tr>
                `;
              })
              .join('')}
          </tbody>
        </table>
      </div>
    `;
  }
}

// ---- Collapsible AI On-Demand Search Simulator inside Health ----
function populateSearchSceneSelect() {
  const selectEl = document.getElementById('ondemand-scene-filter');
  if (!selectEl) return;
  const currentVal = selectEl.value;
  const gScenes = state.config?.global?.scenes || {};
  selectEl.innerHTML =
    '<option value="">在全部技能中检索</option>' +
    Object.keys(gScenes)
      .map((sid) => `<option value="${escapeAttr(sid)}">仅限场景：${escapeHtml(sid)}</option>`)
      .join('');
  selectEl.value = gScenes[currentVal] ? currentVal : '';
}

async function runOnDemandSearch() {
  const q = document.getElementById('ondemand-query-input').value.trim();
  const scene = document.getElementById('ondemand-scene-filter').value;
  const limit = Number(document.getElementById('ondemand-limit-select').value) || 10;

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
    metaEl.textContent = `找到 ${hits.length} 项`;

    if (hits.length === 0) {
      listEl.innerHTML = `<div class="empty-inline">没有匹配到与“${escapeHtml(q || '空查询')}”相关的技能。</div>`;
      return;
    }

    listEl.innerHTML = hits
      .map((hit) => {
        const selected = hit.id === state.selectedHitId ? 'is-selected' : '';
        return `
          <button class="hit-card ${selected}" data-hit-id="${escapeAttr(hit.id)}" type="button">
            <div class="hit-top">
              <span class="hit-title">${escapeHtml(hit.name || hit.id)}</span>
              ${
                typeof hit.score === 'number' && hit.score > 0
                  ? `<span class="mono-meta tabular">相关度 ${hit.score.toFixed(1)}</span>`
                  : ''
              }
            </div>
            <p class="hit-summary">${escapeHtml(hit.summary || '暂无摘要')}</p>
            <div class="pill-group">
              ${(hit.scenes || []).map((s) => `<span class="badge badge-green">场景：${escapeHtml(s)}</span>`).join('')}
            </div>
          </button>
        `;
      })
      .join('');

    listEl.querySelectorAll('[data-hit-id]').forEach((card) => {
      card.addEventListener('click', () => loadOnDemandSkill(card.getAttribute('data-hit-id')));
    });
  } catch (err) {
    metaEl.textContent = '检索失败';
    listEl.innerHTML = `<div class="notice-box notice-box--err">${escapeHtml(err.message)}</div>`;
  }
}

async function loadOnDemandSkill(skillId) {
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
  contentEl.innerHTML = '<div class="empty-inline">正在加载完整内容…</div>';

  try {
    const env = await api(`/api/load/${encodeURIComponent(skillId)}`);
    state.loadedSkill = env.data || {};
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
    : `${sk.id} / 主说明文档`;
  const displayedText = viewingResource
    ? state.loadedResource.content || ''
    : sk.instructions || sk.body || '';
  const displayedSize = viewingResource
    ? state.loadedResource.size_bytes ?? utf8Bytes(displayedText)
    : utf8Bytes(displayedText);

  contentEl.innerHTML = `
    <div class="card-header-row" style="margin-bottom:10px;">
      <div>
        <h3 class="card-title">${escapeHtml(sk.name || sk.id)}</h3>
        <div class="mono-meta">${escapeHtml(sk.id)}</div>
      </div>
      <div class="inline-actions">
        <button class="btn btn-secondary btn-xs" id="btn-copy-skill-root" type="button">复制所在路径</button>
        <button class="btn btn-secondary btn-xs" id="btn-promote-from-search" type="button">设为常驻</button>
      </div>
    </div>

    <div class="resource-chip-list">
      <button class="resource-chip ${!viewingResource ? 'is-active' : ''}" data-search-res="" type="button">主说明文档</button>
      ${resources
        .map(
          (r) =>
            `<button class="resource-chip ${state.activeResourcePath === r ? 'is-active' : ''}" data-search-res="${escapeAttr(r)}" type="button">${escapeHtml(r)}</button>`,
        )
        .join('')}
    </div>

    <div class="faux-window">
      <div class="faux-window-bar">
        <span class="mono-meta">${escapeHtml(displayedFilename)}</span>
        <span class="mono-meta tabular">${escapeHtml(formatBytes(displayedSize))}</span>
      </div>
      <pre class="code-viewer" id="search-inspector-code"></pre>
    </div>
  `;

  document.getElementById('search-inspector-code').textContent = displayedText;

  document.getElementById('btn-copy-skill-root')?.addEventListener('click', () => {
    copyToClipboard(sk.skill_root || '', '已复制技能本地路径');
  });
  document.getElementById('btn-promote-from-search')?.addEventListener('click', () => {
    setSkillAlwaysOn(sk.id, 'global');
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
      const codeEl = document.getElementById('search-inspector-code');
      if (codeEl) codeEl.textContent = `正在读取 ${resPath}…`;
      try {
        const resEnv = await api(
          `/api/load/${encodeURIComponent(sk.id)}?resource=${encodeURIComponent(resPath)}`,
        );
        state.activeResourcePath = resPath;
        state.loadedResource = resEnv.data || {};
        renderLoadedSkillInspector();
      } catch (err) {
        handleApiError(err, `读取文件 ${resPath} 失败`);
      }
    });
  });
}

// ============================================================================
// Event Binding & Bootstrap
// ============================================================================

function bindEvents() {
  // Primary sidebar tablist clicks + Arrow/Home/End keyboard navigation
  const navTabs = Array.from(document.querySelectorAll('#primary-nav .nav-item'));
  navTabs.forEach((btn, idx) => {
    btn.addEventListener('click', () => switchView(btn.dataset.view));
    btn.addEventListener('keydown', (e) => {
      let nextIdx = null;
      if (e.key === 'ArrowDown' || e.key === 'ArrowRight') nextIdx = (idx + 1) % navTabs.length;
      else if (e.key === 'ArrowUp' || e.key === 'ArrowLeft') nextIdx = (idx - 1 + navTabs.length) % navTabs.length;
      else if (e.key === 'Home') nextIdx = 0;
      else if (e.key === 'End') nextIdx = navTabs.length - 1;
      if (nextIdx !== null) {
        e.preventDefault();
        navTabs[nextIdx].focus();
        switchView(navTabs[nextIdx].dataset.view);
      }
    });
  });

  // Global Sync Banner & Auto-Sync toggles
  writeAutoSyncPref(state.autoSync);
  document.getElementById('toggle-auto-sync')?.addEventListener('change', (e) => {
    writeAutoSyncPref(e.target.checked);
  });
  document.getElementById('sync-page-auto-toggle')?.addEventListener('change', (e) => {
    writeAutoSyncPref(e.target.checked);
  });
  document.getElementById('btn-banner-preview')?.addEventListener('click', () => {
    switchView('sync', { autoPreview: true });
  });
  document.getElementById('btn-banner-sync')?.addEventListener('click', () => {
    runSafeQuickSync(false);
  });

  // Inline Help Popovers (hover, focus & click)
  document.querySelectorAll('.help-tip-btn').forEach((btn) => {
    btn.addEventListener('mouseenter', () => showHelpPopover(btn));
    btn.addEventListener('mouseleave', hideHelpPopover);
    btn.addEventListener('focus', () => showHelpPopover(btn));
    btn.addEventListener('blur', hideHelpPopover);
    btn.addEventListener('click', (e) => {
      e.stopPropagation();
      const pop = document.getElementById('help-popover');
      if (pop.classList.contains('is-hidden')) showHelpPopover(btn);
      else hideHelpPopover();
    });
  });

  // Library view controls
  document.getElementById('lib-search-input')?.addEventListener('input', (e) => {
    state.libSearch = e.target.value;
    renderLibrary();
  });
  document.querySelectorAll('#lib-state-filter .seg-btn').forEach((btn) => {
    btn.addEventListener('click', () => {
      state.libStateFilter = btn.dataset.state || 'all';
      syncSegmentedActive('#lib-state-filter', 'data-state', state.libStateFilter);
      renderLibrary();
    });
  });
  document.getElementById('lib-type-filter')?.addEventListener('change', (e) => {
    state.libTypeFilter = e.target.value;
    renderLibrary();
  });
  document.getElementById('btn-lib-reset-filters')?.addEventListener('click', resetLibraryFilters);
  document.getElementById('btn-refresh-library')?.addEventListener('click', loadLibrary);
  document.getElementById('btn-open-scan')?.addEventListener('click', openScanModal);
  document.getElementById('btn-open-add')?.addEventListener('click', openAddSkillModal);

  // Scenes view controls (prevent Enter form reload!)
  document.getElementById('scene-meta-form')?.addEventListener('submit', (e) => {
    e.preventDefault();
    saveCurrentSceneMeta();
  });
  document.getElementById('btn-open-create-scene')?.addEventListener('click', openCreateSceneModal);
  document.getElementById('btn-empty-create-scene')?.addEventListener('click', openCreateSceneModal);
  document.getElementById('btn-save-scene')?.addEventListener('click', saveCurrentSceneMeta);
  document.getElementById('btn-delete-scene')?.addEventListener('click', () => {
    const sc = findSelectedScene();
    if (sc) openDeleteSceneModal(sc);
  });
  document.getElementById('btn-open-add-member')?.addEventListener('click', () => {
    const sc = findSelectedScene();
    if (sc) openAddMemberToSceneModal(sc);
  });
  document.getElementById('btn-refresh-preview')?.addEventListener('click', () => {
    if (state.selectedSceneKey) loadScenePreview(state.selectedSceneKey);
  });
  document.getElementById('btn-copy-preview')?.addEventListener('click', () => {
    copyToClipboard(document.getElementById('scene-preview-code')?.textContent || '', '已复制场景文档内容');
  });

  const markSceneDirty = () => setSceneDirty(true);
  document.getElementById('scene-desc-input')?.addEventListener('input', (e) => {
    updateSceneLengthStatus(e.target.value);
    markSceneDirty();
  });
  document.getElementById('scene-mode-select')?.addEventListener('change', markSceneDirty);
  document.getElementById('scene-notfor-input')?.addEventListener('input', markSceneDirty);

  // Sync view controls
  document.querySelectorAll('#deploy-scope-tabs .seg-btn').forEach((btn) => {
    btn.addEventListener('click', () => {
      if (btn.disabled) return;
      const wasClean = !areTargetsModifiedFromPersisted();
      state.deployScope = btn.dataset.scope || 'all';
      syncSegmentedActive('#deploy-scope-tabs', 'data-scope', state.deployScope);
      if (wasClean) {
        state.deployTargets = new Set(getPersistedTargetsForScope());
      }
      resetTakeoverConfirmation();
      renderDeployControls();
    });
  });
  document.getElementById('btn-open-tool-picker')?.addEventListener('click', openToolPickerModal);
  document.getElementById('btn-select-detected-tools')?.addEventListener('click', () => {
    const detectedKeys = getAllCatalogTools()
      .filter((t) => t.detected)
      .map((t) => t.key);
    if (detectedKeys.length === 0) return;
    state.deployTargets = new Set(detectedKeys);
    resetTakeoverConfirmation();
    renderDeployControls();
  });
  document.getElementById('btn-save-default-targets')?.addEventListener('click', () => {
    saveTargetsForCurrentScope(Array.from(state.deployTargets));
  });
  document.getElementById('btn-reset-default-targets')?.addEventListener('click', () => {
    state.deployTargets = new Set(getPersistedTargetsForScope());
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
  document.getElementById('btn-clean-apply')?.addEventListener('click', openCleanConfirmModal);
  document.getElementById('btn-refresh-snapshots')?.addEventListener('click', loadSnapshots);
  document.getElementById('btn-undo-latest')?.addEventListener('click', () => openUndoConfirmModal(null));

  // Health view controls
  document.querySelectorAll('#health-scope-tabs .seg-btn').forEach((btn) => {
    btn.addEventListener('click', () => {
      if (btn.disabled) return;
      state.healthScope = btn.dataset.scope || 'all';
      syncSegmentedActive('#health-scope-tabs', 'data-scope', state.healthScope);
      loadHealthView();
    });
  });
  document.getElementById('btn-refresh-health')?.addEventListener('click', loadHealthView);

  // On-demand Search Simulator inside Health
  document.getElementById('health-search-details')?.addEventListener('toggle', (e) => {
    if (e.target.open && !state.searchHasRun) {
      runOnDemandSearch();
    }
  });
  document.getElementById('search-form')?.addEventListener('submit', (e) => {
    e.preventDefault();
    window.clearTimeout(state.searchDebounceTimer);
    runOnDemandSearch();
  });
  document.getElementById('ondemand-query-input')?.addEventListener('input', () => {
    window.clearTimeout(state.searchDebounceTimer);
    state.searchDebounceTimer = window.setTimeout(runOnDemandSearch, 240);
  });
  document.getElementById('ondemand-scene-filter')?.addEventListener('change', runOnDemandSearch);
  document.getElementById('ondemand-limit-select')?.addEventListener('change', runOnDemandSearch);

  // Drawer & Modal close controls
  document.getElementById('btn-close-drawer')?.addEventListener('click', requestCloseDrawer);
  document.getElementById('drawer-backdrop')?.addEventListener('click', requestCloseDrawer);
  document.getElementById('btn-close-modal')?.addEventListener('click', closeModal);
  document.getElementById('modal-backdrop')?.addEventListener('click', (e) => {
    if (e.target.id === 'modal-backdrop' || e.target.closest('[data-modal-close]')) {
      closeModal();
    }
  });

  // Dismiss overflow menus & help popover on outside click
  document.addEventListener('click', (e) => {
    if (state.openOverflowMenu && !state.openOverflowMenu.menu.contains(e.target)) {
      closeOverflowMenu();
    }
    if (!e.target.closest('.help-tip-btn')) {
      hideHelpPopover();
    }
  });

  // Hash navigation (Back / Forward)
  window.addEventListener('hashchange', () => {
    const route = parseHashRoute();
    if (route.view !== state.activeView || (route.view === 'scenes' && route.sceneParam !== state.selectedSceneKey)) {
      switchView(route.view, { sceneKey: route.sceneParam, skipHash: true });
    }
  });

  // Global keyboard handler: Focus Trap + Top-Most Escape + Guarded Single-Key Shortcuts
  document.addEventListener('keydown', (e) => {
    // 1. Focus Trap inside top-most active overlay
    if (e.key === 'Tab' && state.overlayStack.length > 0) {
      const top = state.overlayStack[state.overlayStack.length - 1];
      const dialogEl =
        top === 'modal'
          ? document.getElementById('modal-dialog')
          : document.getElementById('skill-drawer');
      const focusables = getFocusableElements(dialogEl);
      if (focusables.length > 0) {
        const first = focusables[0];
        const last = focusables[focusables.length - 1];
        if (e.shiftKey && document.activeElement === first) {
          e.preventDefault();
          last.focus();
        } else if (!e.shiftKey && document.activeElement === last) {
          e.preventDefault();
          first.focus();
        }
      }
      return;
    }

    // 2. Escape closes ONLY the top-most layer
    if (e.key === 'Escape') {
      if (state.openOverflowMenu) {
        closeOverflowMenu();
        return;
      }
      const pop = document.getElementById('help-popover');
      if (pop && !pop.classList.contains('is-hidden')) {
        hideHelpPopover();
        return;
      }
      const top = state.overlayStack[state.overlayStack.length - 1];
      if (top === 'modal') {
        closeModal();
        return;
      }
      if (top === 'drawer') {
        requestCloseDrawer();
        return;
      }
      return;
    }

    // 3. Block single-key shortcuts when any modal/drawer is open or user is typing
    if (state.overlayStack.length > 0) return;
    const tag = (document.activeElement?.tagName || '').toLowerCase();
    const editing = tag === 'input' || tag === 'textarea' || tag === 'select';
    if (editing || e.metaKey || e.ctrlKey || e.altKey) return;

    if (e.key === '1') switchView('library');
    else if (e.key === '2') switchView('scenes');
    else if (e.key === '3') switchView('sync');
    else if (e.key === '4') switchView('health');
    else if (e.key === '/') {
      e.preventDefault();
      if (state.activeView !== 'library') {
        switchView('library');
      }
      window.setTimeout(() => document.getElementById('lib-search-input')?.focus(), 40);
    }
  });
}

async function init() {
  bindEvents();
  const route = parseHashRoute();
  await Promise.allSettled([loadToolsCatalog(), loadConfig(), refreshSyncStatus()]);
  // Fetch lightweight overview in background so sidebar health pill stays accurate
  api('/api/overview?scope=all')
    .then((env) => {
      state.overview = env.data || {};
      updateSidebarChrome();
    })
    .catch(() => {});
  switchView(route.view, { sceneKey: route.sceneParam, skipHash: false });
}

if (document.readyState === 'loading') {
  document.addEventListener('DOMContentLoaded', init);
} else {
  init();
}
