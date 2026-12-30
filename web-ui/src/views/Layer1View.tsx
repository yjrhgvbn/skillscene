import { useEffect, useMemo, useState } from 'react';
import { Dialog } from '@base-ui/react/dialog';
import {
  AlertTriangle,
  ArrowUpCircle,
  Check,
  CheckSquare,
  Compass,
  FolderPlus,
  Layers,
  Loader2,
  Pencil,
  Plus,
  Power,
  PowerOff,
  RefreshCw,
  Search,
  Sparkles,
  Trash2,
  X,
  Zap,
} from 'lucide-react';
import type { BootstrapData, Layer1Scene, LibrarySkill, NavView } from '../types/api';
import {
  apiRequest,
  formatUpdateFailures,
  getSyncError,
  triggerAutoSync,
  type BatchUpdateResultFields,
  type SyncResultFields,
} from '../lib/api';
import { useI18n } from '../i18n/translations';
import { useToast } from '../components/ui/ToastProvider';
import { ToggleSwitch } from '../components/ui/ToggleSwitch';
import { DeleteSkillModal } from '../components/DeleteSkillModal';
import { DeleteSceneModal } from '../components/DeleteSceneModal';
import { CreateSceneModal } from '../components/CreateSceneModal';

type StatusFilter = 'all' | 'enabled' | 'disabled';
type KindFilter = 'all' | 'scenes' | 'skills';

type WorkbenchEntry =
  | { key: string; kind: 'skill'; enabled: boolean; sortKey: string; skill: LibrarySkill }
  | { key: string; kind: 'scene'; enabled: boolean; sortKey: string; scene: Layer1Scene };

interface Layer1ViewProps {
  data: BootstrapData;
  onToggleDirect: (skillId: string, next: boolean) => Promise<void>;
  onToggleSceneEnabled: (sceneId: string, next: boolean) => Promise<void>;
  onUpdateSingleSkill: (skillId: string) => Promise<void>;
  onUpdateSceneSkills: (scene: Layer1Scene) => Promise<void>;
  onOpenSkill: (skillId: string, initialTab?: 'read' | 'edit' | 'files') => void;
  onCreateSkill: () => void;
  onOpenScene: (sceneId: string) => void;
  onNavigate: (view: NavView) => void;
  onMutated: () => Promise<void>;
}

