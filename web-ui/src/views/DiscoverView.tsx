import { useCallback, useEffect, useState } from 'react';
import { Dialog } from '@base-ui/react/dialog';
import { Menu } from '@base-ui/react/menu';
import {
  BadgeCheck,
  Check,
  ChevronDown,
  Download,
  Eye,
  FolderInput,
  Layers,
  Loader2,
  RefreshCw,
  Search,
  Sparkles,
  X,
} from 'lucide-react';
import type {
  Layer1Scene,
  RemoteSkillItem,
  RemoteSkillPreview,
  RemoteSkillsPage,
} from '../types/api';
import { apiRequest, getSyncError, type SyncResultFields } from '../lib/api';
import { formatInstalls } from '../lib/markdown';
import { useI18n, type TranslationKey } from '../i18n/translations';
import { useToast } from '../components/ui/ToastProvider';
import { MarkdownView } from '../components/ui/MarkdownView';

interface DiscoverViewProps {
  allScenes: Layer1Scene[];
  autoSync: boolean;
  onMutated: () => Promise<void>;
  onOpenImport: () => void;
}

const TOPICS: { query: string; labelKey: TranslationKey }[] = [
  { query: '', labelKey: 'discoverTopicPopular' },
  { query: 'frontend', labelKey: 'discoverTopicFrontend' },
  { query: 'react', labelKey: 'discoverTopicReact' },
  { query: 'rust', labelKey: 'discoverTopicRust' },
  { query: 'python', labelKey: 'discoverTopicPython' },
  { query: 'design', labelKey: 'discoverTopicDesign' },
  { query: 'tailwind', labelKey: 'discoverTopicTailwind' },
  { query: 'testing', labelKey: 'discoverTopicTesting' },
  { query: 'git', labelKey: 'discoverTopicGit' },
  { query: 'devops', labelKey: 'discoverTopicDevops' },
  { query: 'mcp', labelKey: 'discoverTopicMcp' },
];

