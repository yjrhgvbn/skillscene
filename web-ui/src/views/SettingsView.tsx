import { useEffect, useMemo, useState } from 'react';
import { Dialog } from '@base-ui/react/dialog';
import {
  ArrowUpCircle,
  BarChart3,
  Check,
  ChevronDown,
  ChevronRight,
  Clock,
  ExternalLink,
  FolderGit2,
  FolderInput,
  Globe,
  History,
  Layers,
  Loader2,
  Plus,
  RefreshCw,
  RotateCcw,
  Save,
  Search,
  Sparkles,
  Trash2,
  Wrench,
  X,
  Zap,
} from 'lucide-react';
import type {
  AppSettings,
  BootstrapData,
  CliUpdateStatus,
  HostBudgetSummary,
  LangCode,
  ProjectSubdirsInfo,
  ScheduleStatus,
  SnapshotSummary,
  SubdirMode,
  SubdirPlacementRule,
} from '../types/api';
import {
  apiRequest,
  getSyncError,
  triggerAutoSync,
  type SyncResultFields,
} from '../lib/api';
import { formatShortDate } from '../lib/markdown';
import { useI18n } from '../i18n/translations';
import { useToast } from '../components/ui/ToastProvider';
import { ToggleSwitch } from '../components/ui/ToggleSwitch';
import { MarkdownView } from '../components/ui/MarkdownView';

interface SettingsViewProps {
  data: BootstrapData;
  cliUpdate: CliUpdateStatus | null;
  syncing: boolean;
  checkingUpdates: boolean;
  onSyncNow: () => Promise<void>;
  onCheckUpdates: () => Promise<void>;
  onCheckCliUpdate: (force?: boolean) => Promise<void>;
  onUpdateSettings: (patch: Partial<AppSettings>) => Promise<void>;
  onMutated: () => Promise<void>;
}

const UPDATE_INTERVAL_PRESETS = [6, 12, 24, 72, 168];

