import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Menu } from '@base-ui/react/menu';
import { Popover } from '@base-ui/react/popover';
import {
  AlertTriangle,
  CheckCircle2,
  Compass,
  Globe,
  Info,
  Loader2,
  Moon,
  Package,
  RefreshCw,
  Settings,
  Sun,
  Zap,
} from 'lucide-react';
import type {
  AppSettings,
  BootstrapData,
  CliUpdateStatus,
  LangCode,
  Layer1Scene,
  LibrarySkill,
  NavView,
  SyncStatusData,
} from './types/api';
import {
  apiRequest,
  formatUpdateFailures,
  getSyncError,
  type BatchUpdateResultFields,
  type SyncResultFields,
} from './lib/api';
import { I18nProvider, normalizeLang, useI18n } from './i18n/translations';
import { ToastProvider, useToast } from './components/ui/ToastProvider';
import { SkillEditorDrawer, type SkillDrawerState } from './components/SkillEditorDrawer';
import { ImportLocalModal } from './components/ImportLocalModal';
import { Layer1View } from './views/Layer1View';
import { SceneDetailView } from './views/SceneDetailView';
import { SkillsView } from './views/SkillsView';
import { DiscoverView } from './views/DiscoverView';
import { SettingsView } from './views/SettingsView';

type AppRoute =
  | { kind: 'tab'; tab: NavView }
  | { kind: 'scene'; sceneId: string };

