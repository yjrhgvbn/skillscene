import { useEffect, useId, useMemo, useState } from 'react';
import { Dialog } from '@base-ui/react/dialog';
import {
  ArrowUpCircle,
  BarChart3,
  ChevronDown,
  ChevronRight,
  Clock,
  ExternalLink,
  FolderInput,
  Globe,
  History,
  Loader2,
  RefreshCw,
  RotateCcw,
  Save,
  Search,
  Sparkles,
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
  ScheduleStatus,
  SnapshotSummary,
  UpdateMode,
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
  const updateModeGroupName = useId();
  const updateModeDescId = useId();
  const mirrorInputId = useId();
  const mirrorDescId = useId();

  // AI Tools dialogs
  const [allToolsOpen, setAllToolsOpen] = useState(false);
  const [toolSearch, setToolSearch] = useState('');
  const [customToolOpen, setCustomToolOpen] = useState(false);
  const [ctKey, setCtKey] = useState('');
  const [ctName, setCtName] = useState('');
  const [ctGlobal, setCtGlobal] = useState('');
  const [savingTargets, setSavingTargets] = useState(false);

  // Scene internal subdir policy
  const [savingSceneSubdir, setSavingSceneSubdir] = useState(false);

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
    setMetaLangDraft(data.settings.meta_skill_lang);
    setMirrorDraft(data.settings.github_mirror ?? '');
    if (data.schedule !== undefined) {
      setSchedule(data.schedule ?? null);
    }
  }, [
    data.settings.meta_skill_lang,
    data.settings.github_mirror,
    data.schedule,
  ]);

  // Fetch recent snapshots lazily on Settings mount
  useEffect(() => {
    let cancelled = false;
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
        body: { targets: Array.from(next) },
      });
      const syncError = await triggerAutoSync();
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
        },
      });
      setCustomToolOpen(false);
      setCtKey('');
      setCtName('');
      setCtGlobal('');
      await onMutated();
      notify(t('settingsToolsUpdatedToast'), 'success');
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    }
  }

  async function handleToggleGlobalForceSceneSubdir(next: boolean) {
    setSavingSceneSubdir(true);
    try {
      const res = await apiRequest<SyncResultFields>('/api/config/scene-subdir-policy', {
        method: 'PUT',
        body: {
          force_scene_subdir: next,
          auto_sync: true,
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

  async function handleSyncMetaLanguage() {
    setSyncingMetaLang(true);
    try {
      const res = await apiRequest<SyncResultFields>('/api/meta-skill/sync-language', {
        method: 'POST',
        body: { lang: metaLangDraft, auto_sync: true },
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

  async function handleChangeUpdateMode(nextMode: UpdateMode) {
    try {
      await onUpdateSettings({ update_mode: nextMode });
      if (nextMode !== 'auto' && schedule?.enabled) {
        const res = await apiRequest<ScheduleStatus>('/api/schedule', {
          method: 'PUT',
          body: {
            enabled: false,
            interval_hours: data.settings.update_interval_hours || 24,
            allow_removals: schedule.allow_removals,
          },
        });
        if (res.data) setSchedule(res.data);
        notify(t('settingsScheduleDisabledToast'), 'info');
      }
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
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
      await onMutated();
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

      {/* SECTION 2: UPDATES & SYNC */}
      <section className="rounded-2xl border border-border bg-surface p-6">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div>
            <div className="flex items-center gap-2">
              <RefreshCw className="h-4 w-4 text-accent" />
              <h2 className="text-base font-semibold text-ink">
                {t('settingsAutoTitle')}
              </h2>
            </div>
            <p className="mt-1 text-xs text-ink-muted">
              {t('settingsAutoSubtitle')}
            </p>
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
          <fieldset className="py-3.5">
            <div className="flex flex-wrap items-center justify-between gap-4">
              <div className="min-w-0 flex-1">
                <legend className="text-sm font-medium text-ink">
                  {t('settingsUpdateModeLabel')}
                </legend>
                <p id={updateModeDescId} className="mt-0.5 text-xs text-ink-muted">
                  {data.settings.update_mode === 'manual'
                    ? t('settingsUpdateModeManualDesc')
                    : data.settings.update_mode === 'auto'
                      ? t('settingsUpdateModeAutoDesc')
                      : t('settingsUpdateModeNotifyDesc')}{' '}
                  ·{' '}
                  {data.updates_summary.last_checked_at
                    ? t('settingsLastCheck', {
                        time: formatShortDate(data.updates_summary.last_checked_at, lang),
                      })
                    : t('settingsNeverChecked')}
                </p>
              </div>
              <div className="inline-flex rounded-xl border border-border bg-surface-subtle/60 p-0.5">
                {(
                  [
                    { value: 'manual', label: t('settingsUpdateModeManual') },
                    { value: 'notify', label: t('settingsUpdateModeNotify') },
                    { value: 'auto', label: t('settingsUpdateModeAuto') },
                  ] as const
                ).map((opt) => {
                  const active = data.settings.update_mode === opt.value;
                  const optId = `${updateModeGroupName}-${opt.value}`;
                  return (
                    <div key={opt.value} className="relative">
                      <input
                        id={optId}
                        type="radio"
                        name={updateModeGroupName}
                        value={opt.value}
                        checked={active}
                        aria-describedby={updateModeDescId}
                        onChange={() => handleChangeUpdateMode(opt.value)}
                        className="peer sr-only"
                      />
                      <label
                        htmlFor={optId}
                        className={`pressable inline-flex min-h-[30px] cursor-pointer items-center rounded-lg px-3 py-1 text-xs font-medium transition-colors peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-accent ${
                          active
                            ? 'bg-accent text-white shadow-xs'
                            : 'text-ink-secondary hover:text-ink'
                        }`}
                      >
                        {opt.label}
                      </label>
                    </div>
                  );
                })}
              </div>
            </div>
          </fieldset>

          {data.settings.update_mode !== 'manual' && (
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
          )}

          {schedule?.supported &&
            (data.settings.update_mode === 'auto' || schedule.enabled) && (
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
                    {schedule.enabled && (
                      <button
                        type="button"
                        disabled={runningScheduleNow}
                        onClick={handleRunScheduleNow}
                        className="pressable inline-flex items-center gap-1 rounded-xl border border-border bg-surface px-2.5 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink disabled:opacity-50"
                      >
                        {runningScheduleNow && (
                          <Loader2 className="h-3 w-3 animate-spin" />
                        )}
                        {t('settingsScheduleRunNow')}
                      </button>
                    )}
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
                    {(schedule.recent_logs?.length ?? 0) > 0 && (
                      <div className="mt-1 truncate text-ink-secondary">
                        {schedule.recent_logs![schedule.recent_logs!.length - 1]}
                      </div>
                    )}
                  </div>
                )}
              </div>
            )}
        </div>
      </section>

      {/* SECTION 2.2: NETWORK & ABOUT */}
      <section className="rounded-2xl border border-border bg-surface p-6">
        <div className="flex items-center gap-2">
          <Zap className="h-4 w-4 text-accent" />
          <h2 className="text-base font-semibold text-ink">
            {t('settingsNetworkAboutTitle')}
          </h2>
        </div>

        <div className="mt-3 divide-y divide-border">
          <div className="space-y-2.5 py-3.5">
            <div>
              <label
                htmlFor={mirrorInputId}
                className="block text-sm font-medium text-ink"
              >
                {t('settingsMirrorLabel')}
              </label>
              <p id={mirrorDescId} className="mt-0.5 text-xs text-ink-muted">
                {t('settingsMirrorDesc')}
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <input
                id={mirrorInputId}
                type="text"
                value={mirrorDraft}
                onChange={(e) => setMirrorDraft(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                    handleSaveMirror();
                  }
                }}
                aria-describedby={mirrorDescId}
                autoCorrect="off"
                autoCapitalize="none"
                spellCheck={false}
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