export function Layer1View({
  data,
  onToggleDirect,
  onToggleSceneEnabled,
  onUpdateSingleSkill,
  onUpdateSceneSkills,
  onOpenSkill,
  onCreateSkill,
  onOpenScene,
  onNavigate,
  onMutated,
}: Layer1ViewProps) {
  const { t } = useI18n();
  const { notify } = useToast();

  const [statusFilter, setStatusFilter] = useState<StatusFilter>('all');
  const [kindFilter, setKindFilter] = useState<KindFilter>('all');
  const [query, setQuery] = useState('');
  const [busyToggleKeys, setBusyToggleKeys] = useState<Set<string>>(new Set());
  const [busyUpdateKeys, setBusyUpdateKeys] = useState<Set<string>>(new Set());

  // Create Scene Modal (AI Prompt + Manual, optional pre-selected skills)
  const [createSceneOpen, setCreateSceneOpen] = useState(false);
  const [createSceneInitialSkills, setCreateSceneInitialSkills] = useState<string[]>([]);

  // Quick Delete Modals
  const [deleteSkillTarget, setDeleteSkillTarget] = useState<{
    id: string;
    name: string;
  } | null>(null);
  const [deleteSceneTarget, setDeleteSceneTarget] = useState<string | null>(null);

  // Multi-Select state
  const [selectMode, setSelectMode] = useState(false);
  const [selectedKeys, setSelectedKeys] = useState<Set<string>>(new Set());
  const [batchDeleteOpen, setBatchDeleteOpen] = useState(false);
  const [batchBusy, setBatchBusy] = useState<'toggle' | 'update' | 'delete' | null>(null);

  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      if (e.key === 'Escape' && (selectMode || selectedKeys.size > 0)) {
        setSelectMode(false);
        setSelectedKeys(new Set());
      }
    }
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [selectMode, selectedKeys.size]);

  const scenes = data.layer1.scenes;

  // Desktop Folder Model:
  // Workbench shows ALL Scenes (enabled & disabled) + standalone skills
  // (directly enabled OR not inside any scene).
  const allEntries = useMemo<WorkbenchEntry[]>(() => {
    const standaloneSkills: WorkbenchEntry[] = data.library
      .filter((sk) => {
        const isDirect = sk.mounts.direct_scopes.includes('global');
        const inScene = sk.mounts.scenes.length > 0;
        return isDirect || !inScene;
      })
      .map((skill) => ({
        key: `skill:${skill.id}`,
        kind: 'skill',
        enabled: skill.mounts.direct_scopes.includes('global'),
        sortKey: (skill.name || skill.id).toLowerCase(),
        skill,
      }));

    const sceneEntries: WorkbenchEntry[] = scenes.map((scene) => ({
      key: `scene:${scene.scene_id}`,
      kind: 'scene',
      enabled: scene.enabled,
      sortKey: scene.scene_id.toLowerCase(),
      scene,
    }));

    return [...standaloneSkills, ...sceneEntries].sort((a, b) => {
      if (a.enabled !== b.enabled) return a.enabled ? -1 : 1;
      if (a.kind !== b.kind) return a.kind === 'skill' ? -1 : 1;
      return a.sortKey.localeCompare(b.sortKey);
    });
  }, [data.library, scenes]);

  const counts = useMemo(() => {
    let enabled = 0;
    let disabled = 0;
    let enabledSkills = 0;
    let enabledScenes = 0;
    let totalSkills = 0;
    let totalScenes = 0;
    for (const item of allEntries) {
      if (item.enabled) enabled++;
      else disabled++;
      if (item.kind === 'skill') {
        totalSkills++;
        if (item.enabled) enabledSkills++;
      } else {
        totalScenes++;
        if (item.enabled) enabledScenes++;
      }
    }
    return {
      total: allEntries.length,
      enabled,
      disabled,
      enabledSkills,
      enabledScenes,
      totalSkills,
      totalScenes,
    };
  }, [allEntries]);

  const visibleEntries = useMemo(() => {
    const q = query.trim().toLowerCase();
    return allEntries.filter((entry) => {
      if (statusFilter === 'enabled' && !entry.enabled) return false;
      if (statusFilter === 'disabled' && entry.enabled) return false;
      if (kindFilter === 'skills' && entry.kind !== 'skill') return false;
      if (kindFilter === 'scenes' && entry.kind !== 'scene') return false;
      if (!q) return true;
      if (entry.kind === 'skill') {
        return (
          entry.skill.id.toLowerCase().includes(q) ||
          entry.skill.name.toLowerCase().includes(q) ||
          entry.skill.description.toLowerCase().includes(q)
        );
      }
      return (
        entry.scene.scene_id.toLowerCase().includes(q) ||
        entry.scene.description.toLowerCase().includes(q)
      );
    });
  }, [allEntries, statusFilter, kindFilter, query]);

  const selectedEntries = useMemo(
    () => allEntries.filter((e) => selectedKeys.has(e.key)),
    [allEntries, selectedKeys],
  );
  const selectedSkillIds = useMemo(
    () =>
      selectedEntries
        .filter((e): e is Extract<WorkbenchEntry, { kind: 'skill' }> => e.kind === 'skill')
        .map((e) => e.skill.id),
    [selectedEntries],
  );
  const isSelecting = selectMode || selectedKeys.size > 0;

  function toggleSelected(key: string) {
    setSelectedKeys((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }

  function clearSelection() {
    setSelectedKeys(new Set());
    setSelectMode(false);
  }

  async function runToggle(key: string, fn: () => Promise<void>) {
    setBusyToggleKeys((prev) => new Set(prev).add(key));
    try {
      await fn();
    } finally {
      setBusyToggleKeys((prev) => {
        const next = new Set(prev);
        next.delete(key);
        return next;
      });
    }
  }

  async function runUpdate(key: string, fn: () => Promise<void>) {
    setBusyUpdateKeys((prev) => new Set(prev).add(key));
    try {
      await fn();
    } finally {
      setBusyUpdateKeys((prev) => {
        const next = new Set(prev);
        next.delete(key);
        return next;
      });
    }
  }

  async function handleBatchSetEnabled(nextEnabled: boolean) {
    if (selectedEntries.length === 0) return;
    setBatchBusy('toggle');
    try {
      for (const entry of selectedEntries) {
        if (entry.kind === 'skill') {
          await apiRequest(
            `/api/library/${encodeURIComponent(entry.skill.id)}/placement`,
            {
              method: 'PUT',
              body: { direct: nextEnabled, auto_sync: false },
            },
          );
        } else {
          await apiRequest(
            `/api/scenes/${encodeURIComponent(entry.scene.scene_id)}/enabled`,
            {
              method: 'PUT',
              body: { enabled: nextEnabled, auto_sync: false },
            },
          );
        }
      }
      const syncError = await triggerAutoSync();
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('batchToggledToast', { n: selectedEntries.length }), 'success');
      }
      clearSelection();
      await onMutated();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setBatchBusy(null);
    }
  }

  async function handleBatchUpdate() {
    const idSet = new Set<string>();
    for (const entry of selectedEntries) {
      if (entry.kind === 'skill') {
        idSet.add(entry.skill.id);
      } else {
        for (const sid of entry.scene.updatable_skill_ids) {
          idSet.add(sid);
        }
      }
    }
    const ids = Array.from(idSet);
    if (ids.length === 0) {
      notify(t('batchUpToDateToast'), 'info');
      return;
    }
    setBatchBusy('update');
    try {
      const res = await apiRequest<BatchUpdateResultFields & SyncResultFields>(
        '/api/updates/apply',
        {
          method: 'POST',
          body: { skill_ids: ids, allow_removals: true, auto_sync: true },
        },
      );
      const n = res.data?.result?.updated?.length ?? 0;
      const failed = res.data?.result?.failed ?? [];
      const syncError = getSyncError(res);
      if (syncError) notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      else if (n === 0 && failed.length > 0) {
        notify(
          t('batchUpdateFailedToast', { error: formatUpdateFailures(failed) }),
          'error',
        );
      } else if (n > 0) {
        notify(t('batchUpdatedToast', { n }), 'success');
        if (failed.length > 0) {
          notify(
            t('batchUpdateFailedToast', { error: formatUpdateFailures(failed) }),
            'error',
          );
        }
      } else notify(t('batchUpToDateToast'), 'info');
      clearSelection();
      await onMutated();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setBatchBusy(null);
    }
  }

  async function handleBatchDelete() {
    if (selectedEntries.length === 0) return;
    setBatchBusy('delete');
    try {
      for (const entry of selectedEntries) {
        if (entry.kind === 'skill') {
          await apiRequest(
            `/api/library/${encodeURIComponent(entry.skill.id)}?prune_refs=true&auto_sync=false`,
            { method: 'DELETE' },
          );
        } else {
          await apiRequest(
            `/api/scenes/${encodeURIComponent(entry.scene.scene_id)}?delete_exclusive_skills=false&auto_sync=false`,
            { method: 'DELETE' },
          );
        }
      }
      const syncError = await triggerAutoSync();
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('batchDeletedToast', { n: selectedEntries.length }), 'success');
      }
      setBatchDeleteOpen(false);
      clearSelection();
      await onMutated();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setBatchBusy(null);
    }
  }

  return (
    <div className="mx-auto w-full max-w-[1680px] space-y-5 pb-24">
      {/* Header */}
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div>
          <div className="flex flex-wrap items-center gap-2.5">
            <h1 className="text-2xl font-semibold tracking-tight text-ink">
              {t('layer1Title')}
            </h1>
            <span className="rounded-full bg-surface-subtle px-2.5 py-0.5 font-mono text-xs text-ink-muted tabular-nums">
              {t('layer1ActiveSummary', {
                total: counts.enabled,
                direct: counts.enabledSkills,
                scenes: counts.enabledScenes,
              })}
            </span>
          </div>
          <p className="mt-1 text-sm text-ink-muted">{t('layer1Subtitle')}</p>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onClick={() => {
              if (isSelecting) clearSelection();
              else setSelectMode(true);
            }}
            className={`pressable inline-flex items-center gap-1.5 rounded-xl border px-3 py-2 text-xs font-medium transition-colors ${
              isSelecting
                ? 'border-accent bg-accent-soft text-accent'
                : 'border-border bg-surface text-ink-secondary hover:bg-surface-subtle hover:text-ink'
            }`}
          >
            <CheckSquare className="h-3.5 w-3.5" />
            <span>{isSelecting ? t('multiSelectDoneBtn') : t('multiSelectBtn')}</span>
          </button>

          <button
            type="button"
            onClick={() => {
              setCreateSceneInitialSkills([]);
              setCreateSceneOpen(true);
            }}
            className="pressable inline-flex items-center gap-1.5 rounded-xl border border-border bg-surface px-3.5 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink"
          >
            <FolderPlus className="h-3.5 w-3.5" />
            {t('scenesNewBtn')}
          </button>

          <button
            type="button"
            onClick={onCreateSkill}
            className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-3.5 py-2 text-xs font-medium text-white hover:bg-accent-hover"
          >
            <Plus className="h-3.5 w-3.5" />
            {t('layer1NewSkill')}
          </button>
        </div>
      </div>

      {/* Search + Status Filters + Type Filters */}
      <div className="flex flex-wrap items-center gap-2.5">
        <div className="relative min-w-[220px] flex-1 max-w-md">
          <Search className="pointer-events-none absolute top-1/2 left-3.5 h-3.5 w-3.5 -translate-y-1/2 text-ink-muted" />
          <input
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t('layer1SearchPlaceholder')}
            className="w-full rounded-xl border border-border bg-surface py-1.5 pr-8 pl-9 text-xs text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
          />
          {query && (
            <button
              type="button"
              onClick={() => setQuery('')}
              className="absolute top-1/2 right-2.5 -translate-y-1/2 rounded p-0.5 text-ink-muted hover:text-ink"
              aria-label={t('clear')}
            >
              <X className="h-3.5 w-3.5" />
            </button>
          )}
        </div>

        {/* Status Filter Pills */}
        <div className="flex items-center gap-1 rounded-xl border border-border bg-surface p-1 text-xs">
          {(
            [
              ['all', t('layer1FilterAll', { n: counts.total })],
              ['enabled', t('layer1FilterEnabled', { n: counts.enabled })],
              ['disabled', t('layer1FilterDisabled', { n: counts.disabled })],
            ] as [StatusFilter, string][]
          ).map(([key, label]) => (
            <button
              key={key}
              type="button"
              onClick={() => setStatusFilter(key)}
              className={`rounded-lg px-2.5 py-1 font-medium transition-colors ${
                statusFilter === key
                  ? 'bg-accent text-white'
                  : 'text-ink-muted hover:bg-surface-subtle hover:text-ink'
              }`}
            >
              {label}
            </button>
          ))}
        </div>

        {/* Kind Filter Pills */}
        <div className="flex items-center gap-1 rounded-xl border border-border bg-surface p-1 text-xs">
          {(
            [
              ['all', `${t('typeSkill')} + ${t('typeScene')}`],
              ['skills', t('layer1FilterSkills', { n: counts.totalSkills })],
              ['scenes', t('layer1FilterScenes', { n: counts.totalScenes })],
            ] as [KindFilter, string][]
          ).map(([key, label]) => (
            <button
              key={key}
              type="button"
              onClick={() => setKindFilter(key)}
              className={`rounded-lg px-2.5 py-1 font-medium transition-colors ${
                kindFilter === key
                  ? 'bg-surface-subtle text-ink'
                  : 'text-ink-muted hover:text-ink'
              }`}
            >
              {label}
            </button>
          ))}
        </div>

        <span className="ml-auto hidden font-mono text-xs text-ink-muted tabular-nums xl:inline">
          {t('layer1Footprint', {
            chars: data.layer1.description_chars.toLocaleString(),
          })}
        </span>
      </div>

      {/* Unified Peer-Level High-Density Card Grid */}
      {allEntries.length === 0 ? (
        <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-border-strong bg-surface/60 px-6 py-16 text-center">
          <Zap className="mb-2.5 h-8 w-8 text-ink-muted opacity-50" />
          <div className="text-base font-medium text-ink">{t('layer1EmptyDirect')}</div>
          <p className="mt-1 max-w-md text-xs text-ink-muted">
            {t('layer1EmptyDirectDesc')}
          </p>
          <div className="mt-5 flex items-center gap-2.5">
            <button
              type="button"
              onClick={() => onNavigate('discover')}
              className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-4 py-2 text-xs font-medium text-white hover:bg-accent-hover"
            >
              <Compass className="h-3.5 w-3.5" />
              {t('layer1GoDiscover')}
            </button>
            <button
              type="button"
              onClick={onCreateSkill}
              className="pressable rounded-xl border border-border bg-surface px-4 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle"
            >
              {t('layer1NewSkill')}
            </button>
          </div>
        </div>
      ) : visibleEntries.length === 0 ? (
        <div className="rounded-2xl border border-border bg-surface py-12 text-center text-sm text-ink-muted">
          {t('skillsNoMatch')}
        </div>
      ) : (
        <div className="grid grid-cols-[repeat(auto-fill,minmax(290px,1fr))] gap-3.5">
          {visibleEntries.map((entry) => {
            const checked = selectedKeys.has(entry.key);

            if (entry.kind === 'skill') {
              const sk = entry.skill;
              const isDirect = entry.enabled;
              const isBundled = sk.source_type === 'bundled';
              const isCustomized = Boolean(sk.customized);
              const hasUpdate = Boolean(sk.update_status?.update_available);
              const canUpdate =
                sk.source_type === 'git' || sk.source_type === 'local';
              const toggleKey = `skill:${sk.id}`;
              const updateKey = `upd-skill:${sk.id}`;
              const isUpdating = busyUpdateKeys.has(updateKey);

              return (
                <div
                  key={entry.key}
                  onClick={() => {
                    if (isSelecting) toggleSelected(entry.key);
                    else onOpenSkill(sk.id, 'read');
                  }}
                  className={`group flex cursor-pointer flex-col justify-between rounded-2xl border p-4 transition-all ${
                    checked
                      ? 'border-accent bg-accent-soft/25 ring-1 ring-accent/30'
                      : isDirect
                        ? isBundled
                          ? 'border-accent/35 bg-accent-soft/15 hover:border-accent/60'
                          : 'border-border bg-surface hover:border-border-strong'
                        : isBundled
                          ? 'border-accent/25 bg-accent-soft/10 opacity-75 hover:border-accent/50 hover:opacity-100'
                          : 'border-border/70 bg-surface opacity-75 hover:border-border-strong hover:opacity-100'
                  }`}
                >
                  <div>
                    <div className="flex items-start justify-between gap-2.5">
                      <div className="flex min-w-0 flex-1 items-center gap-2">
                        {isSelecting ? (
                          <button
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation();
                              toggleSelected(entry.key);
                            }}
                            aria-label={`Select ${sk.name || sk.id}`}
                            className={`flex h-4 w-4 shrink-0 items-center justify-center rounded border ${
                              checked
                                ? 'border-accent bg-accent text-white'
                                : 'border-border-strong bg-surface'
                            }`}
                          >
                            {checked && <Check className="h-3 w-3 stroke-[2.8]" />}
                          </button>
                        ) : (
                          <span
                            className={`flex h-6 w-6 shrink-0 items-center justify-center rounded-lg ${
                              isDirect
                                ? isBundled
                                  ? 'bg-accent-soft text-accent'
                                  : 'bg-emerald-500/12 text-emerald-600 dark:text-emerald-400'
                                : 'bg-surface-subtle text-ink-muted'
                            }`}
                          >
                            {isBundled ? (
                              <Sparkles className="h-3.5 w-3.5" />
                            ) : (
                              <Zap className="h-3.5 w-3.5" />
                            )}
                          </span>
                        )}
                        <span className="min-w-0 truncate text-sm font-semibold text-ink group-hover:text-accent">
                          {sk.name || sk.id}
                        </span>
                      </div>

                      <div
                        className="shrink-0"
                        onClick={(e) => e.stopPropagation()}
                      >
                        <ToggleSwitch
                          size="sm"
                          checked={isDirect}
                          disabled={busyToggleKeys.has(toggleKey)}
                          onCheckedChange={(val) =>
                            runToggle(toggleKey, () => onToggleDirect(sk.id, val))
                          }
                          ariaLabel={`${t('layer1TurnOff')}: ${sk.name || sk.id}`}
                        />
                      </div>
                    </div>

                    <p className="mt-2.5 line-clamp-2 text-xs leading-relaxed text-ink-muted">
                      {sk.description || t('skillsNoDesc')}
                    </p>
                  </div>

                  {/* Symmetric Footer */}
                  <div
                    className="mt-3.5 flex items-center justify-between gap-2 border-t border-border/70 pt-2.5 text-[11px]"
                    onClick={(e) => e.stopPropagation()}
                  >
                    <div className="flex min-w-0 items-center gap-1.5">
                      {isBundled ? (
                        <span className="inline-flex shrink-0 items-center gap-1 rounded border border-accent/25 bg-accent-soft px-1.5 py-0.5 font-medium text-accent">
                          <Sparkles className="h-2.5 w-2.5" />
                          {t('skillsSourceBundled')}
                        </span>
                      ) : (
                        <span className="rounded bg-surface-subtle px-1.5 py-0.5 font-medium text-ink-secondary">
                          {t('typeSkill')}
                        </span>
                      )}
                      {isCustomized && (
                        <span className="shrink-0 rounded border border-amber-300/70 bg-amber-50 px-1.5 py-0.5 font-medium text-amber-700 dark:border-amber-700/60 dark:bg-amber-950/40 dark:text-amber-300">
                          {t('skillsCustomizedBadge')}
                        </span>
                      )}
                      {sk.mounts.scenes.length > 0 && (
                        <span className="truncate text-ink-muted">
                          · {t('layer1AlsoInScenes', { n: sk.mounts.scenes.length })}
                        </span>
                      )}
                    </div>

                    <div className="flex shrink-0 items-center gap-1">
                      {canUpdate &&
                        (hasUpdate ? (
                          <button
                            type="button"
                            disabled={isUpdating}
                            onClick={() =>
                              runUpdate(updateKey, () => onUpdateSingleSkill(sk.id))
                            }
                            className="pressable inline-flex items-center gap-1 rounded-lg bg-amber-500 px-2 py-1 text-[11px] font-medium text-white hover:bg-amber-600 disabled:opacity-60"
                            title={t('update')}
                          >
                            {isUpdating ? (
                              <Loader2 className="h-3 w-3 animate-spin" />
                            ) : (
                              <ArrowUpCircle className="h-3 w-3" />
                            )}
                            {t('update')}
                          </button>
                        ) : (
                          <button
                            type="button"
                            disabled={isUpdating}
                            onClick={() =>
                              runUpdate(updateKey, () => onUpdateSingleSkill(sk.id))
                            }
                            className="pressable rounded-lg p-1.5 text-ink-muted hover:bg-surface-subtle hover:text-ink disabled:opacity-50"
                            title={t('update')}
                            aria-label={t('update')}
                          >
                            <RefreshCw
                              className={`h-3.5 w-3.5 ${isUpdating ? 'animate-spin' : ''}`}
                            />
                          </button>
                        ))}

                      <button
                        type="button"
                        onClick={() => onOpenSkill(sk.id, 'edit')}
                        className="pressable rounded-lg p-1.5 text-ink-muted hover:bg-surface-subtle hover:text-ink"
                        title={t('edit')}
                        aria-label={t('edit')}
                      >
                        <Pencil className="h-3.5 w-3.5" />
                      </button>

                      <button
                        type="button"
                        onClick={() =>
                          setDeleteSkillTarget({
                            id: sk.id,
                            name: sk.name || sk.id,
                          })
                        }
                        className="pressable rounded-lg p-1.5 text-ink-muted hover:bg-rose-50 hover:text-rose-600 dark:hover:bg-rose-950/30 dark:hover:text-rose-400"
                        title={t('delete')}
                        aria-label={t('delete')}
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  </div>
                </div>
              );
            }

            // Scene Card
            const sc = entry.scene;
            const toggleKey = `scene:${sc.scene_id}`;
            const updateKey = `upd-scene:${sc.scene_id}`;
            const isUpdating = busyUpdateKeys.has(updateKey);
            const hasOutdated = sc.outdated_count > 0;
            const canBatchUpdate = sc.updatable_skill_ids.length > 0;
            const memberRatioLabel =
              sc.enabled_member_count < sc.member_count
                ? t('sceneMembersEnabledRatio', {
                    enabled: sc.enabled_member_count,
                    total: sc.member_count,
                  })
                : t('scenesMemberCount', { n: sc.member_count });

            return (
              <div
                key={entry.key}
                onClick={() => {
                  if (isSelecting) toggleSelected(entry.key);
                  else onOpenScene(sc.scene_id);
                }}
                className={`group flex cursor-pointer flex-col justify-between rounded-2xl border p-4 transition-all ${
                  checked
                    ? 'border-accent bg-accent-soft/25 ring-1 ring-accent/30'
                    : sc.enabled
                      ? 'border-border bg-surface hover:border-border-strong'
                      : 'border-border/70 bg-surface opacity-75 hover:border-border-strong hover:opacity-100'
                }`}
              >
                <div>
                  <div className="flex items-start justify-between gap-2.5">
                    <div className="flex min-w-0 flex-1 items-center gap-2">
                      {isSelecting ? (
                        <button
                          type="button"
                          onClick={(e) => {
                            e.stopPropagation();
                            toggleSelected(entry.key);
                          }}
                          aria-label={`Select ${sc.scene_id}`}
                          className={`flex h-4 w-4 shrink-0 items-center justify-center rounded border ${
                            checked
                              ? 'border-accent bg-accent text-white'
                              : 'border-border-strong bg-surface'
                          }`}
                        >
                          {checked && <Check className="h-3 w-3 stroke-[2.8]" />}
                        </button>
                      ) : (
                        <span
                          className={`flex h-6 w-6 shrink-0 items-center justify-center rounded-lg ${
                            sc.enabled
                              ? 'bg-accent-soft text-accent'
                              : 'bg-surface-subtle text-ink-muted'
                          }`}
                        >
                          <Layers className="h-3.5 w-3.5" />
                        </span>
                      )}
                      <span className="min-w-0 truncate text-sm font-semibold text-ink group-hover:text-accent">
                        {sc.scene_id}
                      </span>
                    </div>

                    <div
                      className="shrink-0"
                      onClick={(e) => e.stopPropagation()}
                    >
                      <ToggleSwitch
                        size="sm"
                        checked={sc.enabled}
                        disabled={busyToggleKeys.has(toggleKey)}
                        onCheckedChange={(val) =>
                          runToggle(toggleKey, () =>
                            onToggleSceneEnabled(sc.scene_id, val),
                          )
                        }
                        ariaLabel={`${t('layer1TurnOff')}: ${sc.scene_id}`}
                      />
                    </div>
                  </div>

                  <p className="mt-2.5 line-clamp-2 text-xs leading-relaxed text-ink-muted">
                    {sc.description || t('skillsNoDesc')}
                  </p>
                </div>

                {/* Symmetric Footer */}
                <div
                  className="mt-3.5 flex items-center justify-between gap-2 border-t border-border/70 pt-2.5 text-[11px]"
                  onClick={(e) => e.stopPropagation()}
                >
                  <div className="flex min-w-0 items-center gap-1.5">
                    <span className="rounded bg-accent-soft px-1.5 py-0.5 font-medium text-accent">
                      {t('typeScene')}
                    </span>
                    <span className="truncate font-mono text-ink-muted tabular-nums">
                      {memberRatioLabel}
                    </span>
                    {sc.effective_force_subdir && (
                      <span className="shrink-0 rounded bg-emerald-500/12 px-1.5 py-0.5 font-medium text-emerald-700 dark:text-emerald-300">
                        {t('sceneForceSubdirBadge')}
                      </span>
                    )}
                  </div>

                  <div className="flex shrink-0 items-center gap-1">
                    {canBatchUpdate &&
                      (hasOutdated ? (
                        <button
                          type="button"
                          disabled={isUpdating}
                          onClick={() =>
                            runUpdate(updateKey, () => onUpdateSceneSkills(sc))
                          }
                          className="pressable inline-flex items-center gap-1 rounded-lg bg-amber-500 px-2 py-1 text-[11px] font-medium text-white hover:bg-amber-600 disabled:opacity-60"
                          title={t('sceneUpdateAllBtn')}
                        >
                          {isUpdating ? (
                            <Loader2 className="h-3 w-3 animate-spin" />
                          ) : (
                            <ArrowUpCircle className="h-3 w-3" />
                          )}
                          {t('sceneUpdateCountBtn', { n: sc.outdated_count })}
                        </button>
                      ) : (
                        <button
                          type="button"
                          disabled={isUpdating}
                          onClick={() =>
                            runUpdate(updateKey, () => onUpdateSceneSkills(sc))
                          }
                          className="pressable rounded-lg p-1.5 text-ink-muted hover:bg-surface-subtle hover:text-ink disabled:opacity-50"
                          title={t('sceneUpdateAllBtn')}
                          aria-label={t('sceneUpdateAllBtn')}
                        >
                          <RefreshCw
                            className={`h-3.5 w-3.5 ${isUpdating ? 'animate-spin' : ''}`}
                          />
                        </button>
                      ))}

                    <button
                      type="button"
                      onClick={() => onOpenScene(sc.scene_id)}
                      className="pressable rounded-lg p-1.5 text-ink-muted hover:bg-surface-subtle hover:text-ink"
                      title={t('edit')}
                      aria-label={t('edit')}
                    >
                      <Pencil className="h-3.5 w-3.5" />
                    </button>

                    <button
                      type="button"
                      onClick={() => setDeleteSceneTarget(sc.scene_id)}
                      className="pressable rounded-lg p-1.5 text-ink-muted hover:bg-rose-50 hover:text-rose-600 dark:hover:bg-rose-950/30 dark:hover:text-rose-400"
                      title={t('scenesDeleteBtn')}
                      aria-label={t('scenesDeleteBtn')}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {/* Calm beginner tip only when user hasn't created any scenes yet */}
      {scenes.length === 0 && allEntries.length > 0 && (
        <div className="flex flex-wrap items-center justify-between gap-4 rounded-2xl border border-border bg-surface px-5 py-3.5">
          <div className="flex items-center gap-3">
            <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-accent-soft text-accent">
              <Sparkles className="h-3.5 w-3.5" />
            </span>
            <div className="text-xs">
              <span className="font-semibold text-ink">
                {t('layer1BeginnerTipTitle')}：
              </span>
              <span className="text-ink-muted">{t('layer1BeginnerTipDesc')}</span>
            </div>
          </div>
          <button
            type="button"
            onClick={() => {
              setCreateSceneInitialSkills([]);
              setCreateSceneOpen(true);
            }}
            className="pressable inline-flex items-center gap-1 rounded-xl border border-border bg-surface px-3 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink"
          >
            <FolderPlus className="h-3.5 w-3.5" />
            {t('layer1CreateFirstScene')}
          </button>
        </div>
      )}

      {/* Floating Bottom Batch Action Bar for Workbench */}
      {selectedKeys.size > 0 && (
        <div className="fixed bottom-5 left-1/2 z-30 flex -translate-x-1/2 flex-wrap items-center gap-2 rounded-2xl border border-border-strong bg-surface/95 px-4 py-2.5 shadow-2xl backdrop-blur-md">
          <span className="text-xs font-semibold text-ink">
            {t('multiSelectCount', { n: selectedKeys.size })}
          </span>
          <button
            type="button"
            onClick={() => setSelectedKeys(new Set(visibleEntries.map((e) => e.key)))}
            className="rounded-lg px-2 py-1 text-xs text-ink-secondary hover:bg-surface-subtle hover:text-ink"
          >
            {t('multiSelectAll')}
          </button>
          <button
            type="button"
            onClick={clearSelection}
            className="rounded-lg px-2 py-1 text-xs text-ink-muted hover:bg-surface-subtle hover:text-ink"
          >
            {t('multiSelectClear')}
          </button>

          <div className="mx-1 h-4 w-px bg-border" />

          {selectedSkillIds.length > 0 && (
            <button
              type="button"
              disabled={batchBusy !== null}
              onClick={() => {
                setCreateSceneInitialSkills(selectedSkillIds);
                setCreateSceneOpen(true);
              }}
              className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-3 py-1.5 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
            >
              <FolderPlus className="h-3.5 w-3.5" />
              {t('batchCreateScene')}
            </button>
          )}

          <button
            type="button"
            disabled={batchBusy !== null}
            onClick={() => handleBatchSetEnabled(true)}
            className="pressable inline-flex items-center gap-1.5 rounded-xl border border-border bg-surface px-3 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink disabled:opacity-50"
          >
            <Power className="h-3.5 w-3.5 text-emerald-500" />
            {t('batchEnable')}
          </button>

          <button
            type="button"
            disabled={batchBusy !== null}
            onClick={() => handleBatchSetEnabled(false)}
            className="pressable inline-flex items-center gap-1.5 rounded-xl border border-border bg-surface px-3 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink disabled:opacity-50"
          >
            <PowerOff className="h-3.5 w-3.5 text-ink-muted" />
            {t('batchDisable')}
          </button>

          <button
            type="button"
            disabled={batchBusy !== null}
            onClick={handleBatchUpdate}
            className="pressable inline-flex items-center gap-1.5 rounded-xl border border-border bg-surface px-3 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink disabled:opacity-50"
          >
            {batchBusy === 'update' ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <RefreshCw className="h-3.5 w-3.5" />
            )}
            {batchBusy === 'update' ? t('batchUpdating') : t('batchUpdate')}
          </button>

          <button
            type="button"
            disabled={batchBusy !== null}
            onClick={() => setBatchDeleteOpen(true)}
            className="pressable inline-flex items-center gap-1.5 rounded-xl border border-rose-200 bg-rose-50 px-3 py-1.5 text-xs font-medium text-rose-600 hover:bg-rose-100 dark:border-rose-900/60 dark:bg-rose-950/40 dark:text-rose-400"
          >
            <Trash2 className="h-3.5 w-3.5" />
            {t('batchDelete')}
          </button>
        </div>
      )}

      {/* AI-Assisted Create Scene Modal */}
      <CreateSceneModal
        open={createSceneOpen}
        onClose={() => setCreateSceneOpen(false)}
        initialSkillIds={createSceneInitialSkills}
        onCreated={async (sceneId) => {
          clearSelection();
          await onMutated();
          onOpenScene(sceneId);
        }}
      />

      {/* Batch Delete Confirmation Modal */}
      <Dialog.Root open={batchDeleteOpen} onOpenChange={setBatchDeleteOpen}>
        <Dialog.Portal>
          <Dialog.Backdrop className="base-modal-backdrop fixed inset-0 z-50 bg-black/35 backdrop-blur-[2px]" />
          <Dialog.Popup className="base-modal-popup fixed top-1/2 left-1/2 z-50 w-[min(480px,92vw)] -translate-x-1/2 -translate-y-1/2 rounded-2xl border border-border bg-surface p-6 shadow-2xl outline-none">
            <div className="flex items-start justify-between gap-3">
              <div className="flex items-center gap-2.5">
                <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-rose-500/15 text-rose-600 dark:text-rose-400">
                  <AlertTriangle className="h-4.5 w-4.5" />
                </span>
                <Dialog.Title className="text-base font-semibold text-ink">
                  {t('batchDeleteTitle', { n: selectedEntries.length })}
                </Dialog.Title>
              </div>
              <Dialog.Close
                aria-label={t('close')}
                className="rounded-lg p-1 text-ink-muted hover:bg-surface-subtle"
              >
                <X className="h-4 w-4" />
              </Dialog.Close>
            </div>

            <p className="mt-3 text-xs leading-relaxed text-ink-muted">
              {t('batchDeleteDesc')}
            </p>
            <div className="mt-3 flex max-h-32 flex-wrap gap-1.5 overflow-y-auto rounded-xl border border-border bg-surface-subtle/50 p-3">
              {selectedEntries.map((entry) => (
                <span
                  key={entry.key}
                  className="inline-flex items-center gap-1 rounded-md border border-border bg-surface px-2 py-0.5 font-mono text-[11px] text-ink"
                >
                  {entry.kind === 'scene' ? (
                    <Layers className="h-2.5 w-2.5 text-accent" />
                  ) : (
                    <Zap className="h-2.5 w-2.5 text-emerald-500" />
                  )}
                  {entry.kind === 'scene'
                    ? entry.scene.scene_id
                    : entry.skill.name || entry.skill.id}
                </span>
              ))}
            </div>

            <div className="mt-5 flex justify-end gap-2">
              <button
                type="button"
                disabled={batchBusy === 'delete'}
                onClick={() => setBatchDeleteOpen(false)}
                className="pressable rounded-xl border border-border px-4 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle"
              >
                {t('cancel')}
              </button>
              <button
                type="button"
                disabled={batchBusy === 'delete'}
                onClick={handleBatchDelete}
                className="pressable inline-flex items-center gap-1.5 rounded-xl bg-rose-600 px-4 py-2 text-xs font-medium text-white hover:bg-rose-700 disabled:opacity-50"
              >
                {batchBusy === 'delete' && (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                )}
                {batchBusy === 'delete' ? t('deleting') : t('batchDelete')}
              </button>
            </div>
          </Dialog.Popup>
        </Dialog.Portal>
      </Dialog.Root>

      {/* Single Item Safe Delete Modals */}
      <DeleteSkillModal
        target={deleteSkillTarget}
        onClose={() => setDeleteSkillTarget(null)}
        onDeleted={onMutated}
      />
      <DeleteSceneModal
        sceneId={deleteSceneTarget}
        onClose={() => setDeleteSceneTarget(null)}
        onDeleted={async () => {
          await onMutated();
        }}
      />
    </div>
  );
}