function parseHashRoute(hash: string): AppRoute {
  const clean = hash.replace(/^#\/?/, '').trim();
  if (clean.startsWith('scene/')) {
    const id = decodeURIComponent(clean.slice('scene/'.length)).trim();
    if (id) return { kind: 'scene', sceneId: id };
  }
  if (clean === 'skills') return { kind: 'tab', tab: 'skills' };
  if (clean === 'discover') return { kind: 'tab', tab: 'discover' };
  if (clean === 'settings') return { kind: 'tab', tab: 'settings' };
  return { kind: 'tab', tab: 'layer1' };
}

function routeToHash(route: AppRoute): string {
  if (route.kind === 'scene') return `#/scene/${encodeURIComponent(route.sceneId)}`;
  if (route.tab === 'layer1') return '#/';
  return `#/${route.tab}`;
}

function resolveTheme(pref: AppSettings['theme']): 'light' | 'dark' {
  if (pref === 'dark') return 'dark';
  if (pref === 'light') return 'light';
  return window.matchMedia?.('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';
}

function basenameOf(path: string): string {
  const clean = path.replace(/\/+$/, '');
  const idx = clean.lastIndexOf('/');
  return idx >= 0 ? clean.slice(idx + 1) : clean;
}

function isIntervalElapsed(
  checkedAt: string | null | undefined,
  intervalHours: number,
): boolean {
  if (!checkedAt) return true;
  const ts = Date.parse(checkedAt);
  if (Number.isNaN(ts)) return true;
  const hours = Math.max(1, intervalHours || 24);
  return Date.now() - ts >= hours * 3600 * 1000;
}

function StudioShell({
  data,
  cliUpdate,
  syncStatus,
  syncing,
  checkingUpdates,
  updatingAll,
  onSyncNow,
  onRecheckSync,
  onCheckUpdates,
  onCheckCliUpdate,
  onUpdateAll,
  onUpdateSingle,
  onUpdateSceneSkills,
  onToggleDirect,
  onToggleSceneEnabled,
  onToggleMemberEnabled,
  onSaveSkillScenes,
  onQuickCreateScene,
  onUpdateSettings,
  onRefresh,
  themeMode,
}: {
  data: BootstrapData;
  cliUpdate: CliUpdateStatus | null;
  syncStatus: SyncStatusData | null;
  syncing: boolean;
  checkingUpdates: boolean;
  updatingAll: boolean;
  onSyncNow: () => Promise<void>;
  onRecheckSync: () => Promise<void>;
  onCheckUpdates: () => Promise<void>;
  onCheckCliUpdate: (force?: boolean) => Promise<void>;
  onUpdateAll: () => Promise<void>;
  onUpdateSingle: (skillId: string) => Promise<void>;
  onUpdateSceneSkills: (scene: Layer1Scene) => Promise<void>;
  onToggleDirect: (skillId: string, next: boolean) => Promise<void>;
  onToggleSceneEnabled: (sceneId: string, next: boolean) => Promise<void>;
  onToggleMemberEnabled: (
    sceneId: string,
    skillId: string,
    next: boolean,
  ) => Promise<void>;
  onSaveSkillScenes: (skillId: string, nextScenes: string[]) => Promise<void>;
  onQuickCreateScene: (sceneId: string) => Promise<void>;
  onUpdateSettings: (patch: Partial<AppSettings>) => Promise<void>;
  onRefresh: () => Promise<void>;
  themeMode: 'light' | 'dark';
}) {
  const { t } = useI18n();
  const [route, setRoute] = useState<AppRoute>(() =>
    parseHashRoute(window.location.hash),
  );
  const [drawer, setDrawer] = useState<SkillDrawerState>({ open: false });
  const [importOpen, setImportOpen] = useState(false);
  const mainRef = useRef<HTMLElement>(null);

  // Sync with browser Back / Forward buttons via hash routing
  useEffect(() => {
    function onHashChange() {
      setRoute(parseHashRoute(window.location.hash));
    }
    window.addEventListener('hashchange', onHashChange);
    return () => window.removeEventListener('hashchange', onHashChange);
  }, []);

  const navigateRoute = useCallback((next: AppRoute) => {
    const nextHash = routeToHash(next);
    if (window.location.hash !== nextHash) {
      window.location.hash = nextHash;
    }
    setRoute(next);
  }, []);

  const navigateTab = useCallback(
    (tab: NavView) => navigateRoute({ kind: 'tab', tab }),
    [navigateRoute],
  );

  const openScenePage = useCallback(
    (sceneId: string) => navigateRoute({ kind: 'scene', sceneId }),
    [navigateRoute],
  );

  // Reset scroll to top on every route change
  useEffect(() => {
    mainRef.current?.scrollTo({ top: 0 });
  }, [route]);

  const libraryById = useMemo(() => {
    const map = new Map<string, LibrarySkill>();
    for (const sk of data.library) map.set(sk.id, sk);
    return map;
  }, [data.library]);

  const currentScene = useMemo(() => {
    if (route.kind !== 'scene') return null;
    return data.layer1.scenes.find((s) => s.scene_id === route.sceneId) ?? null;
  }, [data.layer1.scenes, route]);

  // If currently viewed scene gets deleted, cleanly return to Workbench
  useEffect(() => {
    if (route.kind === 'scene' && !currentScene) {
      navigateTab('layer1');
    }
  }, [route, currentScene, navigateTab]);

  const outdatedCount = data.updates_summary.outdated_count;
  const checkError = syncStatus?.check_error?.trim() || null;
  const driftItems = syncStatus?.drift_items ?? [];
  const inSync = syncStatus ? syncStatus.in_sync && !checkError : true;
  const pendingChanges = syncStatus?.pending_changes ?? 0;
  const hasSyncDetails =
    Boolean(checkError) ||
    driftItems.length > 0 ||
    (syncStatus?.affected_tools.length ?? 0) > 0;
  const syncSummaryTitle = checkError
    ? checkError
    : !inSync && driftItems.length > 0
      ? driftItems
          .slice(0, 3)
          .map((item) => item.detail)
          .join('\n')
      : undefined;

  // Clean 4-Tab Sidebar (Workbench / All Skills / Discover / Settings)
  const navItems: {
    key: NavView;
    label: string;
    icon: typeof Zap;
    badge?: number;
    hasAlert?: boolean;
  }[] = [
    {
      key: 'layer1',
      label: t('navLayer1'),
      icon: Zap,
      badge: data.layer1.total_entries,
    },
    {
      key: 'skills',
      label: t('navSkills'),
      icon: Package,
      badge: data.library.length,
      hasAlert: outdatedCount > 0,
    },
    {
      key: 'discover',
      label: t('navDiscover'),
      icon: Compass,
    },
    {
      key: 'settings',
      label: t('navSettings'),
      icon: Settings,
    },
  ];

  const currentLangLabel =
    data.supported_langs.find((l) => l.code === data.settings.ui_lang)?.label ||
    data.settings.ui_lang;

  const activeNavTab: NavView = route.kind === 'tab' ? route.tab : 'layer1';

  return (
    <div className="flex h-full bg-canvas text-ink">
      {/* Left Studio Sidebar */}
      <aside className="flex w-[220px] shrink-0 flex-col border-r border-border bg-surface">
        {/* Brand */}
        <div className="px-4 pt-5 pb-4">
          <div className="flex items-center gap-2.5">
            <div className="flex h-8 w-8 items-center justify-center rounded-xl bg-accent text-white shadow-xs">
              <Zap className="h-4.5 w-4.5 stroke-[2.2]" />
            </div>
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1.5">
                <span className="text-[15px] font-bold tracking-tight text-ink">
                  {t('appName')}
                </span>
                <span className="rounded bg-surface-subtle px-1.5 py-0.5 font-mono text-[10px] text-ink-muted">
                  v{data.version}
                </span>
              </div>
              {cliUpdate?.update_available && cliUpdate.latest_version ? (
                <button
                  type="button"
                  onClick={() => navigateTab('settings')}
                  className="mt-0.5 inline-flex items-center gap-1 rounded-full bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-amber-700 hover:bg-amber-500/25 dark:text-amber-300"
                >
                  <span className="h-1.5 w-1.5 rounded-full bg-amber-500" />
                  {t('sidebarNewVersionBadge', { latest: cliUpdate.latest_version })}
                </button>
              ) : (
                <div
                  className="truncate font-mono text-[11px] text-ink-muted"
                  title={data.project_root}
                >
                  {basenameOf(data.project_root)}
                </div>
              )}
            </div>
          </div>
        </div>

        {/* Navigation (4 clean tabs) */}
        <nav className="flex-1 space-y-1 px-3 py-1">
          {navItems.map((item) => {
            const Icon = item.icon;
            const active = activeNavTab === item.key;
            return (
              <button
                key={item.key}
                type="button"
                onClick={() => navigateTab(item.key)}
                className={`pressable flex w-full items-center gap-2.5 rounded-xl px-3 py-2 text-[13.5px] font-medium transition-colors ${
                  active
                    ? 'bg-accent-soft text-accent'
                    : 'text-ink-secondary hover:bg-surface-subtle hover:text-ink'
                }`}
              >
                <Icon
                  className={`h-4 w-4 shrink-0 ${active ? 'text-accent' : 'text-ink-muted'}`}
                />
                <span className="flex-1 truncate text-left">{item.label}</span>
                {item.hasAlert && (
                  <span
                    className="h-2 w-2 rounded-full bg-amber-500"
                    title={t('skillsUpdatesBanner', { n: outdatedCount })}
                  />
                )}
                {item.badge !== undefined && (
                  <span
                    className={`rounded-full px-1.5 py-0.5 font-mono text-[11px] tabular-nums ${
                      active
                        ? 'bg-accent/15 text-accent'
                        : 'bg-surface-subtle text-ink-muted'
                    }`}
                  >
                    {item.badge}
                  </span>
                )}
              </button>
            );
          })}
        </nav>

        {/* Bottom Status & Preferences Dock */}
        <div className="space-y-2.5 border-t border-border p-3">
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              disabled={syncing}
              onClick={checkError ? onRecheckSync : onSyncNow}
              title={syncSummaryTitle}
              className={`pressable flex min-w-0 flex-1 items-center gap-2 rounded-xl border px-3 py-2 text-left text-xs font-medium transition-colors disabled:opacity-60 ${
                inSync
                  ? 'border-border bg-surface-subtle/60 text-ink-secondary hover:bg-surface-subtle'
                  : checkError
                    ? 'border-rose-300/80 bg-rose-50 text-rose-800 hover:bg-rose-100 dark:border-rose-700/50 dark:bg-rose-950/35 dark:text-rose-300'
                    : 'border-amber-300/80 bg-amber-50 text-amber-800 hover:bg-amber-100 dark:border-amber-700/50 dark:bg-amber-950/35 dark:text-amber-300'
              }`}
            >
              {syncing ? (
                <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin text-accent" />
              ) : inSync ? (
                <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-emerald-500" />
              ) : checkError ? (
                <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-rose-500" />
              ) : (
                <RefreshCw className="h-3.5 w-3.5 shrink-0 text-amber-500" />
              )}
              <span className="flex-1 truncate">
                {syncing
                  ? t('syncSyncing')
                  : inSync
                    ? t('syncSynced')
                    : checkError
                      ? t('syncCheckFailed')
                      : t('syncPending', { n: pendingChanges })}
              </span>
              {!syncing && !inSync && (
                <span
                  className={`shrink-0 rounded-md px-1.5 py-0.5 text-[10px] font-semibold text-white ${
                    checkError ? 'bg-rose-500' : 'bg-amber-500'
                  }`}
                >
                  {checkError ? t('syncRetry') : t('syncNow')}
                </span>
              )}
            </button>

            {!syncing && !inSync && hasSyncDetails && (
              <Popover.Root>
                <Popover.Trigger
                  aria-label={t('syncDetailsButtonLabel')}
                  title={t('syncDetailsButtonLabel')}
                  className={`pressable flex h-8 w-8 shrink-0 items-center justify-center rounded-xl border transition-colors ${
                    checkError
                      ? 'border-rose-300/80 bg-rose-50 text-rose-700 hover:bg-rose-100 dark:border-rose-700/50 dark:bg-rose-950/35 dark:text-rose-300'
                      : 'border-amber-300/80 bg-amber-50 text-amber-700 hover:bg-amber-100 dark:border-amber-700/50 dark:bg-amber-950/35 dark:text-amber-300'
                  }`}
                >
                  <Info className="h-3.5 w-3.5" />
                </Popover.Trigger>
                <Popover.Portal>
                  <Popover.Positioner side="top" sideOffset={8} align="start" className="z-50">
                    <Popover.Popup className="base-popup w-80 max-w-[calc(100vw-2rem)] rounded-xl border border-border bg-surface p-3 text-xs shadow-xl">
                      <div className="font-semibold text-ink">
                        {checkError ? t('syncErrorDetailsTitle') : t('syncDetailsTitle')}
                      </div>
                      {checkError ? (
                        <p className="mt-2 rounded-lg bg-rose-50 p-2 font-mono text-[11px] break-words text-rose-800 dark:bg-rose-950/40 dark:text-rose-200">
                          {checkError}
                        </p>
                      ) : (
                        <div className="mt-2 space-y-2">
                          {syncStatus && syncStatus.affected_tools.length > 0 && (
                            <div className="text-[11px] text-ink-muted">
                              {t('syncAffectedTools', {
                                tools: syncStatus.affected_tools.join(', '),
                              })}
                            </div>
                          )}
                          {driftItems.length > 0 && (
                            <ul className="max-h-52 space-y-1.5 overflow-y-auto pr-1">
                              {driftItems.map((item, idx) => (
                                <li
                                  key={`${item.kind}-${item.path}-${idx}`}
                                  className="rounded-lg bg-surface-subtle/80 px-2 py-1.5"
                                >
                                  <div className="flex items-center gap-1.5">
                                    <span className="rounded bg-amber-500/15 px-1.5 py-0.5 font-mono text-[10px] text-amber-800 dark:text-amber-300">
                                      {item.kind}
                                    </span>
                                    <span
                                      className="truncate font-mono text-[11px] text-ink"
                                      title={item.path}
                                    >
                                      {basenameOf(item.path)}
                                    </span>
                                  </div>
                                  <p className="mt-1 text-[11px] leading-snug text-ink-muted break-words">
                                    {item.detail}
                                  </p>
                                </li>
                              ))}
                            </ul>
                          )}
                          {pendingChanges > driftItems.length && driftItems.length > 0 && (
                            <div className="text-[11px] text-ink-muted">
                              {t('syncMoreItems', { n: pendingChanges - driftItems.length })}
                            </div>
                          )}
                        </div>
                      )}
                    </Popover.Popup>
                  </Popover.Positioner>
                </Popover.Portal>
              </Popover.Root>
            )}
          </div>

          <div className="flex items-center gap-1.5">
            <Menu.Root>
              <Menu.Trigger className="pressable flex min-w-0 flex-1 items-center gap-1.5 rounded-xl border border-border bg-surface px-2.5 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink">
                <Globe className="h-3.5 w-3.5 shrink-0 text-ink-muted" />
                <span className="truncate">{currentLangLabel}</span>
              </Menu.Trigger>
              <Menu.Portal>
                <Menu.Positioner side="top" sideOffset={6} align="start" className="z-50">
                  <Menu.Popup className="base-popup min-w-[152px] rounded-xl border border-border bg-surface p-1 text-xs shadow-xl">
                    {data.supported_langs.map((item) => (
                      <Menu.Item
                        key={item.code}
                        onClick={() => onUpdateSettings({ ui_lang: item.code })}
                        className={`flex cursor-pointer items-center justify-between rounded-lg px-2.5 py-1.5 outline-none data-[highlighted]:bg-surface-subtle ${
                          data.settings.ui_lang === item.code
                            ? 'font-semibold text-accent'
                            : 'text-ink-secondary'
                        }`}
                      >
                        <span>{item.label}</span>
                        {data.settings.ui_lang === item.code && (
                          <span className="h-1.5 w-1.5 rounded-full bg-accent" />
                        )}
                      </Menu.Item>
                    ))}
                  </Menu.Popup>
                </Menu.Positioner>
              </Menu.Portal>
            </Menu.Root>

            <button
              type="button"
              onClick={() =>
                onUpdateSettings({
                  theme: themeMode === 'dark' ? 'light' : 'dark',
                })
              }
              className="pressable flex h-8 w-8 shrink-0 items-center justify-center rounded-xl border border-border bg-surface text-ink-secondary hover:bg-surface-subtle hover:text-ink"
              title={t('themeToggle')}
              aria-label={t('themeToggle')}
            >
              {themeMode === 'dark' ? (
                <Sun className="h-3.5 w-3.5" />
              ) : (
                <Moon className="h-3.5 w-3.5" />
              )}
            </button>
          </div>
        </div>
      </aside>

      {/* Main Content Workspace */}
      <main ref={mainRef} className="min-w-0 flex-1 overflow-y-auto px-6 py-6 lg:px-8">
        {route.kind === 'scene' && currentScene ? (
          <SceneDetailView
            scene={currentScene}
            library={data.library}
            autoSync={data.settings.auto_sync}
            globalForceSceneSubdir={Boolean(data.force_scene_subdir)}
            onBack={() => navigateTab('layer1')}
            onMutated={onRefresh}
            onToggleSceneEnabled={onToggleSceneEnabled}
            onToggleMemberEnabled={onToggleMemberEnabled}
            onUpdateSceneSkills={onUpdateSceneSkills}
            onUpdateSingleSkill={onUpdateSingle}
            onOpenSkill={(skillId, initialTab) =>
              setDrawer({ open: true, mode: 'edit', skillId, initialTab })
            }
          />
        ) : activeNavTab === 'layer1' ? (
          <Layer1View
            data={data}
            autoSync={data.settings.auto_sync}
            onToggleDirect={onToggleDirect}
            onToggleSceneEnabled={onToggleSceneEnabled}
            onUpdateSingleSkill={onUpdateSingle}
            onUpdateSceneSkills={onUpdateSceneSkills}
            onOpenSkill={(skillId, initialTab) =>
              setDrawer({ open: true, mode: 'edit', skillId, initialTab })
            }
            onCreateSkill={() => setDrawer({ open: true, mode: 'create' })}
            onOpenScene={openScenePage}
            onNavigate={navigateTab}
            onMutated={onRefresh}
          />
        ) : activeNavTab === 'skills' ? (
          <SkillsView
            data={data}
            autoSync={data.settings.auto_sync}
            checkingUpdates={checkingUpdates}
            updatingAll={updatingAll}
            onCheckUpdates={onCheckUpdates}
            onUpdateAll={onUpdateAll}
            onUpdateSingle={onUpdateSingle}
            onSaveSkillScenes={onSaveSkillScenes}
            onQuickCreateScene={onQuickCreateScene}
            onOpenSkill={(skillId, initialTab) =>
              setDrawer({ open: true, mode: 'edit', skillId, initialTab })
            }
            onCreateSkill={() => setDrawer({ open: true, mode: 'create' })}
            onOpenImport={() => setImportOpen(true)}
            onOpenScene={openScenePage}
            onNavigate={navigateTab}
            onMutated={onRefresh}
          />
        ) : activeNavTab === 'discover' ? (
          <DiscoverView
            allScenes={data.layer1.scenes}
            autoSync={data.settings.auto_sync}
            onMutated={onRefresh}
            onOpenImport={() => setImportOpen(true)}
          />
        ) : (
          <SettingsView
            data={data}
            cliUpdate={cliUpdate}
            syncing={syncing}
            checkingUpdates={checkingUpdates}
            onSyncNow={onSyncNow}
            onCheckUpdates={onCheckUpdates}
            onCheckCliUpdate={onCheckCliUpdate}
            onUpdateSettings={onUpdateSettings}
            onMutated={onRefresh}
          />
        )}
      </main>

      {/* Single-Layer Unified Skill Create / Read / Edit / 2-Pane File Explorer Drawer */}
      <SkillEditorDrawer
        state={drawer}
        onClose={() => setDrawer({ open: false })}
        allScenes={data.layer1.scenes}
        libraryById={libraryById}
        autoSync={data.settings.auto_sync}
        onMutated={onRefresh}
        onQuickCreateScene={onQuickCreateScene}
        onUpdateSingleSkill={onUpdateSingle}
        onOpenScene={openScenePage}
      />

      {/* Secondary Local / Git Import Modal */}
      <ImportLocalModal
        open={importOpen}
        onClose={() => setImportOpen(false)}
        canPickFolder={data.can_pick_folder}
        autoSync={data.settings.auto_sync}
        onMutated={onRefresh}
      />
    </div>
  );
}

function AppController() {
  const { notify } = useToast();
  const [data, setData] = useState<BootstrapData | null>(null);
  const [cliUpdate, setCliUpdate] = useState<CliUpdateStatus | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [syncStatus, setSyncStatus] = useState<SyncStatusData | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [checkingUpdates, setCheckingUpdates] = useState(false);
  const [updatingAll, setUpdatingAll] = useState(false);
  const didAutoCheckRef = useRef(false);
  const autoCheckRunningRef = useRef(false);

  const lang: LangCode = normalizeLang(data?.settings.ui_lang);
  const themeMode = resolveTheme(data?.settings.theme ?? 'light');

  useEffect(() => {
    const root = document.documentElement;
    if (themeMode === 'dark') root.classList.add('dark');
    else root.classList.remove('dark');
  }, [themeMode]);

  const fetchSyncStatus = useCallback(async () => {
    try {
      const res = await apiRequest<SyncStatusData>('/api/sync-status');
      if (res.data) setSyncStatus(res.data);
    } catch {
      // non-fatal background check
    }
  }, []);

  const fetchBootstrap = useCallback(async () => {
    try {
      const res = await apiRequest<BootstrapData>('/api/bootstrap');
      if (res.data) {
        setData(res.data);
        if (res.data.cli_update !== undefined) {
          setCliUpdate(res.data.cli_update ?? null);
        }
        setLoadError(null);
      }
    } catch (err) {
      setLoadError(err instanceof Error ? err.message : String(err));
    }
  }, []);

  const refreshAll = useCallback(async () => {
    await fetchBootstrap();
    fetchSyncStatus();
  }, [fetchBootstrap, fetchSyncStatus]);

  useEffect(() => {
    fetchBootstrap().then(() => {
      fetchSyncStatus();
    });
  }, [fetchBootstrap, fetchSyncStatus]);

  const formatSyncFailure = useCallback(
    (err: string) =>
      lang === 'en'
        ? `Saved, but auto-sync failed: ${err}`
        : `操作已保存，但自动同步失败：${err}`,
    [lang],
  );

  const handleCheckCliUpdate = useCallback(
    async (force = false) => {
      try {
        const res = await apiRequest<CliUpdateStatus>(
          `/api/self-update/check${force ? '?force=true' : ''}`,
        );
        if (res.data) {
          setCliUpdate(res.data);
          if (force) {
            if (res.data.update_available && res.data.latest_version) {
              notify(
                lang === 'en'
                  ? `New SkillScene v${res.data.latest_version} is available`
                  : `发现 SkillScene 新版本 v${res.data.latest_version}`,
                'info',
              );
            } else {
              notify(
                lang === 'en'
                  ? `SkillScene v${res.data.current_version} is up to date`
                  : `SkillScene v${res.data.current_version} 已是最新版本`,
                'info',
              );
            }
          }
        }
      } catch (err) {
        if (force) {
          notify(err instanceof Error ? err.message : String(err), 'error');
        }
      }
    },
    [lang, notify],
  );

  const runPeriodicCheckIfDue = useCallback(
    (snapshot: BootstrapData) => {
      if (!snapshot.settings.auto_check_updates || autoCheckRunningRef.current) return;
      const intervalHours = snapshot.settings.update_interval_hours || 24;
      const cliDue = isIntervalElapsed(
        snapshot.settings.cli_update_checked_at,
        intervalHours,
      );
      const skillsDue =
        snapshot.library.length > 0 &&
        isIntervalElapsed(snapshot.updates_summary.last_checked_at, intervalHours);
      if (!cliDue && !skillsDue) return;

      autoCheckRunningRef.current = true;
      const tasks: Promise<void>[] = [];
      if (cliDue) {
        tasks.push(
          apiRequest<CliUpdateStatus>('/api/self-update/check')
            .then((res) => {
              if (res.data) setCliUpdate(res.data);
            })
            .catch(() => {}),
        );
      }
      if (skillsDue) {
        tasks.push(
          apiRequest<
            {
              report: { outdated_count: number };
              auto_applied?: { updated: unknown[] } | null;
            } & SyncResultFields
          >('/api/updates/check', {
            method: 'POST',
            body: { auto_apply_if_enabled: true },
          })
            .then((res) => {
              const syncError = getSyncError(res);
              if (syncError) {
                notify(formatSyncFailure(syncError), 'error');
              }
              if (
                (res.data?.report?.outdated_count ?? 0) > 0 ||
                (res.data?.auto_applied?.updated?.length ?? 0) > 0 ||
                Boolean(syncError)
              ) {
                refreshAll();
              }
            })
            .catch(() => {}),
        );
      }
      Promise.all(tasks).finally(() => {
        autoCheckRunningRef.current = false;
      });
    },
    [formatSyncFailure, notify, refreshAll],
  );

  useEffect(() => {
    if (!data) return;
    if (!didAutoCheckRef.current) {
      didAutoCheckRef.current = true;
      const timer = window.setTimeout(() => runPeriodicCheckIfDue(data), 800);
      return () => window.clearTimeout(timer);
    }
    return undefined;
  }, [data, runPeriodicCheckIfDue]);

  // Keep long-running Web UI tabs fresh by checking once every 15 minutes whether the interval elapsed
  useEffect(() => {
    if (!data || !data.settings.auto_check_updates) return;
    const poll = window.setInterval(() => {
      runPeriodicCheckIfDue(data);
    }, 15 * 60 * 1000);
    return () => window.clearInterval(poll);
  }, [data, runPeriodicCheckIfDue]);

  const handleSyncNow = useCallback(async () => {
    setSyncing(true);
    try {
      await apiRequest('/api/sync', { method: 'POST' });
      notify(
        lang === 'en' ? 'Synced to all enabled AI tools' : '已同步到所有启用的 AI 工具',
        'success',
      );
      await refreshAll();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSyncing(false);
    }
  }, [lang, notify, refreshAll]);

  const handleCheckUpdates = useCallback(async () => {
    setCheckingUpdates(true);
    try {
      const res = await apiRequest<{ report: { outdated_count: number } }>(
        '/api/updates/check',
        { method: 'POST', body: { auto_apply_if_enabled: false } },
      );
      const count = res.data?.report?.outdated_count ?? 0;
      await fetchBootstrap();
      if (count === 0) {
        notify(
          lang === 'en' ? 'All skills are up to date' : '全部技能已是最新版本',
          'info',
        );
      } else {
        notify(
          lang === 'en'
            ? `${count} skill updates available`
            : `发现 ${count} 个技能可更新`,
          'success',
        );
      }
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setCheckingUpdates(false);
    }
  }, [fetchBootstrap, lang, notify]);

  const handleUpdateAll = useCallback(async () => {
    setUpdatingAll(true);
    try {
      const res = await apiRequest<BatchUpdateResultFields & SyncResultFields>(
        '/api/updates/apply',
        {
          method: 'POST',
          body: {
            allow_removals: true,
            auto_sync: data?.settings.auto_sync ?? true,
          },
        },
      );
      const count = res.data?.result?.updated?.length ?? 0;
      const failed = res.data?.result?.failed ?? [];
      const syncError = getSyncError(res);
      if (syncError) {
        notify(formatSyncFailure(syncError), 'error');
      } else if (count === 0 && failed.length > 0) {
        notify(
          lang === 'en'
            ? `Failed to update ${failed.length} skill(s): ${formatUpdateFailures(failed)}`
            : `${failed.length} 个技能更新失败：${formatUpdateFailures(failed)}`,
          'error',
        );
      } else if (count === 0) {
        notify(
          lang === 'en' ? 'All skills are up to date' : '全部技能已是最新版本',
          'info',
        );
      } else {
        const synced = Boolean(res.data?.synced);
        notify(
          lang === 'en'
            ? synced
              ? `Updated ${count} skills and synced`
              : `Updated ${count} skills`
            : synced
              ? `已更新 ${count} 个技能并同步`
              : `已更新 ${count} 个技能`,
          'success',
        );
        if (failed.length > 0) {
          notify(
            lang === 'en'
              ? `${failed.length} skill(s) failed to update: ${formatUpdateFailures(failed)}`
              : `另有 ${failed.length} 个技能更新失败：${formatUpdateFailures(failed)}`,
            'error',
          );
        }
      }
      await refreshAll();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setUpdatingAll(false);
    }
  }, [data?.settings.auto_sync, formatSyncFailure, lang, notify, refreshAll]);

  const handleUpdateSingle = useCallback(
    async (skillId: string) => {
      try {
        const res = await apiRequest<BatchUpdateResultFields & SyncResultFields>(
          '/api/updates/apply',
          {
            method: 'POST',
            body: {
              skill_ids: [skillId],
              allow_removals: true,
              auto_sync: data?.settings.auto_sync ?? true,
            },
          },
        );
        const count = res.data?.result?.updated?.length ?? 0;
        const failed = res.data?.result?.failed ?? [];
        const syncError = getSyncError(res);
        if (syncError) {
          notify(formatSyncFailure(syncError), 'error');
        } else if (failed.length > 0) {
          notify(
            lang === 'en'
              ? `Failed to update "${skillId}": ${failed[0].error}`
              : `更新「${skillId}」失败：${failed[0].error}`,
            'error',
          );
        } else if (count === 0) {
          notify(
            lang === 'en'
              ? `"${skillId}" is already up to date`
              : `「${skillId}」已是最新版本`,
            'info',
          );
        } else {
          const synced = Boolean(res.data?.synced);
          notify(
            lang === 'en'
              ? synced
                ? `Updated "${skillId}" and synced`
                : `Updated "${skillId}"`
              : synced
                ? `已更新「${skillId}」并同步`
                : `已更新「${skillId}」`,
            'success',
          );
        }
        await refreshAll();
      } catch (err) {
        notify(err instanceof Error ? err.message : String(err), 'error');
      }
    },
    [data?.settings.auto_sync, formatSyncFailure, lang, notify, refreshAll],
  );

  // Batch update all outdated (or all remote) skills inside a scene in 1 click!
  const handleUpdateSceneSkills = useCallback(
    async (scene: Layer1Scene) => {
      const targetIds =
        scene.outdated_count > 0
          ? scene.members.filter((m) => m.update_available).map((m) => m.id)
          : scene.updatable_skill_ids;
      if (targetIds.length === 0) {
        notify(
          lang === 'en'
            ? 'No remote skills in this scene need updating'
            : '该场景内暂无需要更新的远端技能',
          'info',
        );
        return;
      }
      try {
        const res = await apiRequest<BatchUpdateResultFields & SyncResultFields>(
          '/api/updates/apply',
          {
            method: 'POST',
            body: {
              skill_ids: targetIds,
              allow_removals: true,
              auto_sync: data?.settings.auto_sync ?? true,
            },
          },
        );
        const count = res.data?.result?.updated?.length ?? 0;
        const failed = res.data?.result?.failed ?? [];
        const syncError = getSyncError(res);
        if (syncError) {
          notify(formatSyncFailure(syncError), 'error');
        } else if (count > 0) {
          const synced = Boolean(res.data?.synced);
          notify(
            lang === 'en'
              ? synced
                ? `Updated ${count} skills in "${scene.scene_id}" and synced`
                : `Updated ${count} skills in "${scene.scene_id}"`
              : synced
                ? `已更新场景「${scene.scene_id}」内的 ${count} 个技能并同步`
                : `已更新场景「${scene.scene_id}」内的 ${count} 个技能`,
            'success',
          );
          if (failed.length > 0) {
            notify(
              lang === 'en'
                ? `${failed.length} skill(s) failed to update: ${formatUpdateFailures(failed)}`
                : `另有 ${failed.length} 个技能更新失败：${formatUpdateFailures(failed)}`,
              'error',
            );
          }
        } else if (failed.length > 0) {
          notify(
            lang === 'en'
              ? `Failed to update skills in "${scene.scene_id}": ${formatUpdateFailures(failed)}`
              : `场景「${scene.scene_id}」内技能更新失败：${formatUpdateFailures(failed)}`,
            'error',
          );
        } else {
          notify(
            lang === 'en'
              ? `All skills in "${scene.scene_id}" are up to date`
              : `场景「${scene.scene_id}」内全部技能已是最新版`,
            'info',
          );
        }
        await refreshAll();
      } catch (err) {
        notify(err instanceof Error ? err.message : String(err), 'error');
      }
    },
    [data?.settings.auto_sync, formatSyncFailure, lang, notify, refreshAll],
  );

  const handleToggleDirect = useCallback(
    async (skillId: string, next: boolean) => {
      try {
        const res = await apiRequest<SyncResultFields>(
          `/api/library/${encodeURIComponent(skillId)}/placement`,
          {
            method: 'PUT',
            body: {
              direct: next,
              scope: 'global',
              auto_sync: data?.settings.auto_sync ?? true,
            },
          },
        );
        const syncError = getSyncError(res);
        if (syncError) notify(formatSyncFailure(syncError), 'error');
        await refreshAll();
      } catch (err) {
        notify(err instanceof Error ? err.message : String(err), 'error');
      }
    },
    [data?.settings.auto_sync, formatSyncFailure, notify, refreshAll],
  );

  const handleToggleSceneEnabled = useCallback(
    async (sceneId: string, next: boolean) => {
      try {
        const res = await apiRequest<SyncResultFields>(
          `/api/scenes/${encodeURIComponent(sceneId)}/enabled`,
          {
            method: 'PUT',
            body: {
              enabled: next,
              scope: 'global',
              auto_sync: data?.settings.auto_sync ?? true,
            },
          },
        );
        const syncError = getSyncError(res);
        if (syncError) notify(formatSyncFailure(syncError), 'error');
        await refreshAll();
      } catch (err) {
        notify(err instanceof Error ? err.message : String(err), 'error');
      }
    },
    [data?.settings.auto_sync, formatSyncFailure, notify, refreshAll],
  );

  const handleToggleMemberEnabled = useCallback(
    async (sceneId: string, skillId: string, next: boolean) => {
      try {
        const res = await apiRequest<SyncResultFields>(
          `/api/scenes/${encodeURIComponent(sceneId)}/skills/${encodeURIComponent(skillId)}/enabled`,
          {
            method: 'PUT',
            body: {
              enabled: next,
              scope: 'global',
              auto_sync: data?.settings.auto_sync ?? true,
            },
          },
        );
        const syncError = getSyncError(res);
        if (syncError) notify(formatSyncFailure(syncError), 'error');
        await refreshAll();
      } catch (err) {
        notify(err instanceof Error ? err.message : String(err), 'error');
      }
    },
    [data?.settings.auto_sync, formatSyncFailure, notify, refreshAll],
  );

  const handleSaveSkillScenes = useCallback(
    async (skillId: string, nextScenes: string[]) => {
      try {
        const res = await apiRequest<SyncResultFields>(
          `/api/library/${encodeURIComponent(skillId)}/placement`,
          {
            method: 'PUT',
            body: {
              scenes: nextScenes,
              scope: 'global',
              auto_sync: data?.settings.auto_sync ?? true,
            },
          },
        );
        const syncError = getSyncError(res);
        if (syncError) {
          notify(formatSyncFailure(syncError), 'error');
        } else {
          notify(
            lang === 'en' ? 'Updated scenes and synced' : '已更新所属场景并同步',
            'success',
          );
        }
        await refreshAll();
      } catch (err) {
        notify(err instanceof Error ? err.message : String(err), 'error');
      }
    },
    [data?.settings.auto_sync, formatSyncFailure, lang, notify, refreshAll],
  );

  const handleQuickCreateScene = useCallback(async (sceneId: string) => {
    await apiRequest('/api/scenes', {
      method: 'POST',
      body: {
        id: sceneId,
        description: `Skills for ${sceneId}`,
        mode: 'implicit',
        scope: 'global',
      },
    });
  }, []);

  const handleUpdateSettings = useCallback(
    async (patch: Partial<AppSettings>) => {
      setData((prev) =>
        prev ? { ...prev, settings: { ...prev.settings, ...patch } } : prev,
      );
      try {
        const res = await apiRequest<AppSettings>('/api/settings', {
          method: 'PUT',
          body: patch,
        });
        if (res.data) {
          setData((prev) => (prev ? { ...prev, settings: res.data! } : prev));
        }
      } catch (err) {
        notify(err instanceof Error ? err.message : String(err), 'error');
        fetchBootstrap();
      }
    },
    [fetchBootstrap, notify],
  );

  if (loadError && !data) {
    return (
      <div className="flex h-full flex-col items-center justify-center gap-3 bg-canvas p-6 text-center">
        <div className="text-base font-semibold text-ink">
          SkillScene UI failed to connect
        </div>
        <p className="text-xs text-ink-muted">{loadError}</p>
        <button
          type="button"
          onClick={fetchBootstrap}
          className="rounded-xl bg-accent px-4 py-2 text-xs font-medium text-white"
        >
          Retry
        </button>
      </div>
    );
  }

  if (!data) {
    return (
      <div className="flex h-full items-center justify-center gap-2.5 bg-canvas text-xs text-ink-muted">
        <Loader2 className="h-4 w-4 animate-spin text-accent" />
        <span>Loading SkillScene…</span>
      </div>
    );
  }

  return (
    <I18nProvider lang={lang}>
      <StudioShell
        data={data}
        cliUpdate={cliUpdate}
        syncStatus={syncStatus}
        syncing={syncing}
        checkingUpdates={checkingUpdates}
        updatingAll={updatingAll}
        onSyncNow={handleSyncNow}
        onRecheckSync={fetchSyncStatus}
        onCheckUpdates={handleCheckUpdates}
        onCheckCliUpdate={handleCheckCliUpdate}
        onUpdateAll={handleUpdateAll}
        onUpdateSingle={handleUpdateSingle}
        onUpdateSceneSkills={handleUpdateSceneSkills}
        onToggleDirect={handleToggleDirect}
        onToggleSceneEnabled={handleToggleSceneEnabled}
        onToggleMemberEnabled={handleToggleMemberEnabled}
        onSaveSkillScenes={handleSaveSkillScenes}
        onQuickCreateScene={handleQuickCreateScene}
        onUpdateSettings={handleUpdateSettings}
        onRefresh={refreshAll}
        themeMode={themeMode}
      />
    </I18nProvider>
  );
}

export function App() {
  return (
    <ToastProvider>
      <AppController />
    </ToastProvider>
  );
}
export default App;
