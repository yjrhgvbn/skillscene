import { useEffect, useMemo, useRef, useState } from 'react';
import { Dialog } from '@base-ui/react/dialog';
import { Popover } from '@base-ui/react/popover';
import {
  AlertTriangle,
  ArrowUpCircle,
  Check,
  CheckSquare,
  Compass,
  ExternalLink,
  FolderInput,
  FolderPlus,
  Layers,
  LayoutGrid,
  List,
  Loader2,
  Pencil,
  Plus,
  RefreshCw,
  Search,
  Sparkles,
  Trash2,
  Unlink,
  X,
} from 'lucide-react';
import type { BootstrapData, LibrarySkill, NavView } from '../types/api';
import {
  apiRequest,
  extractRepoWebUrl,
  formatUpdateFailures,
  getSyncError,
  triggerAutoSync,
  type BatchUpdateResultFields,
  type SyncResultFields,
} from '../lib/api';
import { useI18n } from '../i18n/translations';
import { useToast } from '../components/ui/ToastProvider';
import { ScenePickerPopover } from '../components/ui/ScenePickerPopover';
import { DeleteSkillModal } from '../components/DeleteSkillModal';
import { CreateSceneModal } from '../components/CreateSceneModal';

type FilterMode = 'all' | 'standalone' | 'in_scenes' | 'updates';

interface SkillsViewProps {
  data: BootstrapData;
  checkingUpdates: boolean;
  updatingAll: boolean;
  onCheckUpdates: () => Promise<void>;
  onUpdateAll: () => Promise<void>;
  onUpdateSingle: (skillId: string) => Promise<void>;
  onSaveSkillScenes: (skillId: string, nextScenes: string[]) => Promise<void>;
  onQuickCreateScene: (sceneId: string) => Promise<void>;
  onOpenSkill: (skillId: string, initialTab?: 'read' | 'edit' | 'files') => void;
  onCreateSkill: () => void;
  onOpenImport: () => void;
  onOpenScene: (sceneId: string) => void;
  onNavigate: (view: NavView) => void;
  onMutated: () => Promise<void>;
}

