import { useState } from 'react';
import { Dialog } from '@base-ui/react/dialog';
import { AlertTriangle, Loader2, X } from 'lucide-react';
import { apiRequest, getSyncError, type SyncResultFields } from '../lib/api';
import { useI18n } from '../i18n/translations';
import { useToast } from './ui/ToastProvider';

interface DeleteSkillModalProps {
  target: { id: string; name: string } | null;
  autoSync: boolean;
  onClose: () => void;
  onDeleted: () => Promise<void>;
}

export function DeleteSkillModal({
  target,
  autoSync,
  onClose,
  onDeleted,
}: DeleteSkillModalProps) {
  const { t } = useI18n();
  const { notify } = useToast();
  const [deleting, setDeleting] = useState(false);

  async function handleConfirm() {
    if (!target) return;
    setDeleting(true);
    try {
      const res = await apiRequest<SyncResultFields>(
        `/api/library/${encodeURIComponent(target.id)}?prune_refs=true&auto_sync=${autoSync ? 'true' : 'false'}`,
        { method: 'DELETE' },
      );
      const syncError = getSyncError(res);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('drawerDeletedToast', { name: target.name || target.id }), 'success');
      }
      onClose();
      await onDeleted();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setDeleting(false);
    }
  }

  return (
    <Dialog.Root open={Boolean(target)} onOpenChange={(v) => !v && onClose()}>
      <Dialog.Portal>
        <Dialog.Backdrop className="base-modal-backdrop fixed inset-0 z-50 bg-black/35 backdrop-blur-[2px]" />
        <Dialog.Popup className="base-modal-popup fixed top-1/2 left-1/2 z-50 w-[min(440px,92vw)] -translate-x-1/2 -translate-y-1/2 rounded-2xl border border-border bg-surface p-6 shadow-2xl outline-none">
          <div className="flex items-start justify-between gap-3">
            <div className="flex items-center gap-2.5">
              <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-rose-500/15 text-rose-600 dark:text-rose-400">
                <AlertTriangle className="h-4.5 w-4.5" />
              </span>
              <Dialog.Title className="text-base font-semibold text-ink">
                {t('drawerDeleteConfirmTitle')}
              </Dialog.Title>
            </div>
            <Dialog.Close
              aria-label={t('close')}
              className="rounded-lg p-1 text-ink-muted hover:bg-surface-subtle"
            >
              <X className="h-4 w-4" />
            </Dialog.Close>
          </div>

          <Dialog.Description className="mt-3 text-xs leading-relaxed text-ink-muted">
            {t('drawerDeleteConfirmDesc', {
              name: target?.name || target?.id || '',
            })}
          </Dialog.Description>

          <div className="mt-5 flex justify-end gap-2">
            <button
              type="button"
              disabled={deleting}
              onClick={onClose}
              className="pressable rounded-xl border border-border bg-surface px-3.5 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle"
            >
              {t('cancel')}
            </button>
            <button
              type="button"
              disabled={deleting}
              onClick={handleConfirm}
              className="pressable inline-flex items-center gap-1.5 rounded-xl bg-rose-600 px-4 py-2 text-xs font-medium text-white hover:bg-rose-700 disabled:opacity-50"
            >
              {deleting && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
              {deleting ? t('deleting') : t('delete')}
            </button>
          </div>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
