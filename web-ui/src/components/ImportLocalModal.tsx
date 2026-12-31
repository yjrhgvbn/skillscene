import { useState } from 'react';
import { Dialog } from '@base-ui/react/dialog';
import { Tabs } from '@base-ui/react/tabs';
import { Check, FolderOpen, GitBranch, Loader2, Radar, X } from 'lucide-react';
import type {
  BatchAddResponse,
  BatchAdoptResponse,
  InspectedSkill,
  ScannedSkill,
} from '../types/api';
import { apiRequest, triggerAutoSync } from '../lib/api';
import { useI18n } from '../i18n/translations';
import { useToast } from './ui/ToastProvider';

interface ImportLocalModalProps {
  open: boolean;
  onClose: () => void;
  canPickFolder: boolean;
  onMutated: () => Promise<void>;
}

export function ImportLocalModal({
  open,
  onClose,
  canPickFolder,
  onMutated,
}: ImportLocalModalProps) {
  const { t } = useI18n();
  const { notify } = useToast();

  // Scan tab state
  const [scanning, setScanning] = useState(false);
  const [scanned, setScanned] = useState<ScannedSkill[] | null>(null);
  const [selectedAdopt, setSelectedAdopt] = useState<Set<string>>(new Set());
  const [adopting, setAdopting] = useState(false);

  // Folder / Git URL tab state
  const [source, setSource] = useState('');
  const [inspecting, setInspecting] = useState(false);
  const [inspected, setInspected] = useState<InspectedSkill[] | null>(null);
  const [selectedImport, setSelectedImport] = useState<Set<string>>(new Set());
  const [importing, setImporting] = useState(false);

  async function runScan() {
    setScanning(true);
    try {
      const res = await apiRequest<{ discovered: ScannedSkill[] }>('/api/library/scan', {
        method: 'POST',
      });
      const list = (res.data?.discovered ?? []).filter((s) => !s.already_in_store);
      setScanned(list);
      setSelectedAdopt(new Set(list.map((s) => s.canonical_path)));
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setScanning(false);
    }
  }

  function formatBatchErrors(
    items: { label: string; error: string }[],
    maxItems = 2,
  ): string {
    const shown = items
      .slice(0, maxItems)
      .map((item) => `${item.label}: ${item.error}`);
    if (items.length > maxItems) {
      shown.push(`+${items.length - maxItems}`);
    }
    return shown.join(' ; ');
  }

  async function handleAdoptBatch() {
    if (selectedAdopt.size === 0) return;
    setAdopting(true);
    try {
      const res = await apiRequest<BatchAdoptResponse>('/api/library/adopt-batch', {
        method: 'POST',
        body: { targets: Array.from(selectedAdopt), overwrite: false },
      });
      const count = res.data?.adopted?.length ?? 0;
      const failed = res.data?.failed ?? [];
      if (count > 0) {
        const syncError = await triggerAutoSync();
        if (syncError) {
          notify(t('syncAutoFailedToast', { error: syncError }), 'error');
        } else {
          notify(t('importAdoptedToast', { n: count }), 'success');
        }
      }
      if (failed.length > 0) {
        notify(
          t('importAdoptFailedToast', {
            error: formatBatchErrors(
              failed.map((item) => ({ label: item.target, error: item.error })),
            ),
          }),
          'error',
        );
      }
      if (count > 0) {
        await onMutated();
        onClose();
      }
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setAdopting(false);
    }
  }

  async function handlePickFolder() {
    try {
      const res = await apiRequest<{ path?: string | null; cancelled?: boolean }>(
        '/api/system/pick-folder',
        { method: 'POST', body: {} },
      );
      if (res.data?.path) {
        setSource(res.data.path);
        await handleInspect(res.data.path);
      }
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    }
  }

  async function handleInspect(overrideSource?: string) {
    const src = (overrideSource ?? source).trim();
    if (!src) return;
    setInspecting(true);
    try {
      const res = await apiRequest<{ skills: InspectedSkill[] }>(
        '/api/library/inspect-source',
        {
          method: 'POST',
          body: { source: src },
        },
      );
      const list = res.data?.skills ?? [];
      setInspected(list);
      setSelectedImport(
        new Set(list.filter((s) => !s.already_in_store).map((s) => s.rel_path)),
      );
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setInspecting(false);
    }
  }

  async function handleImportBatch() {
    if (!source.trim() || selectedImport.size === 0) return;
    setImporting(true);
    try {
      const res = await apiRequest<BatchAddResponse>('/api/library/add-batch', {
        method: 'POST',
        body: {
          source: source.trim(),
          subpaths: Array.from(selectedImport),
          overwrite: true,
          skip_existing: false,
        },
      });
      const addedCount = res.data?.added?.length ?? 0;
      const skippedCount = res.data?.skipped?.length ?? 0;
      const failed = res.data?.failed ?? [];
      if (addedCount > 0) {
        const syncError = await triggerAutoSync();
        if (syncError) {
          notify(t('syncAutoFailedToast', { error: syncError }), 'error');
        } else {
          notify(t('importImportedToast', { n: addedCount }), 'success');
        }
      } else if (skippedCount > 0 && failed.length === 0) {
        notify(t('importSkippedToast', { n: skippedCount }), 'info');
      }
      if (failed.length > 0) {
        notify(
          t('importFailedToast', {
            error: formatBatchErrors(
              failed.map((item) => ({ label: item.rel_path, error: item.error })),
            ),
          }),
          'error',
        );
      }
      if (addedCount > 0 || (skippedCount > 0 && failed.length === 0)) {
        await onMutated();
        onClose();
      }
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setImporting(false);
    }
  }

  return (
    <Dialog.Root open={open} onOpenChange={(v) => !v && onClose()}>
      <Dialog.Portal>
        <Dialog.Backdrop className="base-modal-backdrop fixed inset-0 z-40 bg-black/35 backdrop-blur-[2px]" />
        <Dialog.Popup className="base-modal-popup fixed top-1/2 left-1/2 z-50 flex max-h-[82vh] w-[min(600px,92vw)] -translate-x-1/2 -translate-y-1/2 flex-col rounded-2xl border border-border bg-surface shadow-2xl outline-none">
          <div className="flex items-start justify-between gap-4 border-b border-border px-6 py-4">
            <div>
              <Dialog.Title className="text-base font-semibold text-ink">
                {t('importTitle')}
              </Dialog.Title>
              <Dialog.Description className="mt-0.5 text-xs text-ink-muted">
                {t('importSubtitle')}
              </Dialog.Description>
            </div>
            <Dialog.Close
              aria-label={t('close')}
              className="rounded-lg p-1.5 text-ink-muted hover:bg-surface-subtle hover:text-ink"
            >
              <X className="h-4 w-4" />
            </Dialog.Close>
          </div>

          <Tabs.Root defaultValue="source" className="flex min-h-0 flex-1 flex-col">
            <Tabs.List className="flex items-center gap-1 border-b border-border px-6 pt-1">
              <Tabs.Tab
                value="source"
                className="inline-flex items-center gap-1.5 border-b-2 border-transparent px-3 py-2 text-xs font-medium text-ink-muted hover:text-ink data-[selected]:border-accent data-[selected]:text-accent"
              >
                <GitBranch className="h-3.5 w-3.5" />
                {t('importTabSource')}
              </Tabs.Tab>
              <Tabs.Tab
                value="scan"
                className="inline-flex items-center gap-1.5 border-b-2 border-transparent px-3 py-2 text-xs font-medium text-ink-muted hover:text-ink data-[selected]:border-accent data-[selected]:text-accent"
              >
                <Radar className="h-3.5 w-3.5" />
                {t('importTabScan')}
              </Tabs.Tab>
            </Tabs.List>

            {/* FOLDER / GIT URL TAB */}
            <Tabs.Panel value="source" className="flex min-h-0 flex-1 flex-col p-6">
              <label className="mb-1.5 block text-xs font-medium text-ink-secondary">
                {t('importSourceLabel')}
              </label>
              <div className="flex gap-2">
                <input
                  type="text"
                  value={source}
                  onChange={(e) => setSource(e.target.value)}
                  onKeyDown={(e) => e.key === 'Enter' && handleInspect()}
                  placeholder={t('importSourcePlaceholder')}
                  className="min-w-0 flex-1 rounded-xl border border-border bg-surface px-3 py-2 text-xs text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
                />
                {canPickFolder && (
                  <button
                    type="button"
                    onClick={handlePickFolder}
                    className="pressable inline-flex shrink-0 items-center gap-1.5 rounded-xl border border-border bg-surface px-3 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle"
                  >
                    <FolderOpen className="h-3.5 w-3.5" />
                    {t('importPickFolder')}
                  </button>
                )}
                <button
                  type="button"
                  disabled={inspecting || !source.trim()}
                  onClick={() => handleInspect()}
                  className="pressable inline-flex shrink-0 items-center gap-1.5 rounded-xl bg-accent px-3.5 py-2 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
                >
                  {inspecting && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                  {inspecting ? t('importInspecting') : t('importInspectBtn')}
                </button>
              </div>

              {inspected && (
                <div className="mt-4 flex min-h-0 flex-1 flex-col">
                  <div className="max-h-64 divide-y divide-border overflow-y-auto rounded-xl border border-border">
                    {inspected.map((item) => {
                      const checked = selectedImport.has(item.rel_path);
                      return (
                        <button
                          key={item.rel_path}
                          type="button"
                          onClick={() =>
                            setSelectedImport((prev) => {
                              const next = new Set(prev);
                              if (next.has(item.rel_path)) next.delete(item.rel_path);
                              else next.add(item.rel_path);
                              return next;
                            })
                          }
                          className="flex w-full items-start gap-3 px-3.5 py-2.5 text-left hover:bg-surface-subtle/70"
                        >
                          <span
                            className={`mt-0.5 flex h-4 w-4 shrink-0 items-center justify-center rounded border ${
                              checked
                                ? 'border-accent bg-accent text-white'
                                : 'border-border-strong bg-surface'
                            }`}
                          >
                            {checked && <Check className="h-3 w-3 stroke-[2.5]" />}
                          </span>
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-2">
                              <span className="truncate text-xs font-semibold text-ink">
                                {item.name || item.suggested_id}
                              </span>
                              {item.already_in_store && (
                                <span className="rounded bg-surface-subtle px-1.5 py-0.5 text-[10px] text-ink-muted">
                                  {t('importAlreadyInStore')}
                                </span>
                              )}
                            </div>
                            {item.description && (
                              <p className="mt-0.5 line-clamp-1 text-[11px] text-ink-muted">
                                {item.description}
                              </p>
                            )}
                          </div>
                        </button>
                      );
                    })}
                  </div>

                  <div className="mt-4 flex justify-end gap-2">
                    <button
                      type="button"
                      onClick={onClose}
                      className="rounded-xl border border-border px-3.5 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle"
                    >
                      {t('cancel')}
                    </button>
                    <button
                      type="button"
                      disabled={importing || selectedImport.size === 0}
                      onClick={handleImportBatch}
                      className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-4 py-2 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
                    >
                      {importing && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                      {t('importImportSelected', { n: selectedImport.size })}
                    </button>
                  </div>
                </div>
              )}
            </Tabs.Panel>

            {/* SCAN LOCAL AI TOOLS TAB */}
            <Tabs.Panel value="scan" className="flex min-h-0 flex-1 flex-col p-6">
              {scanned === null ? (
                <div className="flex flex-col items-center justify-center py-8 text-center">
                  <Radar className="mb-3 h-9 w-9 text-accent opacity-80" />
                  <p className="mb-4 max-w-sm text-xs text-ink-muted">
                    {t('importSubtitle')}
                  </p>
                  <button
                    type="button"
                    disabled={scanning}
                    onClick={runScan}
                    className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-4 py-2 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-60"
                  >
                    {scanning && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                    {scanning ? t('importScanning') : t('importScanBtn')}
                  </button>
                </div>
              ) : scanned.length === 0 ? (
                <div className="py-10 text-center text-xs text-ink-muted">
                  {t('importScanEmpty')}
                </div>
              ) : (
                <>
                  <div className="max-h-64 divide-y divide-border overflow-y-auto rounded-xl border border-border">
                    {scanned.map((item) => {
                      const checked = selectedAdopt.has(item.canonical_path);
                      return (
                        <button
                          key={item.canonical_path}
                          type="button"
                          onClick={() =>
                            setSelectedAdopt((prev) => {
                              const next = new Set(prev);
                              if (next.has(item.canonical_path))
                                next.delete(item.canonical_path);
                              else next.add(item.canonical_path);
                              return next;
                            })
                          }
                          className="flex w-full items-start gap-3 px-3.5 py-2.5 text-left hover:bg-surface-subtle/70"
                        >
                          <span
                            className={`mt-0.5 flex h-4 w-4 shrink-0 items-center justify-center rounded border ${
                              checked
                                ? 'border-accent bg-accent text-white'
                                : 'border-border-strong bg-surface'
                            }`}
                          >
                            {checked && <Check className="h-3 w-3 stroke-[2.5]" />}
                          </span>
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-2">
                              <span className="truncate text-xs font-semibold text-ink">
                                {item.name || item.suggested_id}
                              </span>
                              <span className="truncate text-[10px] text-ink-muted">
                                {item.found_in_tools.join(', ')}
                              </span>
                            </div>
                            <p className="mt-0.5 line-clamp-1 text-[11px] text-ink-muted">
                              {item.description || item.canonical_path}
                            </p>
                          </div>
                        </button>
                      );
                    })}
                  </div>
                  <div className="mt-4 flex justify-end gap-2">
                    <button
                      type="button"
                      onClick={onClose}
                      className="rounded-xl border border-border px-3.5 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle"
                    >
                      {t('cancel')}
                    </button>
                    <button
                      type="button"
                      disabled={adopting || selectedAdopt.size === 0}
                      onClick={handleAdoptBatch}
                      className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-4 py-2 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
                    >
                      {adopting && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                      {t('importAdoptSelected', { n: selectedAdopt.size })}
                    </button>
                  </div>
                </>
              )}
            </Tabs.Panel>
          </Tabs.Root>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