export function DiscoverView({
  allScenes,
  autoSync,
  onMutated,
  onOpenImport,
}: DiscoverViewProps) {
  const { t } = useI18n();
  const { notify } = useToast();

  const [searchInput, setSearchInput] = useState('');
  const [activeQuery, setActiveQuery] = useState('');
  const [items, setItems] = useState<RemoteSkillItem[]>([]);
  const [page, setPage] = useState(0);
  const [hasMore, setHasMore] = useState(false);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [installingKeys, setInstallingKeys] = useState<Set<string>>(new Set());

  // Preview drawer state
  const [previewTarget, setPreviewTarget] = useState<RemoteSkillItem | null>(null);
  const [previewData, setPreviewData] = useState<RemoteSkillPreview | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewFailed, setPreviewFailed] = useState(false);

  // Install-into-scene modal
  const [sceneInstallTarget, setSceneInstallTarget] = useState<RemoteSkillItem | null>(null);
  const [chosenScenes, setChosenScenes] = useState<string[]>([]);

  const fetchSkills = useCallback(
    async (q: string, pageNum: number, append: boolean) => {
      if (append) setLoadingMore(true);
      else {
        setLoading(true);
        setErrorMsg(null);
      }

      try {
        const endpoint = q.trim()
          ? `/api/discover/search?q=${encodeURIComponent(q.trim())}&limit=36`
          : `/api/discover/popular?page=${pageNum}`;
        const res = await apiRequest<RemoteSkillsPage>(endpoint);
        const pageData = res.data;
        if (pageData) {
          setItems((prev) => (append ? [...prev, ...pageData.skills] : pageData.skills));
          setHasMore(!q.trim() && pageData.has_more);
          setPage(pageNum);
        }
      } catch (err) {
        setErrorMsg(err instanceof Error ? err.message : t('discoverNetworkError'));
      } finally {
        setLoading(false);
        setLoadingMore(false);
      }
    },
    [t],
  );

  // Debounce search input
  useEffect(() => {
    const timer = window.setTimeout(() => {
      setActiveQuery(searchInput);
    }, 280);
    return () => window.clearTimeout(timer);
  }, [searchInput]);

  useEffect(() => {
    fetchSkills(activeQuery, 0, false);
  }, [activeQuery, fetchSkills]);

  async function handlePreview(item: RemoteSkillItem) {
    setPreviewTarget(item);
    setPreviewData(null);
    setPreviewFailed(false);
    setPreviewLoading(true);
    try {
      const res = await apiRequest<RemoteSkillPreview>(
        `/api/discover/preview?source=${encodeURIComponent(item.source)}&skill_id=${encodeURIComponent(item.skill_id)}`,
      );
      setPreviewData(res.data ?? null);
    } catch {
      setPreviewFailed(true);
    } finally {
      setPreviewLoading(false);
    }
  }

  async function handleInstall(
    item: RemoteSkillItem,
    opts: { enableDirect: boolean; scenes: string[] },
  ) {
    const key = `${item.source}::${item.skill_id}`;
    setInstallingKeys((prev) => new Set(prev).add(key));
    try {
      const res = await apiRequest<SyncResultFields>('/api/discover/install', {
        method: 'POST',
        body: {
          source: item.source,
          skill_id: item.skill_id,
          overwrite: true,
          enable_direct: opts.enableDirect,
          scenes: opts.scenes,
          auto_sync: autoSync,
        },
      });
      setItems((prev) =>
        prev.map((x) =>
          x.source === item.source && x.skill_id === item.skill_id
            ? { ...x, installed: true }
            : x,
        ),
      );
      const syncError = getSyncError(res);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('discoverInstalledToast', { name: item.name || item.skill_id }), 'success');
      }
      await onMutated();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setInstallingKeys((prev) => {
        const s = new Set(prev);
        s.delete(key);
        return s;
      });
    }
  }

  return (
    <div className="mx-auto w-full max-w-[1680px] space-y-5 pb-12">
      {/* Header */}
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div>
          <h1 className="text-2xl font-semibold tracking-tight text-ink">
            {t('discoverTitle')}
          </h1>
          <p className="mt-1 text-sm text-ink-muted">{t('discoverSubtitle')}</p>
        </div>

        <button
          type="button"
          onClick={onOpenImport}
          className="pressable inline-flex items-center gap-1.5 rounded-xl border border-border bg-surface px-3.5 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink"
        >
          <FolderInput className="h-3.5 w-3.5" />
          <span>{t('discoverImportSecondary')}</span>
        </button>
      </div>

      {/* Hero Search Bar */}
      <div className="space-y-3">
        <div className="relative">
          <Search className="pointer-events-none absolute top-1/2 left-4 h-4.5 w-4.5 -translate-y-1/2 text-ink-muted" />
          <input
            type="text"
            value={searchInput}
            onChange={(e) => setSearchInput(e.target.value)}
            placeholder={t('discoverSearchPlaceholder')}
            className="w-full rounded-2xl border border-border bg-surface py-3 pr-10 pl-11 text-sm text-ink shadow-xs placeholder:text-ink-muted focus:border-accent focus:outline-none"
          />
          {searchInput && (
            <button
              type="button"
              onClick={() => {
                setSearchInput('');
                setActiveQuery('');
              }}
              className="absolute top-1/2 right-3.5 -translate-y-1/2 rounded-lg p-1 text-ink-muted hover:bg-surface-subtle hover:text-ink"
              aria-label={t('clear')}
            >
              <X className="h-4 w-4" />
            </button>
          )}
        </div>

        {/* Topic Quick Pills */}
        <div className="flex flex-wrap items-center gap-1.5">
          {TOPICS.map((topic) => {
            const active =
              activeQuery.trim().toLowerCase() === topic.query.toLowerCase();
            return (
              <button
                key={topic.query || 'popular'}
                type="button"
                onClick={() => {
                  setSearchInput(topic.query);
                  setActiveQuery(topic.query);
                }}
                className={`pressable rounded-full border px-3 py-1 text-xs font-medium transition-colors ${
                  active
                    ? 'border-accent bg-accent text-white'
                    : 'border-border bg-surface text-ink-secondary hover:border-border-strong hover:bg-surface-subtle hover:text-ink'
                }`}
              >
                {t(topic.labelKey)}
              </button>
            );
          })}
        </div>
      </div>

      {/* Results Area */}
      {loading ? (
        <div className="grid grid-cols-[repeat(auto-fill,minmax(285px,1fr))] gap-3.5">
          {Array.from({ length: 9 }).map((_, idx) => (
            <div
              key={idx}
              className="h-32 animate-pulse rounded-2xl border border-border bg-surface p-4"
            >
              <div className="h-4 w-2/3 rounded bg-surface-subtle" />
              <div className="mt-2 h-3 w-1/2 rounded bg-surface-subtle" />
              <div className="mt-8 h-7 w-full rounded-lg bg-surface-subtle" />
            </div>
          ))}
        </div>
      ) : errorMsg ? (
        <div className="flex flex-col items-center justify-center rounded-2xl border border-border bg-surface px-6 py-12 text-center">
          <p className="text-sm font-medium text-ink">{t('discoverNetworkError')}</p>
          <p className="mt-1 text-xs text-ink-muted">{errorMsg}</p>
          <button
            type="button"
            onClick={() => fetchSkills(activeQuery, 0, false)}
            className="pressable mt-4 inline-flex items-center gap-1.5 rounded-xl bg-accent px-4 py-2 text-xs font-medium text-white hover:bg-accent-hover"
          >
            <RefreshCw className="h-3.5 w-3.5" />
            {t('refresh')}
          </button>
        </div>
      ) : items.length === 0 ? (
        <div className="rounded-2xl border border-border bg-surface py-14 text-center text-sm text-ink-muted">
          {t('discoverEmpty')}
        </div>
      ) : (
        <>
          <div className="grid grid-cols-[repeat(auto-fill,minmax(285px,1fr))] gap-3.5">
            {items.map((item) => {
              const key = `${item.source}::${item.skill_id}`;
              const isBusy = installingKeys.has(key);

              return (
                <div
                  key={key}
                  className="flex flex-col rounded-2xl border border-border bg-surface p-4 transition-colors hover:border-border-strong"
                >
                  <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span className="truncate text-sm font-semibold text-ink">
                          {item.name || item.skill_id}
                        </span>
                        {item.is_official && (
                          <span title={t('discoverOfficial')}>
                            <BadgeCheck className="h-4 w-4 shrink-0 text-accent" />
                          </span>
                        )}
                      </div>
                      <div className="mt-0.5 truncate font-mono text-[11px] text-ink-muted">
                        {item.source}
                      </div>
                    </div>

                    <span className="shrink-0 rounded-full bg-surface-subtle px-2 py-0.5 font-mono text-[11px] font-medium text-ink-muted tabular-nums">
                      {formatInstalls(item.installs)}
                    </span>
                  </div>

                  {/* Card Footer: Uniform 32px Baseline (Preview + Clean Unified Split Button) */}
                  <div className="mt-4 flex items-center gap-2 border-t border-border pt-3">
                    <button
                      type="button"
                      onClick={() => handlePreview(item)}
                      className="pressable inline-flex h-8 items-center gap-1.5 rounded-xl border border-border bg-surface px-3 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink"
                    >
                      <Eye className="h-3.5 w-3.5" />
                      <span>{t('preview')}</span>
                    </button>

                    <div
                      className={`ml-auto inline-flex h-8 items-stretch overflow-hidden rounded-xl transition-colors ${
                        item.installed
                          ? 'border border-emerald-300/80 bg-emerald-50 text-emerald-700 dark:border-emerald-800/70 dark:bg-emerald-950/35 dark:text-emerald-300'
                          : 'bg-accent text-white shadow-xs'
                      }`}
                    >
                      <button
                        type="button"
                        disabled={isBusy}
                        onClick={() =>
                          handleInstall(item, { enableDirect: true, scenes: [] })
                        }
                        className={`inline-flex items-center gap-1.5 px-3 text-xs font-medium transition-colors disabled:opacity-60 ${
                          item.installed
                            ? 'hover:bg-emerald-100/80 dark:hover:bg-emerald-900/40'
                            : 'hover:bg-accent-hover'
                        }`}
                      >
                        {isBusy ? (
                          <Loader2 className="h-3.5 w-3.5 animate-spin" />
                        ) : item.installed ? (
                          <Check className="h-3.5 w-3.5" />
                        ) : (
                          <Download className="h-3.5 w-3.5" />
                        )}
                        <span>
                          {isBusy
                            ? t('installing')
                            : item.installed
                              ? t('installed')
                              : t('discoverInstallDirect')}
                        </span>
                      </button>

                      {/* Base UI Menu for alternative install placements */}
                      <Menu.Root>
                        <Menu.Trigger
                          disabled={isBusy}
                          aria-label={t('discoverInstallMenu')}
                          className={`inline-flex w-7 items-center justify-center border-l transition-colors disabled:opacity-60 ${
                            item.installed
                              ? 'border-emerald-300/70 hover:bg-emerald-100/80 dark:border-emerald-800/60 dark:hover:bg-emerald-900/40'
                              : 'border-white/20 hover:bg-accent-hover'
                          }`}
                        >
                          <ChevronDown className="h-3.5 w-3.5" />
                        </Menu.Trigger>
                        <Menu.Portal>
                          <Menu.Positioner sideOffset={6} align="end" className="z-50">
                            <Menu.Popup className="base-popup min-w-[200px] rounded-xl border border-border bg-surface p-1.5 text-xs shadow-xl">
                              <Menu.Item
                                onClick={() => {
                                  setSceneInstallTarget(item);
                                  setChosenScenes(
                                    allScenes[0] ? [allScenes[0].scene_id] : [],
                                  );
                                }}
                                className="flex cursor-pointer items-center gap-2 rounded-lg px-2.5 py-2 text-ink-secondary outline-none hover:bg-surface-subtle hover:text-ink data-[highlighted]:bg-surface-subtle data-[highlighted]:text-ink"
                              >
                                <Layers className="h-3.5 w-3.5 text-accent" />
                                {t('discoverInstallToScene')}
                              </Menu.Item>
                              <Menu.Item
                                onClick={() =>
                                  handleInstall(item, {
                                    enableDirect: false,
                                    scenes: [],
                                  })
                                }
                                className="flex cursor-pointer items-center gap-2 rounded-lg px-2.5 py-2 text-ink-secondary outline-none hover:bg-surface-subtle hover:text-ink data-[highlighted]:bg-surface-subtle data-[highlighted]:text-ink"
                              >
                                <Sparkles className="h-3.5 w-3.5 text-ink-muted" />
                                {t('discoverInstallLibraryOnly')}
                              </Menu.Item>
                            </Menu.Popup>
                          </Menu.Positioner>
                        </Menu.Portal>
                      </Menu.Root>
                    </div>
                  </div>
                </div>
              );
            })}
          </div>

          {hasMore && (
            <div className="flex justify-center pt-2">
              <button
                type="button"
                disabled={loadingMore}
                onClick={() => fetchSkills(activeQuery, page + 1, true)}
                className="pressable inline-flex items-center gap-2 rounded-xl border border-border bg-surface px-5 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink disabled:opacity-60"
              >
                {loadingMore && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                {t('discoverLoadMore')}
              </button>
            </div>
          )}
        </>
      )}

      {/* Live Markdown Preview Drawer */}
      <Dialog.Root
        open={Boolean(previewTarget)}
        onOpenChange={(open) => !open && setPreviewTarget(null)}
      >
        <Dialog.Portal>
          <Dialog.Backdrop className="base-modal-backdrop fixed inset-0 z-40 bg-black/30 backdrop-blur-[2px]" />
          <Dialog.Popup className="base-drawer-popup fixed inset-y-0 right-0 z-50 flex w-full max-w-[640px] flex-col border-l border-border bg-surface shadow-2xl outline-none">
            {previewTarget && (
              <>
                <div className="flex items-start justify-between gap-3 border-b border-border px-6 py-4">
                  <div className="min-w-0 flex-1">
                    <Dialog.Title className="truncate text-lg font-semibold text-ink">
                      {previewTarget.name || previewTarget.skill_id}
                    </Dialog.Title>
                    <Dialog.Description className="mt-0.5 font-mono text-xs text-ink-muted">
                      {t('discoverPreviewSource')}: {previewTarget.source} ·{' '}
                      {t('discoverInstalls', {
                        n: formatInstalls(previewTarget.installs),
                      })}
                    </Dialog.Description>
                  </div>
                  <div className="flex items-center gap-2">
                    <button
                      type="button"
                      disabled={installingKeys.has(
                        `${previewTarget.source}::${previewTarget.skill_id}`,
                      )}
                      onClick={() =>
                        handleInstall(previewTarget, {
                          enableDirect: true,
                          scenes: [],
                        })
                      }
                      className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-3.5 py-1.5 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-60"
                    >
                      <Download className="h-3.5 w-3.5" />
                      {previewTarget.installed
                        ? t('discoverReinstall')
                        : t('discoverInstallDirect')}
                    </button>
                    <Dialog.Close
                      aria-label={t('close')}
                      className="rounded-lg p-1.5 text-ink-muted hover:bg-surface-subtle hover:text-ink"
                    >
                      <X className="h-4.5 w-4.5" />
                    </Dialog.Close>
                  </div>
                </div>

                <div className="min-h-0 flex-1 overflow-y-auto px-6 py-5">
                  {previewLoading ? (
                    <div className="flex items-center justify-center gap-2 py-16 text-xs text-ink-muted">
                      <Loader2 className="h-4 w-4 animate-spin" />
                      <span>{t('discoverPreviewLoading')}</span>
                    </div>
                  ) : previewData ? (
                    <MarkdownView rawMarkdown={previewData.raw_skill_md} />
                  ) : previewFailed ? (
                    <div className="flex flex-col items-center justify-center rounded-2xl border border-border bg-surface-subtle/40 px-6 py-12 text-center">
                      <div className="text-sm font-semibold text-ink">
                        {t('discoverPreviewFallbackTitle')}
                      </div>
                      <p className="mt-1.5 max-w-sm text-xs leading-relaxed text-ink-muted">
                        {t('discoverPreviewFallbackDesc')}
                      </p>
                      <div className="mt-5 flex flex-wrap items-center justify-center gap-2.5">
                        <button
                          type="button"
                          onClick={() => handlePreview(previewTarget)}
                          className="pressable inline-flex items-center gap-1.5 rounded-xl border border-border bg-surface px-3.5 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle"
                        >
                          <RefreshCw className="h-3.5 w-3.5" />
                          {t('refresh')}
                        </button>
                        <a
                          href={`https://github.com/${previewTarget.source}`}
                          target="_blank"
                          rel="noreferrer"
                          className="pressable inline-flex items-center gap-1.5 rounded-xl border border-border bg-surface px-3.5 py-2 text-xs font-medium text-accent hover:bg-accent-soft"
                        >
                          {t('discoverOpenGitHub')}
                        </a>
                      </div>
                    </div>
                  ) : null}
                </div>
              </>
            )}
          </Dialog.Popup>
        </Dialog.Portal>
      </Dialog.Root>

      {/* Install Into Scene Modal */}
      <Dialog.Root
        open={Boolean(sceneInstallTarget)}
        onOpenChange={(open) => !open && setSceneInstallTarget(null)}
      >
        <Dialog.Portal>
          <Dialog.Backdrop className="base-modal-backdrop fixed inset-0 z-40 bg-black/35 backdrop-blur-[2px]" />
          <Dialog.Popup className="base-modal-popup fixed top-1/2 left-1/2 z-50 w-[min(440px,92vw)] -translate-x-1/2 -translate-y-1/2 rounded-2xl border border-border bg-surface p-6 shadow-2xl outline-none">
            <Dialog.Title className="text-base font-semibold text-ink">
              {t('discoverChooseSceneTitle')}
            </Dialog.Title>
            <Dialog.Description className="mt-1 text-xs text-ink-muted">
              {sceneInstallTarget?.name || sceneInstallTarget?.skill_id}
            </Dialog.Description>

            <div className="mt-4 max-h-56 space-y-1.5 overflow-y-auto">
              {allScenes.length === 0 ? (
                <p className="py-4 text-center text-xs text-ink-muted">
                  {t('scenePickerEmpty')}
                </p>
              ) : (
                allScenes.map((sc) => {
                  const checked = chosenScenes.includes(sc.scene_id);
                  return (
                    <button
                      key={sc.scene_id}
                      type="button"
                      onClick={() =>
                        setChosenScenes((prev) =>
                          checked
                            ? prev.filter((id) => id !== sc.scene_id)
                            : [...prev, sc.scene_id],
                        )
                      }
                      className="flex w-full items-center gap-2.5 rounded-xl border border-border px-3 py-2 text-left text-xs hover:bg-surface-subtle"
                    >
                      <span
                        className={`flex h-4 w-4 shrink-0 items-center justify-center rounded border ${
                          checked
                            ? 'border-accent bg-accent text-white'
                            : 'border-border-strong bg-surface'
                        }`}
                      >
                        {checked && <Check className="h-3 w-3 stroke-[2.5]" />}
                      </span>
                      <div className="min-w-0 flex-1">
                        <div className="font-medium text-ink">{sc.scene_id}</div>
                        <div className="truncate text-[11px] text-ink-muted">
                          {sc.description}
                        </div>
                      </div>
                    </button>
                  );
                })
              )}
            </div>

            <div className="mt-5 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setSceneInstallTarget(null)}
                className="rounded-xl border border-border px-3.5 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle"
              >
                {t('cancel')}
              </button>
              <button
                type="button"
                disabled={chosenScenes.length === 0 || !sceneInstallTarget}
                onClick={async () => {
                  if (!sceneInstallTarget) return;
                  const target = sceneInstallTarget;
                  const scenes = [...chosenScenes];
                  setSceneInstallTarget(null);
                  await handleInstall(target, { enableDirect: false, scenes });
                }}
                className="pressable rounded-xl bg-accent px-4 py-2 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
              >
                {t('install')}
              </button>
            </div>
          </Dialog.Popup>
        </Dialog.Portal>
      </Dialog.Root>
    </div>
  );
}