export function SettingsView({
  data,
  cliUpdate,
  syncing,
  checkingUpdates,
  onSyncNow,
  onCheckUpdates,
  onCheckCliUpdate,
  onUpdateSettings,
  onMutated,
}: SettingsViewProps) {
  const { t, lang } = useI18n();
  const { notify } = useToast();

  // AI Tools dialogs
  const [allToolsOpen, setAllToolsOpen] = useState(false);
  const [toolSearch, setToolSearch] = useState('');
  const [customToolOpen, setCustomToolOpen] = useState(false);
  const [ctKey, setCtKey] = useState('');
  const [ctName, setCtName] = useState('');
  const [ctGlobal, setCtGlobal] = useState('');
  const [ctProject, setCtProject] = useState('');
  const [savingTargets, setSavingTargets] = useState(false);

  // Subdirectory placement (Req 10)
  const [savingSceneSubdir, setSavingSceneSubdir] = useState(false);
  const [subdirsInfo, setSubdirsInfo] = useState<ProjectSubdirsInfo | null>(null);
  const [subdirMode, setSubdirMode] = useState<SubdirMode>(data.subdirs.subdir_mode);
  const [rules, setRules] = useState<SubdirPlacementRule[]>(data.subdirs.rules);
  const [savingSubdirs, setSavingSubdirs] = useState(false);
  const [newRulePath, setNewRulePath] = useState('');

  // Multi-language management skill (Req 5)
  const [metaLangDraft, setMetaLangDraft] = useState<LangCode>(
    data.settings.meta_skill_lang,
  );
  const [syncingMetaLang, setSyncingMetaLang] = useState(false);
  const [metaPreviewOpen, setMetaPreviewOpen] = useState(false);
  const [metaPreviewMd, setMetaPreviewMd] = useState('');
  const [loadingMetaPreview, setLoadingMetaPreview] = useState(false);

  // Snapshots & Lazy Budgets
  const [snapshots, setSnapshots] = useState<SnapshotSummary[]>([]);
  const [snapVisible, setSnapVisible] = useState(5);
  const [undoingId, setUndoingId] = useState<string | null>(null);
  const [budgets, setBudgets] = useState<HostBudgetSummary[] | null>(null);
  const [loadingBudgets, setLoadingBudgets] = useState(false);

  // GitHub mirror, OS schedule, and CLI self-update
  const [mirrorDraft, setMirrorDraft] = useState(data.settings.github_mirror ?? '');
  const [savingMirror, setSavingMirror] = useState(false);
  const [schedule, setSchedule] = useState<ScheduleStatus | null>(data.schedule ?? null);
  const [savingSchedule, setSavingSchedule] = useState(false);
  const [runningScheduleNow, setRunningScheduleNow] = useState(false);
  const [checkingCli, setCheckingCli] = useState(false);
  const [upgradingCli, setUpgradingCli] = useState(false);

  // Keep local state in sync when bootstrap reloads
  useEffect(() => {
    setSubdirMode(data.subdirs.subdir_mode);
    setRules(data.subdirs.rules);
    setMetaLangDraft(data.settings.meta_skill_lang);
    setMirrorDraft(data.settings.github_mirror ?? '');
    if (data.schedule !== undefined) {
      setSchedule(data.schedule ?? null);
    }
  }, [
    data.subdirs.subdir_mode,
    data.subdirs.rules,
    data.settings.meta_skill_lang,
    data.settings.github_mirror,
    data.schedule,
  ]);

  // Fetch detected subdirs + recent snapshots lazily on Settings mount
  useEffect(() => {
    let cancelled = false;
    apiRequest<ProjectSubdirsInfo>('/api/project/subdirs')
      .then((res) => {
        if (!cancelled && res.data) {
          setSubdirsInfo(res.data);
          setSubdirMode(res.data.subdir_mode);
          setRules(res.data.rules);
        }
      })
      .catch(() => {});

    apiRequest<{ snapshots: SnapshotSummary[] }>('/api/snapshots?limit=25')
      .then((res) => {
        if (!cancelled && res.data) {
          setSnapshots(res.data.snapshots);
        }
      })
      .catch(() => {});

    return () => {
      cancelled = true;
    };
  }, []);

  // Load meta-skill preview whenever open or language changes
  useEffect(() => {
    if (!metaPreviewOpen) return;
    let cancelled = false;
    setLoadingMetaPreview(true);
    apiRequest<{ content: string }>(
      `/api/meta-skill/preview?lang=${encodeURIComponent(metaLangDraft)}`,
    )
      .then((res) => {
        if (!cancelled) setMetaPreviewMd(res.data?.content || '');
      })
      .catch(() => {})
      .finally(() => {
        if (!cancelled) setLoadingMetaPreview(false);
      });
    return () => {
      cancelled = true;
    };
  }, [metaPreviewOpen, metaLangDraft]);

  const activeTargetsSet = useMemo(
    () => new Set(data.tools.global_targets),
    [data.tools.global_targets],
  );

  // Featured tools: keep main grid compact & crisp (enabled + custom + up to 6 natively-detected tools)
  const featuredTools = useMemo(() => {
    const enabledOrCustom = data.tools.tools.filter(
      (tool) => activeTargetsSet.has(tool.key) || tool.is_custom,
    );
    const enabledKeys = new Set(enabledOrCustom.map((t) => t.key));
    const nativeDetected = data.tools.tools.filter(
      (tool) =>
        !enabledKeys.has(tool.key) &&
        tool.detected &&
        !tool.global_skills_dir.includes('.agents/'),
    );
    const sharedDetected = data.tools.tools.filter(
      (tool) =>
        !enabledKeys.has(tool.key) &&
        tool.detected &&
        tool.global_skills_dir.includes('.agents/'),
    );
    const extraSlots = Math.max(3, 9 - enabledOrCustom.length);
    const extra = [...nativeDetected, ...sharedDetected].slice(0, extraSlots);
    return [...enabledOrCustom, ...extra];
  }, [data.tools.tools, activeTargetsSet]);

  const filteredAllTools = useMemo(() => {
    const q = toolSearch.trim().toLowerCase();
    return data.tools.tools.filter((tool) => {
      if (!q) return true;
      return (
        tool.key.toLowerCase().includes(q) ||
        tool.display_name.toLowerCase().includes(q) ||
        tool.global_skills_dir.toLowerCase().includes(q)
      );
    });
  }, [data.tools.tools, toolSearch]);

  async function toggleToolTarget(key: string, enabled: boolean) {
    setSavingTargets(true);
    try {
      const next = new Set(data.tools.global_targets);
      if (enabled) next.add(key);
      else next.delete(key);
      await apiRequest('/api/tools/targets', {
        method: 'PUT',
        body: { scope: 'global', targets: Array.from(next) },
      });
      const syncError = await triggerAutoSync(data.settings.auto_sync);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('settingsToolsUpdatedToast'), 'success');
      }
      await onMutated();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSavingTargets(false);
    }
  }

  async function handleAddCustomTool(e: React.FormEvent) {
    e.preventDefault();
    if (!ctKey.trim() || !ctName.trim() || !ctGlobal.trim()) return;
    try {
      await apiRequest('/api/tools/custom', {
        method: 'POST',
        body: {
          key: ctKey.trim(),
          display_name: ctName.trim(),
          global_skills_dir: ctGlobal.trim(),
          project_skills_dir: ctProject.trim() || undefined,
        },
      });
      setCustomToolOpen(false);
      setCtKey('');
      setCtName('');
      setCtGlobal('');
      setCtProject('');
      await onMutated();
      notify(t('settingsToolsUpdatedToast'), 'success');
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    }
  }

  function addSubdirRule(pathValue?: string) {
    const clean = (pathValue ?? newRulePath).trim().replace(/^\/+|\/+$/g, '');
    if (!clean) return;
    if (rules.some((r) => r.path === clean)) {
      setNewRulePath('');
      return;
    }
    setSubdirMode('force');
    setRules((prev) => [
      ...prev,
      { path: clean, mode: 'force', skills: [], scenes: [] },
    ]);
    setNewRulePath('');
  }

  async function handleToggleGlobalForceSceneSubdir(next: boolean) {
    setSavingSceneSubdir(true);
    try {
      const res = await apiRequest<SyncResultFields>('/api/config/scene-subdir-policy', {
        method: 'PUT',
        body: {
          force_scene_subdir: next,
          auto_sync: data.settings.auto_sync,
        },
      });
      const syncError = getSyncError(res);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('settingsSceneSubdirSavedToast'), 'success');
      }
      await onMutated();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSavingSceneSubdir(false);
    }
  }

  async function handleSaveSubdirs() {
    setSavingSubdirs(true);
    try {
      const res = await apiRequest<{ subdirs: ProjectSubdirsInfo } & SyncResultFields>(
        '/api/project/subdirs',
        {
          method: 'PUT',
          body: {
            subdir_mode: subdirMode,
            rules,
            auto_sync: data.settings.auto_sync,
          },
        },
      );
      if (res.data?.subdirs) {
        setSubdirsInfo(res.data.subdirs);
      }
      const syncError = getSyncError(res);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('settingsSubdirSavedToast'), 'success');
      }
      await onMutated();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSavingSubdirs(false);
    }
  }

  async function handleSyncMetaLanguage() {
    setSyncingMetaLang(true);
    try {
      const res = await apiRequest<SyncResultFields>('/api/meta-skill/sync-language', {
        method: 'POST',
        body: { lang: metaLangDraft, auto_sync: data.settings.auto_sync },
      });
      const label =
        data.supported_langs.find((l) => l.code === metaLangDraft)?.label ||
        metaLangDraft;
      const syncError = getSyncError(res);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('settingsMetaSyncedToast', { lang: label }), 'success');
      }
      await onMutated();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSyncingMetaLang(false);
    }
  }

  async function handleUndo(snapshotId: string) {
    setUndoingId(snapshotId);
    try {
      await apiRequest('/api/undo', {
        method: 'POST',
        body: { snapshot_id: snapshotId, dry_run: false, shared: true, force: true },
      });
      notify(t('settingsUndoToast'), 'success');
      await onMutated();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setUndoingId(null);
    }
  }

  async function handleLoadBudgets() {
    setLoadingBudgets(true);
    try {
      const res = await apiRequest<{ host_budgets: HostBudgetSummary[] }>(
        '/api/overview',
      );
      setBudgets(res.data?.host_budgets ?? []);
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setLoadingBudgets(false);
    }
  }

  async function handleSaveMirror(overrideValue?: string) {
    setSavingMirror(true);
    const val = (overrideValue ?? mirrorDraft).trim();
    try {
      await onUpdateSettings({ github_mirror: val });
      if (overrideValue !== undefined) setMirrorDraft(val);
      notify(
        val ? t('settingsMirrorSavedToast') : t('settingsMirrorClearedToast'),
        'success',
      );
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSavingMirror(false);
    }
  }

  async function handleChangeInterval(hours: number) {
    try {
      await onUpdateSettings({ update_interval_hours: hours });
      if (schedule?.enabled) {
        const res = await apiRequest<ScheduleStatus>('/api/schedule', {
          method: 'PUT',
          body: {
            enabled: true,
            interval_hours: hours,
            allow_removals: schedule.allow_removals,
          },
        });
        if (res.data) setSchedule(res.data);
      }
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    }
  }

  async function handleToggleSchedule(enabled: boolean) {
    setSavingSchedule(true);
    try {
      const hours = data.settings.update_interval_hours || 24;
      const res = await apiRequest<ScheduleStatus>('/api/schedule', {
        method: 'PUT',
        body: {
          enabled,
          interval_hours: hours,
          allow_removals: schedule?.allow_removals ?? false,
        },
      });
      if (res.data) setSchedule(res.data);
      notify(
        enabled
          ? t('settingsScheduleEnabledToast', { n: hours })
          : t('settingsScheduleDisabledToast'),
        'success',
      );
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSavingSchedule(false);
    }
  }

  async function handleRunScheduleNow() {
    setRunningScheduleNow(true);
    try {
      const res = await apiRequest<
        { skills_updated: number; sync_error?: string | null } & SyncResultFields
      >('/api/schedule/run-now', {
        method: 'POST',
        body: { allow_removals: schedule?.allow_removals ?? false },
      });
      const syncError = getSyncError(res);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(
          t('settingsScheduleRunDoneToast', { n: res.data?.skills_updated ?? 0 }),
          'success',
        );
      }
      await onMutated();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setRunningScheduleNow(false);
    }
  }

  async function handleCheckCliNow() {
    setCheckingCli(true);
    try {
      await onCheckCliUpdate(true);
    } finally {
      setCheckingCli(false);
    }
  }

  async function handleSelfUpgrade() {
    setUpgradingCli(true);
    try {
      const res = await apiRequest<{ target_version: string }>(
        '/api/self-update/apply',
        { method: 'POST', body: {} },
      );
      const latest = res.data?.target_version || cliUpdate?.latest_version || '';
      notify(t('settingsSelfUpdateDoneToast', { latest }), 'success');
      await onCheckCliUpdate(true);
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setUpgradingCli(false);
    }
  }

  return (
    <div className="mx-auto w-full max-w-[1200px] space-y-6 pb-14">
      {/* Header */}
      <div>
        <h1 className="text-2xl font-semibold tracking-tight text-ink">
          {t('settingsTitle')}
        </h1>
        <p className="mt-1 text-sm text-ink-muted">{t('settingsSubtitle')}</p>
      </div>

      {/* SECTION 1: AI TOOLS */}
      <section className="rounded-2xl border border-border bg-surface p-6">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div>
            <div className="flex items-center gap-2">
              <Wrench className="h-4 w-4 text-accent" />
              <h2 className="text-base font-semibold text-ink">
                {t('settingsToolsTitle')}
              </h2>
              <span className="rounded-full bg-accent-soft px-2 py-0.5 text-[11px] font-medium text-accent">
                {t('settingsToolsActiveCount', {
                  n: data.tools.global_targets.length,
                })}
              </span>
            </div>
            <p className="mt-1 text-xs text-ink-muted">
              {t('settingsToolsSubtitle')}
            </p>
          </div>

          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => setCustomToolOpen(true)}
              className="pressable rounded-xl border border-border bg-surface px-3 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink"
            >
              {t('settingsToolsAddCustom')}
            </button>
            <button
              type="button"
              onClick={() => setAllToolsOpen(true)}
              className="pressable rounded-xl border border-border bg-surface px-3 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink"
            >
              {t('settingsToolsBrowseAll', { n: data.tools.total })}
            </button>
          </div>
        </div>

        <div className="mt-4 grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
          {featuredTools.map((tool) => {
            const enabled = activeTargetsSet.has(tool.key);
            return (
              <div
                key={tool.key}
                className={`flex items-center justify-between gap-3 rounded-xl border px-4 py-3 transition-colors ${
                  enabled
                    ? 'border-accent-border bg-accent-soft/45'
                    : 'border-border bg-surface'
                }`}
              >
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-1.5">
                    <span className="truncate text-xs font-semibold text-ink">
                      {tool.display_name}
                    </span>
                    {tool.detected && (
                      <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-emerald-500" />
                    )}
                  </div>
                  <div className="mt-0.5 truncate font-mono text-[11px] text-ink-muted">
                    {tool.global_skills_dir}
                  </div>
                </div>
                <ToggleSwitch
                  size="sm"
                  checked={enabled}
                  disabled={savingTargets}
                  onCheckedChange={(val) => toggleToolTarget(tool.key, val)}
                  ariaLabel={tool.display_name}
                />
              </div>
            );
          })}
        </div>
      </section>

      {/* SECTION 2: AUTO-SYNC & UPDATES (Req 2 & 12) */}
      <section className="rounded-2xl border border-border bg-surface p-6">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2">
            <RefreshCw className="h-4 w-4 text-accent" />
            <h2 className="text-base font-semibold text-ink">
              {t('settingsAutoTitle')}
            </h2>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={checkingUpdates}
              onClick={onCheckUpdates}
              className="pressable inline-flex items-center gap-1.5 rounded-xl border border-border bg-surface px-3 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink disabled:opacity-50"
            >
              <RefreshCw
                className={`h-3.5 w-3.5 ${checkingUpdates ? 'animate-spin' : ''}`}
              />
              {checkingUpdates ? t('checkingUpdates') : t('checkUpdates')}
            </button>
            <button
              type="button"
              disabled={syncing}
              onClick={onSyncNow}
              className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-3.5 py-1.5 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
            >
              {syncing && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
              {syncing ? t('syncSyncing') : t('syncNow')}
            </button>
          </div>
        </div>

        <div className="mt-4 divide-y divide-border">
          <div className="flex items-center justify-between gap-4 py-3.5">
            <div>
              <div className="text-sm font-medium text-ink">
                {t('settingsAutoSyncLabel')}
              </div>
              <p className="text-xs text-ink-muted">{t('settingsAutoSyncDesc')}</p>
            </div>
            <ToggleSwitch
              checked={data.settings.auto_sync}
              onCheckedChange={(v) => onUpdateSettings({ auto_sync: v })}
              ariaLabel={t('settingsAutoSyncLabel')}
            />
          </div>

          <div className="flex items-center justify-between gap-4 py-3.5">
            <div>
              <div className="text-sm font-medium text-ink">
                {t('settingsAutoCheckLabel')}
              </div>
              <p className="text-xs text-ink-muted">
                {t('settingsAutoCheckDesc')} ·{' '}
                {data.updates_summary.last_checked_at
                  ? t('settingsLastCheck', {
                      time: formatShortDate(data.updates_summary.last_checked_at, lang),
                    })
                  : t('settingsNeverChecked')}
              </p>
            </div>
            <ToggleSwitch
              checked={data.settings.auto_check_updates}
              onCheckedChange={(v) => onUpdateSettings({ auto_check_updates: v })}
              ariaLabel={t('settingsAutoCheckLabel')}
            />
          </div>

          <div className="flex items-center justify-between gap-4 py-3.5">
            <div>
              <div className="text-sm font-medium text-ink">
                {t('settingsAutoUpdateLabel')}
              </div>
              <p className="text-xs text-ink-muted">{t('settingsAutoUpdateDesc')}</p>
            </div>
            <ToggleSwitch
              checked={data.settings.auto_update}
              onCheckedChange={(v) => onUpdateSettings({ auto_update: v })}
              ariaLabel={t('settingsAutoUpdateLabel')}
            />
          </div>

          <div className="flex flex-wrap items-center justify-between gap-4 py-3.5">
            <div>
              <div className="flex items-center gap-1.5 text-sm font-medium text-ink">
                <Clock className="h-3.5 w-3.5 text-ink-muted" />
                <span>{t('settingsUpdateIntervalLabel')}</span>
              </div>
              <p className="text-xs text-ink-muted">{t('settingsUpdateIntervalDesc')}</p>
            </div>
            <div className="flex flex-wrap items-center gap-1.5">
              {UPDATE_INTERVAL_PRESETS.map((hours) => {
                const active = (data.settings.update_interval_hours || 24) === hours;
                const label =
                  hours >= 24 && hours % 24 === 0
                    ? t('settingsIntervalDays', { n: hours / 24 })
                    : t('settingsIntervalHours', { n: hours });
                return (
                  <button
                    key={hours}
                    type="button"
                    onClick={() => handleChangeInterval(hours)}
                    className={`pressable rounded-lg border px-2.5 py-1 text-xs font-medium transition-colors ${
                      active
                        ? 'border-accent bg-accent-soft text-accent'
                        : 'border-border bg-surface text-ink-secondary hover:bg-surface-subtle hover:text-ink'
                    }`}
                  >
                    {label}
                  </button>
                );
              })}
            </div>
          </div>

          {schedule?.supported && (
            <div className="space-y-2.5 py-3.5">
              <div className="flex items-center justify-between gap-4">
                <div className="min-w-0 flex-1">
                  <div className="text-sm font-medium text-ink">
                    {t('settingsScheduleLabel')}
                  </div>
                  <p className="text-xs text-ink-muted">
                    {t('settingsScheduleDesc', { backend: schedule.backend })}
                  </p>
                </div>
                <div className="flex items-center gap-2">
                  <button
                    type="button"
                    disabled={runningScheduleNow}
                    onClick={handleRunScheduleNow}
                    className="pressable inline-flex items-center gap-1 rounded-xl border border-border bg-surface px-2.5 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink disabled:opacity-50"
                  >
                    {runningScheduleNow && <Loader2 className="h-3 w-3 animate-spin" />}
                    {t('settingsScheduleRunNow')}
                  </button>
                  <ToggleSwitch
                    checked={schedule.enabled}
                    disabled={savingSchedule}
                    onCheckedChange={handleToggleSchedule}
                    ariaLabel={t('settingsScheduleLabel')}
                  />
                </div>
              </div>
              {schedule.enabled && (
                <div className="rounded-xl border border-border bg-surface-subtle/50 px-3 py-2 font-mono text-[11px] text-ink-muted">
                  <div>{t('settingsScheduleLogPath', { path: schedule.log_path })}</div>
                  {schedule.recent_logs.length > 0 && (
                    <div className="mt-1 truncate text-ink-secondary">
                      {schedule.recent_logs[schedule.recent_logs.length - 1]}
                    </div>
                  )}
                </div>
              )}
            </div>
          )}

          <div className="space-y-2.5 py-3.5">
            <div>
              <div className="flex items-center gap-1.5 text-sm font-medium text-ink">
                <Zap className="h-3.5 w-3.5 text-accent" />
                <span>{t('settingsMirrorLabel')}</span>
              </div>
              <p className="mt-0.5 text-xs text-ink-muted">{t('settingsMirrorDesc')}</p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <input
                type="text"
                value={mirrorDraft}
                onChange={(e) => setMirrorDraft(e.target.value)}
                onKeyDown={(e) => e.key === 'Enter' && handleSaveMirror()}
                placeholder={t('settingsMirrorPlaceholder')}
                className="min-w-[260px] flex-1 rounded-xl border border-border bg-surface px-3 py-1.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
              />
              {mirrorDraft.trim() && (
                <button
                  type="button"
                  disabled={savingMirror}
                  onClick={() => handleSaveMirror('')}
                  className="pressable rounded-xl border border-border bg-surface px-3 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink disabled:opacity-50"
                >
                  {t('settingsMirrorClear')}
                </button>
              )}
              <button
                type="button"
                disabled={savingMirror}
                onClick={() => handleSaveMirror()}
                className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-3 py-1.5 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
              >
                {savingMirror ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Save className="h-3.5 w-3.5" />
                )}
                {t('save')}
              </button>
            </div>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-4 py-3.5">
            <div>
              <div className="flex items-center gap-1.5 text-sm font-medium text-ink">
                <ArrowUpCircle className="h-3.5 w-3.5 text-accent" />
                <span>{t('settingsSelfUpdateLabel')}</span>
              </div>
              <p className="text-xs text-ink-muted">
                {cliUpdate?.update_available && cliUpdate.latest_version
                  ? t('settingsSelfUpdateAvailable', {
                      current: data.version,
                      latest: cliUpdate.latest_version,
                    })
                  : t('settingsSelfUpdateUpToDate', { current: data.version })}
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              {cliUpdate?.update_available && cliUpdate.release_url && (
                <a
                  href={cliUpdate.release_url}
                  target="_blank"
                  rel="noreferrer"
                  className="pressable inline-flex items-center gap-1 rounded-xl border border-border bg-surface px-2.5 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink"
                >
                  <ExternalLink className="h-3 w-3" />
                  {t('settingsSelfUpdateNotes')}
                </a>
              )}
              <button
                type="button"
                disabled={checkingCli}
                onClick={handleCheckCliNow}
                className="pressable inline-flex items-center gap-1.5 rounded-xl border border-border bg-surface px-3 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink disabled:opacity-50"
              >
                <RefreshCw className={`h-3.5 w-3.5 ${checkingCli ? 'animate-spin' : ''}`} />
                {t('settingsSelfUpdateCheck')}
              </button>
              {cliUpdate?.update_available && cliUpdate.latest_version && (
                <button
                  type="button"
                  disabled={upgradingCli}
                  onClick={handleSelfUpgrade}
                  className="pressable inline-flex items-center gap-1.5 rounded-xl bg-amber-500 px-3 py-1.5 text-xs font-medium text-white hover:bg-amber-600 disabled:opacity-50"
                >
                  {upgradingCli && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                  {upgradingCli
                    ? t('settingsSelfUpdateUpgrading')
                    : t('settingsSelfUpdateUpgrade', {
                        latest: cliUpdate.latest_version,
                      })}
                </button>
              )}
            </div>
          </div>
        </div>
      </section>

      {/* SECTION 2.5: SCENE INTERNAL SUBDIR POLICY (SCRIPTED SKILLS) */}
      <section className="rounded-2xl border border-border bg-surface p-6">
        <div className="flex items-center justify-between gap-4">
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2">
              <FolderInput className="h-4 w-4 text-accent" />
              <h2 className="text-base font-semibold text-ink">
                {t('settingsSceneSubdirTitle')}
              </h2>
            </div>
            <div className="mt-2.5 text-sm font-medium text-ink">
              {t('settingsSceneSubdirLabel')}
            </div>
            <p className="mt-1 text-xs leading-relaxed text-ink-muted">
              {t('settingsSceneSubdirDesc')}
            </p>
          </div>
          <ToggleSwitch
            checked={Boolean(data.force_scene_subdir)}
            disabled={savingSceneSubdir}
            onCheckedChange={handleToggleGlobalForceSceneSubdir}
            ariaLabel={t('settingsSceneSubdirLabel')}
          />
        </div>
      </section>

      {/* SECTION 3: SUBDIRECTORY PLACEMENT (Req 10) */}
      <section className="rounded-2xl border border-border bg-surface p-6">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div>
            <div className="flex items-center gap-2">
              <FolderGit2 className="h-4 w-4 text-accent" />
              <h2 className="text-base font-semibold text-ink">
                {t('settingsSubdirTitle')}
              </h2>
            </div>
            <p className="mt-1 text-xs text-ink-muted">
              {t('settingsSubdirSubtitle')}
            </p>
            <div className="mt-1 font-mono text-[11px] text-ink-muted">
              {t('settingsSubdirProjectPath', { path: data.project_root })}
            </div>
          </div>

          <button
            type="button"
            disabled={savingSubdirs}
            onClick={handleSaveSubdirs}
            className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-3.5 py-2 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
          >
            {savingSubdirs ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <Save className="h-3.5 w-3.5" />
            )}
            {t('saveAndSync')}
          </button>
        </div>

        {/* Mode Selector Cards: Auto vs Force */}
        <div className="mt-4 grid grid-cols-1 gap-3 sm:grid-cols-2">
          {(
            [
              ['auto', t('settingsSubdirModeAuto'), t('settingsSubdirModeAutoDesc')],
              ['force', t('settingsSubdirModeForce'), t('settingsSubdirModeForceDesc')],
            ] as [SubdirMode, string, string][]
          ).map(([mode, title, desc]) => {
            const selected = subdirMode === mode;
            return (
              <button
                key={mode}
                type="button"
                onClick={() => setSubdirMode(mode)}
                className={`rounded-xl border p-4 text-left transition-colors ${
                  selected
                    ? 'border-accent bg-accent-soft/50'
                    : 'border-border bg-surface hover:border-border-strong'
                }`}
              >
                <div className="flex items-center justify-between">
                  <span className="text-xs font-semibold text-ink">{title}</span>
                  <span
                    className={`flex h-4 w-4 items-center justify-center rounded-full border ${
                      selected
                        ? 'border-accent bg-accent text-white'
                        : 'border-border-strong'
                    }`}
                  >
                    {selected && <Check className="h-2.5 w-2.5 stroke-[3]" />}
                  </span>
                </div>
                <p className="mt-1 text-[11px] leading-relaxed text-ink-muted">
                  {desc}
                </p>
              </button>
            );
          })}
        </div>

        {/* Add Subdirectory Rule + Detected Chips */}
        <div className="mt-4 space-y-3 rounded-xl border border-border bg-surface-subtle/40 p-4">
          <div className="flex flex-wrap gap-2">
            <input
              type="text"
              value={newRulePath}
              onChange={(e) => setNewRulePath(e.target.value)}
              onKeyDown={(e) => e.key === 'Enter' && addSubdirRule()}
              placeholder={t('settingsSubdirPathPlaceholder')}
              className="min-w-[220px] flex-1 rounded-xl border border-border bg-surface px-3 py-1.5 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
            />
            <button
              type="button"
              disabled={!newRulePath.trim()}
              onClick={() => addSubdirRule()}
              className="pressable inline-flex items-center gap-1 rounded-xl border border-border bg-surface px-3 py-1.5 text-xs font-medium text-ink hover:bg-surface-subtle disabled:opacity-40"
            >
              <Plus className="h-3.5 w-3.5" />
              {t('settingsSubdirAddRule')}
            </button>
          </div>

          {subdirsInfo && subdirsInfo.detected_subdirs.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="text-[11px] text-ink-muted">
                {t('settingsSubdirDetected')}:
              </span>
              {subdirsInfo.detected_subdirs.slice(0, 12).map((d) => (
                <button
                  key={d.path}
                  type="button"
                  onClick={() => addSubdirRule(d.path)}
                  className="inline-flex items-center gap-1 rounded-lg border border-border bg-surface px-2 py-0.5 font-mono text-[11px] text-ink-secondary hover:border-accent-border hover:bg-accent-soft hover:text-accent"
                >
                  <span>{d.path}</span>
                  {d.hints.length > 0 && (
                    <span className="text-[10px] opacity-65">
                      ({d.hints.slice(0, 2).join('/')})
                    </span>
                  )}
                </button>
              ))}
            </div>
          )}

          {rules.length === 0 ? (
            <p className="py-2 text-xs text-ink-muted">
              {t('settingsSubdirEmptyRules')}
            </p>
          ) : (
            <div className="space-y-3 pt-1">
              {rules.map((rule, idx) => (
                <div
                  key={rule.path}
                  className="rounded-xl border border-border bg-surface p-3.5"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="font-mono text-xs font-semibold text-ink">
                      {rule.path}/
                    </span>
                    <button
                      type="button"
                      onClick={() =>
                        setRules((prev) => prev.filter((_, i) => i !== idx))
                      }
                      className="rounded-lg p-1 text-ink-muted hover:bg-rose-50 hover:text-rose-600 dark:hover:bg-rose-950/30"
                      title={t('remove')}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>

                  {/* Bind Scenes */}
                  {data.layer1.scenes.length > 0 && (
                    <div className="mt-2.5">
                      <div className="mb-1.5 text-[11px] font-medium text-ink-muted">
                        {t('settingsSubdirSelectScenes')}
                      </div>
                      <div className="flex flex-wrap gap-1.5">
                        {data.layer1.scenes.map((sc) => {
                          const active = rule.scenes.includes(sc.scene_id);
                          return (
                            <button
                              key={sc.scene_id}
                              type="button"
                              onClick={() =>
                                setRules((prev) =>
                                  prev.map((r, i) =>
                                    i === idx
                                      ? {
                                          ...r,
                                          scenes: active
                                            ? r.scenes.filter((s) => s !== sc.scene_id)
                                            : [...r.scenes, sc.scene_id],
                                        }
                                      : r,
                                  ),
                                )
                              }
                              className={`inline-flex items-center gap-1 rounded-lg border px-2 py-0.5 text-[11px] font-medium ${
                                active
                                  ? 'border-accent bg-accent-soft text-accent'
                                  : 'border-border bg-surface-subtle/50 text-ink-secondary'
                              }`}
                            >
                              <Layers className="h-2.5 w-2.5" />
                              {sc.scene_id}
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  )}

                  {/* Bind Individual Skills */}
                  {data.library.length > 0 && (
                    <div className="mt-2.5">
                      <div className="mb-1.5 text-[11px] font-medium text-ink-muted">
                        {t('settingsSubdirSelectSkills')}
                      </div>
                      <div className="flex max-h-28 flex-wrap gap-1.5 overflow-y-auto">
                        {data.library.map((sk) => {
                          const active = rule.skills.includes(sk.id);
                          return (
                            <button
                              key={sk.id}
                              type="button"
                              onClick={() =>
                                setRules((prev) =>
                                  prev.map((r, i) =>
                                    i === idx
                                      ? {
                                          ...r,
                                          skills: active
                                            ? r.skills.filter((s) => s !== sk.id)
                                            : [...r.skills, sk.id],
                                        }
                                      : r,
                                  ),
                                )
                              }
                              className={`rounded-lg border px-2 py-0.5 text-[11px] ${
                                active
                                  ? 'border-accent bg-accent-soft font-medium text-accent'
                                  : 'border-border bg-surface text-ink-secondary hover:bg-surface-subtle'
                              }`}
                            >
                              {sk.name || sk.id}
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  )}
                </div>
              ))}
            </div>
          )}
        </div>
      </section>

      {/* SECTION 4: LANGUAGE & MULTILINGUAL MANAGEMENT SKILL (Req 5) */}
      <section className="rounded-2xl border border-border bg-surface p-6">
        <div className="flex items-center gap-2">
          <Globe className="h-4 w-4 text-accent" />
          <h2 className="text-base font-semibold text-ink">
            {t('settingsLangTitle')}
          </h2>
        </div>
        <p className="mt-1 text-xs text-ink-muted">{t('settingsLangSubtitle')}</p>

        <div className="mt-5 grid grid-cols-1 gap-5 md:grid-cols-2">
          {/* UI Language */}
          <div className="rounded-xl border border-border bg-surface-subtle/40 p-4">
            <div className="text-xs font-semibold text-ink">
              {t('settingsUiLangLabel')}
            </div>
            <div className="mt-3 flex flex-wrap gap-2">
              {data.supported_langs.map((item) => {
                const active = data.settings.ui_lang === item.code;
                return (
                  <button
                    key={item.code}
                    type="button"
                    onClick={() => onUpdateSettings({ ui_lang: item.code })}
                    className={`pressable rounded-xl border px-3 py-1.5 text-xs font-medium transition-colors ${
                      active
                        ? 'border-accent bg-accent text-white'
                        : 'border-border bg-surface text-ink-secondary hover:bg-surface-subtle hover:text-ink'
                    }`}
                  >
                    {item.label}
                  </button>
                );
              })}
            </div>
          </div>

          {/* Management Skill Language */}
          <div className="rounded-xl border border-border bg-surface-subtle/40 p-4">
            <div className="flex items-center gap-1.5 text-xs font-semibold text-ink">
              <Sparkles className="h-3.5 w-3.5 text-accent" />
              <span>{t('settingsMetaLangLabel')}</span>
            </div>
            <p className="mt-1 text-[11px] text-ink-muted">
              {t('settingsMetaLangDesc')}
            </p>
            <div className="mt-3 flex flex-wrap gap-2">
              {data.supported_langs.map((item) => {
                const active = metaLangDraft === item.code;
                return (
                  <button
                    key={item.code}
                    type="button"
                    onClick={() => setMetaLangDraft(item.code)}
                    className={`pressable rounded-xl border px-3 py-1.5 text-xs font-medium transition-colors ${
                      active
                        ? 'border-accent bg-accent-soft text-accent'
                        : 'border-border bg-surface text-ink-secondary hover:bg-surface-subtle hover:text-ink'
                    }`}
                  >
                    {item.label}
                  </button>
                );
              })}
            </div>
            <div className="mt-3 flex flex-wrap items-center gap-2">
              <button
                type="button"
                disabled={syncingMetaLang}
                onClick={handleSyncMetaLanguage}
                className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-3.5 py-1.5 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
              >
                {syncingMetaLang && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                {t('settingsMetaSyncBtn')}
              </button>
              <button
                type="button"
                onClick={() => setMetaPreviewOpen((v) => !v)}
                className="inline-flex items-center gap-1 rounded-xl border border-border bg-surface px-3 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle"
              >
                {metaPreviewOpen ? (
                  <ChevronDown className="h-3.5 w-3.5" />
                ) : (
                  <ChevronRight className="h-3.5 w-3.5" />
                )}
                {t('settingsMetaPreviewToggle')}
              </button>
            </div>
          </div>
        </div>

        {metaPreviewOpen && (
          <div className="mt-4 max-h-80 overflow-y-auto rounded-xl border border-border bg-surface-subtle/30 p-5">
            {loadingMetaPreview ? (
              <div className="flex items-center justify-center py-8 text-xs text-ink-muted">
                <Loader2 className="mr-2 h-4 w-4 animate-spin" />
                {t('loading')}
              </div>
            ) : (
              <MarkdownView rawMarkdown={metaPreviewMd} />
            )}
          </div>
        )}
      </section>

      {/* SECTION 5: SNAPSHOTS & CONTEXT FOOTPRINT */}
      <section className="grid grid-cols-1 gap-5 md:grid-cols-2">
        {/* Snapshots */}
        <div className="rounded-2xl border border-border bg-surface p-5">
          <div className="flex items-center gap-2">
            <History className="h-4 w-4 text-accent" />
            <h3 className="text-sm font-semibold text-ink">
              {t('settingsSnapshotsHeading')}
            </h3>
          </div>

          {snapshots.length === 0 ? (
            <p className="mt-4 text-xs text-ink-muted">
              {t('settingsSnapshotsEmpty')}
            </p>
          ) : (
            <div className="mt-3 divide-y divide-border">
              {snapshots.slice(0, snapVisible).map((snap) => (
                <div
                  key={snap.id}
                  className="flex items-center justify-between gap-2 py-2.5 text-xs"
                >
                  <div className="min-w-0 flex-1">
                    <div className="truncate font-medium text-ink">
                      {snap.reason}
                    </div>
                    <div className="text-[11px] text-ink-muted">
                      {formatShortDate(snap.created_at, lang)} · {snap.scope}
                    </div>
                  </div>
                  <button
                    type="button"
                    disabled={undoingId === snap.id}
                    onClick={() => handleUndo(snap.id)}
                    className="pressable inline-flex shrink-0 items-center gap-1 rounded-lg border border-border bg-surface px-2.5 py-1 text-[11px] font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink disabled:opacity-50"
                  >
                    <RotateCcw className="h-3 w-3" />
                    {t('settingsUndoBtn')}
                  </button>
                </div>
              ))}
              {snapshots.length > snapVisible && (
                <button
                  type="button"
                  onClick={() => setSnapVisible((n) => n + 5)}
                  className="mt-2 w-full rounded-lg py-1.5 text-center text-xs font-medium text-accent hover:bg-accent-soft"
                >
                  + {snapshots.length - snapVisible}
                </button>
              )}
            </div>
          )}
        </div>

        {/* Context Budgets (Lazy) */}
        <div className="rounded-2xl border border-border bg-surface p-5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <BarChart3 className="h-4 w-4 text-accent" />
              <h3 className="text-sm font-semibold text-ink">
                {t('settingsBudgetsHeading')}
              </h3>
            </div>
            <button
              type="button"
              disabled={loadingBudgets}
              onClick={handleLoadBudgets}
              className="pressable rounded-lg border border-border px-2.5 py-1 text-[11px] font-medium text-ink-secondary hover:bg-surface-subtle"
            >
              {loadingBudgets ? t('loading') : budgets ? t('refresh') : t('settingsBudgetsLoad')}
            </button>
          </div>

          {!budgets ? (
            <p className="mt-4 text-xs text-ink-muted">
              {t('layer1ActiveSummary', {
                total: data.layer1.total_entries,
                direct: data.layer1.direct_skills.length,
                scenes: data.layer1.scenes.length,
              })}{' '}
              ·{' '}
              {t('layer1Footprint', {
                chars: data.layer1.description_chars.toLocaleString(),
              })}
            </p>
          ) : (
            <div className="mt-3 space-y-3">
              {budgets.map((hb) => {
                const pct = Math.min(100, Math.round(hb.utilization_pct));
                const barColor =
                  pct >= 85
                    ? 'bg-rose-500'
                    : pct >= 60
                      ? 'bg-amber-500'
                      : 'bg-accent';
                return (
                  <div key={hb.tool} className="space-y-1 text-xs">
                    <div className="flex items-center justify-between">
                      <span className="font-medium text-ink">{hb.display_name}</span>
                      <span className="font-mono text-[11px] text-ink-muted tabular-nums">
                        {t('settingsBudgetsEntries', { n: hb.deployed_count })} ·{' '}
                        {hb.utilization_pct.toFixed(1)}%
                      </span>
                    </div>
                    <div className="h-1.5 overflow-hidden rounded-full bg-surface-subtle">
                      <div
                        className={`h-full rounded-full ${barColor}`}
                        style={{ width: `${Math.max(2, pct)}%` }}
                      />
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </section>

      {/* Browse All 57+ AI Tools Modal */}
      <Dialog.Root open={allToolsOpen} onOpenChange={setAllToolsOpen}>
        <Dialog.Portal>
          <Dialog.Backdrop className="base-modal-backdrop fixed inset-0 z-40 bg-black/35 backdrop-blur-[2px]" />
          <Dialog.Popup className="base-modal-popup fixed top-1/2 left-1/2 z-50 flex max-h-[82vh] w-[min(600px,92vw)] -translate-x-1/2 -translate-y-1/2 flex-col rounded-2xl border border-border bg-surface shadow-2xl outline-none">
            <div className="flex items-center justify-between border-b border-border px-6 py-4">
              <Dialog.Title className="text-base font-semibold text-ink">
                {t('settingsToolsModalTitle')} ({data.tools.total})
              </Dialog.Title>
              <Dialog.Close
                aria-label={t('close')}
                className="rounded-lg p-1 text-ink-muted hover:bg-surface-subtle"
              >
                <X className="h-4 w-4" />
              </Dialog.Close>
            </div>

            <div className="border-b border-border px-6 py-3">
              <div className="relative">
                <Search className="pointer-events-none absolute top-1/2 left-3 h-3.5 w-3.5 -translate-y-1/2 text-ink-muted" />
                <input
                  type="text"
                  autoFocus
                  value={toolSearch}
                  onChange={(e) => setToolSearch(e.target.value)}
                  placeholder={t('settingsToolsSearchPlaceholder')}
                  className="w-full rounded-xl border border-border bg-surface py-1.5 pr-3 pl-9 text-xs text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
                />
              </div>
            </div>

            <div className="min-h-0 flex-1 divide-y divide-border overflow-y-auto px-4 py-1">
              {filteredAllTools.map((tool) => {
                const enabled = activeTargetsSet.has(tool.key);
                return (
                  <div
                    key={tool.key}
                    className="flex items-center justify-between gap-3 py-2.5"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2">
                        <span className="text-xs font-semibold text-ink">
                          {tool.display_name}
                        </span>
                        {tool.detected && (
                          <span className="rounded-full bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-medium text-emerald-600 dark:text-emerald-400">
                            {t('settingsToolsDetected')}
                          </span>
                        )}
                      </div>
                      <div className="truncate font-mono text-[11px] text-ink-muted">
                        {tool.global_skills_dir}
                      </div>
                    </div>
                    <ToggleSwitch
                      size="sm"
                      checked={enabled}
                      disabled={savingTargets}
                      onCheckedChange={(val) => toggleToolTarget(tool.key, val)}
                      ariaLabel={tool.display_name}
                    />
                  </div>
                );
              })}
            </div>
          </Dialog.Popup>
        </Dialog.Portal>
      </Dialog.Root>

      {/* Add Custom AI Tool Modal */}
      <Dialog.Root open={customToolOpen} onOpenChange={setCustomToolOpen}>
        <Dialog.Portal>
          <Dialog.Backdrop className="base-modal-backdrop fixed inset-0 z-40 bg-black/35 backdrop-blur-[2px]" />
          <Dialog.Popup className="base-modal-popup fixed top-1/2 left-1/2 z-50 w-[min(460px,92vw)] -translate-x-1/2 -translate-y-1/2 rounded-2xl border border-border bg-surface p-6 shadow-2xl outline-none">
            <form onSubmit={handleAddCustomTool} className="space-y-3.5">
              <div className="flex items-center justify-between">
                <Dialog.Title className="text-base font-semibold text-ink">
                  {t('settingsToolsCustomTitle')}
                </Dialog.Title>
                <Dialog.Close
                  aria-label={t('close')}
                  className="rounded-lg p-1 text-ink-muted hover:bg-surface-subtle"
                >
                  <X className="h-4 w-4" />
                </Dialog.Close>
              </div>
              <div>
                <label className="mb-1 block text-xs font-medium text-ink-secondary">
                  {t('settingsToolsCustomKey')} *
                </label>
                <input
                  type="text"
                  required
                  value={ctKey}
                  onChange={(e) => setCtKey(e.target.value)}
                  placeholder="my-agent"
                  className="w-full rounded-xl border border-border bg-surface px-3 py-2 font-mono text-xs text-ink focus:border-accent focus:outline-none"
                />
              </div>
              <div>
                <label className="mb-1 block text-xs font-medium text-ink-secondary">
                  {t('settingsToolsCustomName')} *
                </label>
                <input
                  type="text"
                  required
                  value={ctName}
                  onChange={(e) => setCtName(e.target.value)}
                  placeholder="My AI Agent"
                  className="w-full rounded-xl border border-border bg-surface px-3 py-2 text-xs text-ink focus:border-accent focus:outline-none"
                />
              </div>
              <div>
                <label className="mb-1 block text-xs font-medium text-ink-secondary">
                  {t('settingsToolsCustomGlobalDir')} *
                </label>
                <input
                  type="text"
                  required
                  value={ctGlobal}
                  onChange={(e) => setCtGlobal(e.target.value)}
                  placeholder="~/.my-agent/skills"
                  className="w-full rounded-xl border border-border bg-surface px-3 py-2 font-mono text-xs text-ink focus:border-accent focus:outline-none"
                />
              </div>
              <div>
                <label className="mb-1 block text-xs font-medium text-ink-secondary">
                  {t('settingsToolsCustomProjectDir')}
                </label>
                <input
                  type="text"
                  value={ctProject}
                  onChange={(e) => setCtProject(e.target.value)}
                  placeholder=".my-agent/skills"
                  className="w-full rounded-xl border border-border bg-surface px-3 py-2 font-mono text-xs text-ink focus:border-accent focus:outline-none"
                />
              </div>
              <div className="flex justify-end gap-2 pt-2">
                <button
                  type="button"
                  onClick={() => setCustomToolOpen(false)}
                  className="rounded-xl border border-border px-4 py-2 text-xs font-medium text-ink-secondary"
                >
                  {t('cancel')}
                </button>
                <button
                  type="submit"
                  className="pressable rounded-xl bg-accent px-4 py-2 text-xs font-medium text-white hover:bg-accent-hover"
                >
                  {t('add')}
                </button>
              </div>
            </form>
          </Dialog.Popup>
        </Dialog.Portal>
      </Dialog.Root>
    </div>
  );
}