export function SkillsView({
  data,
  checkingUpdates,
  updatingAll,
  onCheckUpdates,
  onUpdateAll,
  onUpdateSingle,
  onSaveSkillScenes,
  onQuickCreateScene,
  onOpenSkill,
  onCreateSkill,
  onOpenImport,
  onOpenScene,
  onNavigate,
  onMutated,
}: SkillsViewProps) {
  const { t } = useI18n();
  const { notify } = useToast();

  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState<FilterMode>('all');
  const [layout, setLayout] = useState<'grid' | 'list'>('grid');
  const [updatingIds, setUpdatingIds] = useState<Set<string>>(new Set());
  const [detachingIds, setDetachingIds] = useState<Set<string>>(new Set());
  const [deleteTarget, setDeleteTarget] = useState<{ id: string; name: string } | null>(
    null,
  );

  // Multi-select state
  const [selectMode, setSelectMode] = useState(false);
  const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());
  const [batchSceneModalOpen, setBatchSceneModalOpen] = useState(false);
  const [batchDeleteOpen, setBatchDeleteOpen] = useState(false);
  const [batchBusy, setBatchBusy] = useState<'update' | 'delete' | 'addScene' | null>(null);
  const [addScenePopoverOpen, setAddScenePopoverOpen] = useState(false);

  const searchInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      if (
        e.key === '/' &&
        document.activeElement?.tagName !== 'INPUT' &&
        document.activeElement?.tagName !== 'TEXTAREA'
      ) {
        e.preventDefault();
        searchInputRef.current?.focus();
      } else if (e.key === 'Escape' && (selectMode || selectedIds.size > 0)) {
        setSelectMode(false);
        setSelectedIds(new Set());
      }
    }
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [selectMode, selectedIds.size]);

  function getSkillSceneIds(sk: LibrarySkill): string[] {
    return sk.mounts.scenes.map((s) => s.scene_id);
  }

  const counts = useMemo(() => {
    let standalone = 0;
    let inScenes = 0;
    let updates = 0;
    for (const sk of data.library) {
      if (getSkillSceneIds(sk).length > 0) inScenes++;
      else standalone++;
      if (sk.update_status?.update_available) updates++;
    }
    return { total: data.library.length, standalone, inScenes, updates };
  }, [data.library]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return data.library.filter((sk) => {
      const sceneIds = getSkillSceneIds(sk);
      if (filter === 'standalone' && sceneIds.length > 0) return false;
      if (filter === 'in_scenes' && sceneIds.length === 0) return false;
      if (filter === 'updates' && !sk.update_status?.update_available) return false;
      if (!q) return true;
      return (
        sk.id.toLowerCase().includes(q) ||
        sk.name.toLowerCase().includes(q) ||
        sk.description.toLowerCase().includes(q) ||
        sceneIds.some((sid) => sid.toLowerCase().includes(q))
      );
    });
  }, [data.library, filter, query]);

  const selectedArray = useMemo(() => Array.from(selectedIds), [selectedIds]);
  const isSelecting = selectMode || selectedIds.size > 0;

  function toggleSelected(skillId: string) {
    setSelectedIds((prev) => {
      const next = new Set(prev);
      if (next.has(skillId)) next.delete(skillId);
      else next.add(skillId);
      return next;
    });
  }

  function clearSelection() {
    setSelectedIds(new Set());
    setSelectMode(false);
  }

  async function handleSingleUpdate(skillId: string) {
    setUpdatingIds((prev) => new Set(prev).add(skillId));
    try {
      await onUpdateSingle(skillId);
    } finally {
      setUpdatingIds((prev) => {
        const s = new Set(prev);
        s.delete(skillId);
        return s;
      });
    }
  }

  async function handleDetachSource(sk: LibrarySkill) {
    setDetachingIds((prev) => new Set(prev).add(sk.id));
    try {
      await apiRequest(`/api/library/${encodeURIComponent(sk.id)}/detach-source`, {
        method: 'POST',
        body: {},
      });
      notify(t('skillsDetachedToast', { name: sk.name || sk.id }), 'success');
      await onMutated();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setDetachingIds((prev) => {
        const s = new Set(prev);
        s.delete(sk.id);
        return s;
      });
    }
  }

  async function handleBatchUpdate() {
    if (selectedArray.length === 0) return;
    setBatchBusy('update');
    try {
      const res = await apiRequest<BatchUpdateResultFields & SyncResultFields>(
        '/api/updates/apply',
        {
          method: 'POST',
          body: {
            skill_ids: selectedArray,
            allow_removals: true,
            auto_sync: true,
          },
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
      await onMutated();
      clearSelection();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setBatchBusy(null);
    }
  }

  async function handleBatchAddToScene(sceneId: string) {
    if (selectedArray.length === 0) return;
    setBatchBusy('addScene');
    setAddScenePopoverOpen(false);
    try {
      for (const skillId of selectedArray) {
        await apiRequest(`/api/scenes/${encodeURIComponent(sceneId)}/skills`, {
          method: 'POST',
          body: { skill_id: skillId, mount: 'auto' },
        });
      }
      const syncError = await triggerAutoSync();
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(
          t('batchAddedToSceneToast', { n: selectedArray.length, scene: sceneId }),
          'success',
        );
      }
      await onMutated();
      clearSelection();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setBatchBusy(null);
    }
  }

  async function handleBatchDelete() {
    if (selectedArray.length === 0) return;
    setBatchBusy('delete');
    try {
      for (const skillId of selectedArray) {
        await apiRequest(
          `/api/library/${encodeURIComponent(skillId)}?prune_refs=true&auto_sync=false`,
          { method: 'DELETE' },
        );
      }
      const syncError = await triggerAutoSync();
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('batchDeletedToast', { n: selectedArray.length }), 'success');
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

  function sourceLabel(sk: LibrarySkill): string {
    if (sk.source_type === 'git') return t('skillsSourceGit');
    if (sk.source_type === 'bundled') return t('skillsSourceBundled');
    if (sk.source_type === 'manual') return t('skillsSourceManual');
    if (sk.source_type === 'adopt' || sk.source_type === 'adopted')
      return t('skillsSourceAdopt');
    return t('skillsSourceLocal');
  }

  const allScenes = data.layer1.scenes;

  return (
    <div className="mx-auto w-full max-w-[1680px] space-y-5 pb-24">
      {/* Header & Actions */}
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div>
          <h1 className="text-2xl font-semibold tracking-tight text-ink">
            {t('skillsTitle')}
          </h1>
          <p className="mt-1 text-sm text-ink-muted">{t('skillsSubtitle')}</p>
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
            disabled={checkingUpdates}
            onClick={onCheckUpdates}
            className="pressable inline-flex items-center gap-1.5 rounded-xl border border-border bg-surface px-3 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink disabled:opacity-60"
          >
            <RefreshCw
              className={`h-3.5 w-3.5 ${checkingUpdates ? 'animate-spin' : ''}`}
            />
            <span>{checkingUpdates ? t('checkingUpdates') : t('checkUpdates')}</span>
          </button>

          <button
            type="button"
            onClick={onOpenImport}
            className="pressable inline-flex items-center gap-1.5 rounded-xl border border-border bg-surface px-3 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink"
          >
            <FolderInput className="h-3.5 w-3.5" />
            <span>{t('skillsImportBtn')}</span>
          </button>

          <button
            type="button"
            onClick={onCreateSkill}
            className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-3.5 py-2 text-xs font-medium text-white hover:bg-accent-hover"
          >
            <Plus className="h-3.5 w-3.5" />
            <span>{t('skillsNewBtn')}</span>
          </button>
        </div>
      </div>

      {/* Updates Banner when updates are available */}
      {counts.updates > 0 && (
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-amber-300/60 bg-amber-50/70 px-4 py-2.5 dark:border-amber-700/40 dark:bg-amber-950/25">
          <div className="flex items-center gap-2 text-xs font-medium text-amber-800 dark:text-amber-300">
            <ArrowUpCircle className="h-4 w-4 shrink-0" />
            <span>{t('skillsUpdatesBanner', { n: counts.updates })}</span>
          </div>
          <button
            type="button"
            disabled={updatingAll}
            onClick={onUpdateAll}
            className="pressable inline-flex items-center gap-1.5 rounded-lg bg-amber-500 px-3 py-1 text-xs font-medium text-white hover:bg-amber-600 disabled:opacity-50"
          >
            {updatingAll && <Loader2 className="h-3 w-3 animate-spin" />}
            {updatingAll ? t('updating') : t('updateAll', { n: counts.updates })}
          </button>
        </div>
      )}

      {/* Search + Filter Pills + Layout Toggle */}
      <div className="flex flex-wrap items-center gap-3">
        <div className="relative min-w-[240px] flex-1 max-w-md">
          <Search className="pointer-events-none absolute top-1/2 left-3.5 h-3.5 w-3.5 -translate-y-1/2 text-ink-muted" />
          <input
            ref={searchInputRef}
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t('skillsSearchPlaceholder')}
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

        <div className="flex flex-wrap items-center gap-1 rounded-xl border border-border bg-surface p-1 text-xs">
          {(
            [
              ['all', t('skillsFilterAll', { n: counts.total })],
              ['in_scenes', t('skillsFilterInScenes', { n: counts.inScenes })],
              ['standalone', t('skillsFilterLayer1', { n: counts.standalone })],
              ...(counts.updates > 0
                ? [['updates', t('skillsFilterUpdates', { n: counts.updates })]]
                : []),
            ] as [FilterMode, string][]
          ).map(([key, label]) => (
            <button
              key={key}
              type="button"
              onClick={() => setFilter(key)}
              className={`rounded-lg px-2.5 py-1 font-medium transition-colors ${
                filter === key
                  ? 'bg-accent text-white'
                  : 'text-ink-muted hover:bg-surface-subtle hover:text-ink'
              }`}
            >
              {label}
            </button>
          ))}
        </div>

        <div className="ml-auto inline-flex rounded-xl border border-border bg-surface p-1">
          <button
            type="button"
            onClick={() => setLayout('grid')}
            className={`rounded-lg p-1.5 transition-colors ${
              layout === 'grid'
                ? 'bg-surface-subtle text-ink'
                : 'text-ink-muted hover:text-ink'
            }`}
            title={t('skillsViewGrid')}
            aria-label={t('skillsViewGrid')}
          >
            <LayoutGrid className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            onClick={() => setLayout('list')}
            className={`rounded-lg p-1.5 transition-colors ${
              layout === 'list'
                ? 'bg-surface-subtle text-ink'
                : 'text-ink-muted hover:text-ink'
            }`}
            title={t('skillsViewList')}
            aria-label={t('skillsViewList')}
          >
            <List className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>

      {/* Empty States */}
      {data.library.length === 0 ? (
        <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-border-strong bg-surface/60 px-6 py-14 text-center">
          <div className="text-base font-semibold text-ink">{t('skillsEmpty')}</div>
          <p className="mt-1 max-w-md text-xs text-ink-muted">{t('skillsEmptyDesc')}</p>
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
              className="pressable inline-flex items-center gap-1.5 rounded-xl border border-border bg-surface px-4 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle"
            >
              <Plus className="h-3.5 w-3.5" />
              {t('skillsNewBtn')}
            </button>
          </div>
        </div>
      ) : filtered.length === 0 ? (
        <div className="rounded-2xl border border-border bg-surface py-12 text-center text-sm text-ink-muted">
          {t('skillsNoMatch')}
        </div>
      ) : layout === 'grid' ? (
        /* ================= PURE CATALOG HIGH-DENSITY CARD GRID ================= */
        <div className="grid grid-cols-[repeat(auto-fill,minmax(290px,1fr))] gap-3.5">
          {filtered.map((sk) => {
            const isDirect = sk.mounts.direct_scopes.includes('global');
            const sceneIds = getSkillSceneIds(sk);
            const primarySceneId = sceneIds[0];
            const allSceneTitle = sceneIds.join(', ');
            const hasUpdate = Boolean(sk.update_status?.update_available);
            const isSourceMissing = sk.update_status?.status === 'source_missing';
            const repoWebUrl = isSourceMissing
              ? extractRepoWebUrl(sk.source_uri)
              : null;
            const updateError =
              sk.update_status?.status === 'error'
                ? sk.update_status.message || t('skillsUpdateFailed')
                : null;
            const canUpdate =
              !isSourceMissing &&
              ((sk.source_type === 'git' || sk.source_type === 'local') &&
                Boolean(sk.source_uri?.trim()));
            const isBundled = sk.source_type === 'bundled';
            const isCustomized = Boolean(sk.customized);
            const checked = selectedIds.has(sk.id);

            return (
              <div
                key={sk.id}
                onClick={() => {
                  if (isSelecting) toggleSelected(sk.id);
                  else onOpenSkill(sk.id, 'read');
                }}
                className={`group flex cursor-pointer flex-col justify-between rounded-2xl border p-4 transition-all ${
                  checked
                    ? 'border-accent bg-accent-soft/25 ring-1 ring-accent/30'
                    : isBundled
                      ? 'border-accent/35 bg-accent-soft/15 hover:border-accent/60'
                      : 'border-border bg-surface hover:border-border-strong'
                }`}
              >
                <div>
                  <div className="flex items-start justify-between gap-2">
                    <div className="flex min-w-0 flex-1 items-center gap-2">
                      <button
                        type="button"
                        onClick={(e) => {
                          e.stopPropagation();
                          toggleSelected(sk.id);
                        }}
                        aria-label={`Select ${sk.name || sk.id}`}
                        className={`flex h-4 w-4 shrink-0 items-center justify-center rounded border transition-all ${
                          checked
                            ? 'border-accent bg-accent text-white'
                            : isSelecting
                              ? 'border-border-strong bg-surface opacity-100'
                              : 'border-border-strong bg-surface opacity-0 group-hover:opacity-100'
                        }`}
                      >
                        {checked && <Check className="h-3 w-3 stroke-[2.8]" />}
                      </button>

                      {!isSelecting && isDirect && (
                        <span
                          className="h-2 w-2 shrink-0 rounded-full bg-emerald-500"
                          title={t('enabledBadge')}
                        />
                      )}
                      <span className="truncate text-sm font-semibold text-ink group-hover:text-accent">
                        {sk.name || sk.id}
                      </span>
                    </div>
                    <div className="flex shrink-0 items-center gap-1">
                      {isCustomized && (
                        <span className="rounded border border-amber-300/70 bg-amber-50 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 dark:border-amber-700/60 dark:bg-amber-950/40 dark:text-amber-300">
                          {t('skillsCustomizedBadge')}
                        </span>
                      )}
                      {isBundled ? (
                        <span className="inline-flex shrink-0 items-center gap-0.5 rounded border border-accent/25 bg-accent-soft px-1.5 py-0.5 text-[10px] font-medium text-accent">
                          <Sparkles className="h-2.5 w-2.5" />
                          {sourceLabel(sk)}
                        </span>
                      ) : (
                        <span className="shrink-0 rounded bg-surface-subtle px-1.5 py-0.5 text-[10px] font-medium text-ink-muted">
                          {sourceLabel(sk)}
                        </span>
                      )}
                    </div>
                  </div>

                  <p className="mt-2 line-clamp-2 text-xs leading-relaxed text-ink-muted">
                    {sk.description || t('skillsNoDesc')}
                  </p>
                  {isSourceMissing && (
                    <div
                      onClick={(e) => e.stopPropagation()}
                      className="mt-2.5 rounded-xl border border-amber-200/80 bg-amber-50/80 p-2.5 text-[11px] dark:border-amber-800/60 dark:bg-amber-950/30"
                    >
                      <div className="flex items-center gap-1.5 font-semibold text-amber-800 dark:text-amber-300">
                        <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                        <span>{t('skillsSourceMissingBadge')}</span>
                      </div>
                      <p className="mt-1 leading-relaxed text-amber-900/85 dark:text-amber-200/85">
                        {t('skillsSourceMissingDesc')}
                      </p>
                      <div className="mt-2 flex flex-wrap items-center gap-1.5">
                        {repoWebUrl && (
                          <a
                            href={repoWebUrl}
                            target="_blank"
                            rel="noopener noreferrer"
                            className="pressable inline-flex items-center gap-1 rounded-lg border border-amber-300/80 bg-surface px-2 py-1 text-[11px] font-medium text-ink-secondary hover:text-ink dark:border-amber-700/60"
                          >
                            <ExternalLink className="h-3 w-3" />
                            <span>{t('skillsOpenSourceRepo')}</span>
                          </a>
                        )}
                        <button
                          type="button"
                          disabled={detachingIds.has(sk.id)}
                          onClick={() => handleDetachSource(sk)}
                          className="pressable inline-flex items-center gap-1 rounded-lg border border-border bg-surface px-2 py-1 text-[11px] font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink disabled:opacity-60"
                        >
                          {detachingIds.has(sk.id) ? (
                            <Loader2 className="h-3 w-3 animate-spin" />
                          ) : (
                            <Unlink className="h-3 w-3" />
                          )}
                          <span>
                            {detachingIds.has(sk.id)
                              ? t('skillsDetachingToLocal')
                              : t('skillsDetachToLocal')}
                          </span>
                        </button>
                      </div>
                    </div>
                  )}
                  {updateError && (
                    <p
                      className="mt-2 flex items-center gap-1 truncate rounded-lg bg-rose-50 px-2 py-1 text-[11px] text-rose-700 dark:bg-rose-950/35 dark:text-rose-300"
                      title={updateError}
                    >
                      <AlertTriangle className="h-3 w-3 shrink-0" />
                      <span className="truncate">{updateError}</span>
                    </p>
                  )}
                </div>

                {/* Single-line Footer: Scene Tag (truncate) + ×N / + (left) | Quick Actions (right) */}
                <div
                  className="mt-3.5 flex items-center justify-between gap-2 border-t border-border/70 pt-2.5"
                  onClick={(e) => e.stopPropagation()}
                >
                  <div className="flex min-w-0 flex-1 flex-nowrap items-center gap-1 overflow-hidden">
                    {primarySceneId && (
                      <button
                        type="button"
                        onClick={() => onOpenScene(primarySceneId)}
                        title={primarySceneId}
                        className="inline-flex min-w-0 max-w-full items-center gap-1 overflow-hidden rounded-md border border-accent-border bg-accent-soft px-1.5 py-0.5 text-[11px] font-medium text-accent transition-colors hover:bg-accent hover:text-white"
                      >
                        <Layers className="h-2.5 w-2.5 shrink-0" />
                        <span className="truncate whitespace-nowrap">
                          {primarySceneId}
                        </span>
                      </button>
                    )}

                    {sceneIds.length === 0 ? (
                      <ScenePickerPopover
                        compact
                        allScenes={allScenes}
                        selectedScenes={sceneIds}
                        onSaveScenes={(next) => onSaveSkillScenes(sk.id, next)}
                        onQuickCreateScene={onQuickCreateScene}
                      />
                    ) : sceneIds.length === 1 ? (
                      <ScenePickerPopover
                        iconOnly
                        allScenes={allScenes}
                        selectedScenes={sceneIds}
                        onSaveScenes={(next) => onSaveSkillScenes(sk.id, next)}
                        onQuickCreateScene={onQuickCreateScene}
                      />
                    ) : (
                      <ScenePickerPopover
                        badgeLabel={`×${sceneIds.length}`}
                        badgeTitle={allSceneTitle}
                        allScenes={allScenes}
                        selectedScenes={sceneIds}
                        onSaveScenes={(next) => onSaveSkillScenes(sk.id, next)}
                        onQuickCreateScene={onQuickCreateScene}
                      />
                    )}
                  </div>

                  <div className="flex shrink-0 items-center gap-1">
                    {canUpdate &&
                      (hasUpdate ? (
                        <button
                          type="button"
                          disabled={updatingIds.has(sk.id)}
                          onClick={() => handleSingleUpdate(sk.id)}
                          className="pressable inline-flex items-center gap-1 rounded-lg bg-amber-500 px-2 py-1 text-[11px] font-medium text-white hover:bg-amber-600 disabled:opacity-60"
                        >
                          {updatingIds.has(sk.id) ? (
                            <Loader2 className="h-3 w-3 animate-spin" />
                          ) : (
                            <ArrowUpCircle className="h-3 w-3" />
                          )}
                          {t('update')}
                        </button>
                      ) : (
                        <button
                          type="button"
                          disabled={updatingIds.has(sk.id)}
                          onClick={() => handleSingleUpdate(sk.id)}
                          className="pressable rounded-lg p-1.5 text-ink-muted hover:bg-surface-subtle hover:text-ink"
                          title={t('update')}
                          aria-label={t('update')}
                        >
                          <RefreshCw
                            className={`h-3.5 w-3.5 ${updatingIds.has(sk.id) ? 'animate-spin' : ''}`}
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
                        setDeleteTarget({ id: sk.id, name: sk.name || sk.id })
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
          })}
        </div>
      ) : (
        /* ================= HIGH-DENSITY COMPACT LIST VIEW ================= */
        <div className="divide-y divide-border overflow-hidden rounded-2xl border border-border bg-surface">
          {filtered.map((sk) => {
            const isDirect = sk.mounts.direct_scopes.includes('global');
            const sceneIds = getSkillSceneIds(sk);
            const primarySceneId = sceneIds[0];
            const allSceneTitle = sceneIds.join(', ');
            const hasUpdate = Boolean(sk.update_status?.update_available);
            const isSourceMissing = sk.update_status?.status === 'source_missing';
            const repoWebUrl = isSourceMissing
              ? extractRepoWebUrl(sk.source_uri)
              : null;
            const updateError =
              sk.update_status?.status === 'error'
                ? sk.update_status.message || t('skillsUpdateFailed')
                : null;
            const canUpdate =
              !isSourceMissing &&
              ((sk.source_type === 'git' || sk.source_type === 'local') &&
                Boolean(sk.source_uri?.trim()));
            const isBundled = sk.source_type === 'bundled';
            const isCustomized = Boolean(sk.customized);
            const checked = selectedIds.has(sk.id);

            return (
              <div
                key={sk.id}
                onClick={() => {
                  if (isSelecting) toggleSelected(sk.id);
                  else onOpenSkill(sk.id, 'read');
                }}
                className={`group flex cursor-pointer items-center gap-3.5 px-4 py-2.5 transition-colors ${
                  checked
                    ? 'bg-accent-soft/35'
                    : isBundled
                      ? 'bg-accent-soft/10 hover:bg-accent-soft/20'
                      : 'hover:bg-surface-subtle/60'
                }`}
              >
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    toggleSelected(sk.id);
                  }}
                  aria-label={`Select ${sk.name || sk.id}`}
                  className={`flex h-4 w-4 shrink-0 items-center justify-center rounded border transition-all ${
                    checked
                      ? 'border-accent bg-accent text-white'
                      : isSelecting
                        ? 'border-border-strong bg-surface opacity-100'
                        : 'border-border-strong bg-surface opacity-0 group-hover:opacity-100'
                  }`}
                >
                  {checked && <Check className="h-3 w-3 stroke-[2.8]" />}
                </button>

                <div className="flex w-52 shrink-0 items-center gap-2">
                  {isDirect && (
                    <span
                      className="h-1.5 w-1.5 shrink-0 rounded-full bg-emerald-500"
                      title={t('enabledBadge')}
                    />
                  )}
                  <span className="truncate text-xs font-semibold text-ink group-hover:text-accent">
                    {sk.name || sk.id}
                  </span>
                  {isBundled ? (
                    <span className="inline-flex shrink-0 items-center gap-0.5 rounded border border-accent/25 bg-accent-soft px-1.5 py-0.5 text-[10px] font-medium text-accent">
                      <Sparkles className="h-2.5 w-2.5" />
                      {sourceLabel(sk)}
                    </span>
                  ) : (
                    <span className="shrink-0 rounded bg-surface-subtle px-1.5 py-0.5 text-[10px] font-medium text-ink-muted">
                      {sourceLabel(sk)}
                    </span>
                  )}
                  {isCustomized && (
                    <span className="shrink-0 rounded border border-amber-300/70 bg-amber-50 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 dark:border-amber-700/60 dark:bg-amber-950/40 dark:text-amber-300">
                      {t('skillsCustomizedBadge')}
                    </span>
                  )}
                  {isSourceMissing && (
                    <span
                      className="inline-flex shrink-0 items-center gap-0.5 rounded bg-amber-50 px-1.5 py-0.5 text-[10px] font-medium text-amber-800 dark:bg-amber-950/40 dark:text-amber-300"
                      title={t('skillsSourceMissingDesc')}
                    >
                      <AlertTriangle className="h-2.5 w-2.5" />
                      {t('skillsSourceMissingBadge')}
                    </span>
                  )}
                  {updateError && (
                    <span
                      className="inline-flex shrink-0 items-center gap-0.5 rounded bg-rose-50 px-1.5 py-0.5 text-[10px] font-medium text-rose-700 dark:bg-rose-950/40 dark:text-rose-300"
                      title={updateError}
                    >
                      <AlertTriangle className="h-2.5 w-2.5" />
                      {t('skillsUpdateFailed')}
                    </span>
                  )}
                </div>

                <p className="min-w-0 flex-1 truncate text-xs text-ink-muted">
                  {sk.description || t('skillsNoDesc')}
                </p>

                <div
                  className="flex max-w-[200px] shrink-0 flex-nowrap items-center gap-1 overflow-hidden"
                  onClick={(e) => e.stopPropagation()}
                >
                  {primarySceneId && (
                    <button
                      type="button"
                      onClick={() => onOpenScene(primarySceneId)}
                      title={primarySceneId}
                      className="inline-flex min-w-0 max-w-full items-center gap-1 overflow-hidden rounded-md border border-accent-border bg-accent-soft px-1.5 py-0.5 text-[11px] font-medium text-accent transition-colors hover:bg-accent hover:text-white"
                    >
                      <Layers className="h-2.5 w-2.5 shrink-0" />
                      <span className="truncate whitespace-nowrap">
                        {primarySceneId}
                      </span>
                    </button>
                  )}
                  {sceneIds.length === 0 ? (
                    <ScenePickerPopover
                      compact
                      allScenes={allScenes}
                      selectedScenes={sceneIds}
                      onSaveScenes={(next) => onSaveSkillScenes(sk.id, next)}
                      onQuickCreateScene={onQuickCreateScene}
                    />
                  ) : sceneIds.length === 1 ? (
                    <ScenePickerPopover
                      iconOnly
                      allScenes={allScenes}
                      selectedScenes={sceneIds}
                      onSaveScenes={(next) => onSaveSkillScenes(sk.id, next)}
                      onQuickCreateScene={onQuickCreateScene}
                    />
                  ) : (
                    <ScenePickerPopover
                      badgeLabel={`×${sceneIds.length}`}
                      badgeTitle={allSceneTitle}
                      allScenes={allScenes}
                      selectedScenes={sceneIds}
                      onSaveScenes={(next) => onSaveSkillScenes(sk.id, next)}
                      onQuickCreateScene={onQuickCreateScene}
                    />
                  )}
                </div>

                <div
                  className="flex shrink-0 items-center gap-1"
                  onClick={(e) => e.stopPropagation()}
                >
                  {isSourceMissing && repoWebUrl && (
                    <a
                      href={repoWebUrl}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="pressable inline-flex items-center gap-1 rounded-md border border-amber-300/80 bg-amber-50 px-2 py-0.5 text-[11px] font-medium text-amber-800 hover:bg-amber-100 dark:border-amber-700/60 dark:bg-amber-950/35 dark:text-amber-300"
                      title={t('skillsOpenSourceRepo')}
                    >
                      <ExternalLink className="h-3 w-3" />
                      <span>{t('skillsOpenSourceRepo')}</span>
                    </a>
                  )}
                  {isSourceMissing && (
                    <button
                      type="button"
                      disabled={detachingIds.has(sk.id)}
                      onClick={() => handleDetachSource(sk)}
                      className="pressable inline-flex items-center gap-1 rounded-md border border-border bg-surface px-2 py-0.5 text-[11px] font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink disabled:opacity-60"
                    >
                      {detachingIds.has(sk.id) ? (
                        <Loader2 className="h-3 w-3 animate-spin" />
                      ) : (
                        <Unlink className="h-3 w-3" />
                      )}
                      <span>{t('skillsDetachToLocal')}</span>
                    </button>
                  )}
                  {canUpdate &&
                    (hasUpdate ? (
                      <button
                        type="button"
                        disabled={updatingIds.has(sk.id)}
                        onClick={() => handleSingleUpdate(sk.id)}
                        className="pressable inline-flex items-center gap-1 rounded-md bg-amber-500 px-2 py-0.5 text-[11px] font-medium text-white hover:bg-amber-600"
                      >
                        <ArrowUpCircle className="h-3 w-3" />
                        {t('update')}
                      </button>
                    ) : (
                      <button
                        type="button"
                        disabled={updatingIds.has(sk.id)}
                        onClick={() => handleSingleUpdate(sk.id)}
                        className="rounded-lg p-1 text-ink-muted hover:bg-surface-subtle hover:text-ink"
                        title={t('update')}
                        aria-label={t('update')}
                      >
                        <RefreshCw
                          className={`h-3.5 w-3.5 ${updatingIds.has(sk.id) ? 'animate-spin' : ''}`}
                        />
                      </button>
                    ))}
                  <button
                    type="button"
                    onClick={() => onOpenSkill(sk.id, 'edit')}
                    className="rounded-lg p-1 text-ink-muted hover:bg-surface-subtle hover:text-ink"
                    title={t('edit')}
                    aria-label={t('edit')}
                  >
                    <Pencil className="h-3.5 w-3.5" />
                  </button>
                  <button
                    type="button"
                    onClick={() =>
                      setDeleteTarget({ id: sk.id, name: sk.name || sk.id })
                    }
                    className="rounded-lg p-1 text-ink-muted hover:bg-rose-50 hover:text-rose-600 dark:hover:bg-rose-950/30"
                    title={t('delete')}
                    aria-label={t('delete')}
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                  </button>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {/* Floating Bottom Batch Action Bar */}
      {selectedIds.size > 0 && (
        <div className="fixed bottom-5 left-1/2 z-30 flex -translate-x-1/2 flex-wrap items-center gap-2 rounded-2xl border border-border-strong bg-surface/95 px-4 py-2.5 shadow-2xl backdrop-blur-md">
          <span className="text-xs font-semibold text-ink">
            {t('multiSelectCount', { n: selectedIds.size })}
          </span>
          <button
            type="button"
            onClick={() => setSelectedIds(new Set(filtered.map((s) => s.id)))}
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

          {/* Batch Create Scene (with AI Prompt + Manual) */}
          <button
            type="button"
            disabled={batchBusy !== null}
            onClick={() => setBatchSceneModalOpen(true)}
            className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-3 py-1.5 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
          >
            <FolderPlus className="h-3.5 w-3.5" />
            {t('batchCreateScene')}
          </button>

          {/* Batch Add to Existing Scene */}
          {allScenes.length > 0 && (
            <Popover.Root
              open={addScenePopoverOpen}
              onOpenChange={setAddScenePopoverOpen}
            >
              <Popover.Trigger
                disabled={batchBusy !== null}
                className="pressable inline-flex items-center gap-1.5 rounded-xl border border-border bg-surface px-3 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink disabled:opacity-50"
              >
                <Layers className="h-3.5 w-3.5" />
                {t('batchAddToScene')}
              </Popover.Trigger>
              <Popover.Portal>
                <Popover.Positioner side="top" sideOffset={8} className="z-50">
                  <Popover.Popup className="base-popup max-h-60 w-56 overflow-y-auto rounded-xl border border-border bg-surface p-1.5 shadow-xl">
                    {allScenes.map((sc) => (
                      <button
                        key={sc.scene_id}
                        type="button"
                        onClick={() => handleBatchAddToScene(sc.scene_id)}
                        className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-xs font-medium text-ink hover:bg-surface-subtle"
                      >
                        <Layers className="h-3.5 w-3.5 text-accent" />
                        <span className="truncate">{sc.scene_id}</span>
                      </button>
                    ))}
                  </Popover.Popup>
                </Popover.Positioner>
              </Popover.Portal>
            </Popover.Root>
          )}

          {/* Batch Update */}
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

          {/* Batch Delete */}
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

      {/* Single Delete Modal */}
      <DeleteSkillModal
        target={deleteTarget}
        onClose={() => setDeleteTarget(null)}
        onDeleted={onMutated}
      />

      {/* Batch Create Scene Modal (AI Prompt + Manual Form with pre-selected skills!) */}
      <CreateSceneModal
        open={batchSceneModalOpen}
        onClose={() => setBatchSceneModalOpen(false)}
        initialSkillIds={selectedArray}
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
                  {t('batchDeleteTitle', { n: selectedArray.length })}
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
              {selectedArray.map((id) => (
                <span
                  key={id}
                  className="rounded-md border border-border bg-surface px-2 py-0.5 font-mono text-[11px] text-ink"
                >
                  {id}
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
    </div>
  );
}
