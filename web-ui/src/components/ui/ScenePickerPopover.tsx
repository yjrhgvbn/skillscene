import { useState } from 'react';
import { Popover } from '@base-ui/react/popover';
import { Check, FolderPlus, Layers, Plus } from 'lucide-react';
import { useI18n } from '../../i18n/translations';
import { slugifyId } from '../../lib/markdown';

interface ScenePickerPopoverProps {
  allScenes: { scene_id: string; description: string }[];
  selectedScenes: string[];
  onSaveScenes: (nextScenes: string[]) => Promise<void>;
  onQuickCreateScene: (sceneId: string) => Promise<void>;
  triggerLabel?: string;
  compact?: boolean;
  iconOnly?: boolean;
  badgeLabel?: string;
  badgeTitle?: string;
}

export function ScenePickerPopover({
  allScenes,
  selectedScenes,
  onSaveScenes,
  onQuickCreateScene,
  triggerLabel,
  compact = false,
  iconOnly = false,
  badgeLabel,
  badgeTitle,
}: ScenePickerPopoverProps) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [newSceneName, setNewSceneName] = useState('');

  const selectedSet = new Set(selectedScenes);

  async function toggleScene(sceneId: string) {
    if (busy) return;
    setBusy(true);
    try {
      const next = new Set(selectedScenes);
      if (next.has(sceneId)) {
        next.delete(sceneId);
      } else {
        next.add(sceneId);
      }
      await onSaveScenes(Array.from(next));
    } finally {
      setBusy(false);
    }
  }

  async function handleQuickCreate(e: React.FormEvent) {
    e.preventDefault();
    const id = slugifyId(newSceneName);
    if (!id || busy) return;
    setBusy(true);
    try {
      await onQuickCreateScene(id);
      const next = Array.from(new Set([...selectedScenes, id]));
      await onSaveScenes(next);
      setNewSceneName('');
    } finally {
      setBusy(false);
    }
  }

  return (
    <Popover.Root open={open} onOpenChange={setOpen}>
      <Popover.Trigger
        onClick={(e) => e.stopPropagation()}
        title={badgeTitle || triggerLabel || t('skillsManageScenes')}
        aria-label={badgeTitle || triggerLabel || t('skillsManageScenes')}
        className={
          badgeLabel
            ? 'pressable inline-flex shrink-0 items-center justify-center rounded-md border border-border bg-surface-subtle/80 px-1.5 py-0.5 font-mono text-[11px] font-medium tabular-nums text-ink-secondary hover:border-accent-border hover:bg-accent-soft hover:text-accent'
            : iconOnly
              ? 'pressable inline-flex h-[22px] w-[22px] shrink-0 items-center justify-center rounded-md border border-border bg-surface text-ink-muted hover:border-border-strong hover:bg-surface-subtle hover:text-ink'
              : `pressable inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-lg border border-border bg-surface text-ink-secondary hover:border-border-strong hover:bg-surface-subtle hover:text-ink ${
                  compact ? 'px-2 py-0.5 text-xs' : 'px-2.5 py-1.5 text-xs font-medium'
                }`
        }
      >
        {badgeLabel ? (
          <span>{badgeLabel}</span>
        ) : iconOnly ? (
          <Plus className="h-3 w-3" />
        ) : (
          <>
            <Plus className="h-3 w-3 text-ink-muted" />
            <span>{triggerLabel || t('skillsAddToScene')}</span>
          </>
        )}
      </Popover.Trigger>
      <Popover.Portal>
        <Popover.Positioner sideOffset={6} align="end" className="z-50">
          <Popover.Popup
            onClick={(e) => e.stopPropagation()}
            className="base-popup w-68 rounded-xl border border-border bg-surface p-2 shadow-xl"
          >
            <div className="flex items-center gap-1.5 px-2 py-1.5 text-xs font-semibold text-ink-muted">
              <Layers className="h-3.5 w-3.5" />
              <span>{t('scenePickerTitle')}</span>
            </div>

            <div className="max-h-64 overflow-y-auto py-1">
              {allScenes.length === 0 ? (
                <div className="px-2 py-3 text-center text-xs text-ink-muted">
                  {t('scenePickerEmpty')}
                </div>
              ) : (
                allScenes.map((sc) => {
                  const active = selectedSet.has(sc.scene_id);
                  return (
                    <button
                      key={sc.scene_id}
                      type="button"
                      disabled={busy}
                      onClick={() => toggleScene(sc.scene_id)}
                      className="flex w-full items-center gap-2.5 rounded-lg px-2 py-1.5 text-left text-xs transition-colors hover:bg-surface-subtle disabled:opacity-60"
                    >
                      <span
                        className={`flex h-4 w-4 shrink-0 items-center justify-center rounded border transition-colors ${
                          active
                            ? 'border-accent bg-accent text-white'
                            : 'border-border-strong bg-surface'
                        }`}
                      >
                        {active && <Check className="h-3 w-3 stroke-[2.5]" />}
                      </span>
                      <div className="min-w-0 flex-1">
                        <div className="truncate font-medium text-ink">
                          {sc.scene_id}
                        </div>
                        {sc.description && (
                          <div className="truncate text-[11px] text-ink-muted">
                            {sc.description}
                          </div>
                        )}
                      </div>
                    </button>
                  );
                })
              )}
            </div>

            <form
              onSubmit={handleQuickCreate}
              className="mt-1.5 flex items-center gap-1.5 border-t border-border pt-2"
            >
              <input
                type="text"
                value={newSceneName}
                onChange={(e) => setNewSceneName(e.target.value)}
                placeholder={t('scenePickerNewPlaceholder')}
                className="min-w-0 flex-1 rounded-lg border border-border bg-surface-subtle px-2 py-1 text-xs text-ink placeholder:text-ink-muted focus:border-accent focus:bg-surface focus:outline-none"
              />
              <button
                type="submit"
                disabled={busy || !slugifyId(newSceneName)}
                className="pressable inline-flex shrink-0 items-center gap-1 rounded-lg bg-accent px-2 py-1 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-40"
                title={t('scenePickerCreateBtn')}
              >
                <FolderPlus className="h-3.5 w-3.5" />
              </button>
            </form>
          </Popover.Popup>
        </Popover.Positioner>
      </Popover.Portal>
    </Popover.Root>
  );
}
