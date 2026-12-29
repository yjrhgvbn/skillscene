import { useEffect, useState } from 'react';
import { Dialog } from '@base-ui/react/dialog';
import { AlertTriangle, Loader2, X } from 'lucide-react';
import type { SceneDeleteInfo } from '../types/api';
import { apiRequest, getSyncError, type SyncResultFields } from '../lib/api';
import { useI18n } from '../i18n/translations';
import { useToast } from './ui/ToastProvider';

interface DeleteSceneModalProps {
  sceneId: string | null;
  autoSync: boolean;
  onClose: () => void;
  onDeleted: (deletedSceneId: string) => Promise<void>;
}

export function DeleteSceneModal({
  sceneId,
  autoSync,
  onClose,
  onDeleted,
}: DeleteSceneModalProps) {
  const { t } = useI18n();
  const { notify } = useToast();

  const [deleteInfo, setDeleteInfo] = useState<SceneDeleteInfo | null>(null);
  const [loading, setLoading] = useState(false);
  const [deleting, setDeleting] = useState(false);

  useEffect(() => {
    if (!sceneId) {
      setDeleteInfo(null);
      return;
    }
    let cancelled = false;
    setLoading(true);
    apiRequest<SceneDeleteInfo>(
      `/api/scenes/${encodeURIComponent(sceneId)}/delete-info?scope=global`,
    )
      .then((res) => {
        if (!cancelled) setDeleteInfo(res.data ?? null);
      })
      .catch((err: unknown) => {
        if (!cancelled) {
          notify(err instanceof Error ? err.message : String(err), 'error');
        }
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [sceneId, notify]);

  async function executeDelete(deleteExclusive: boolean) {
    if (!sceneId) return;
    setDeleting(true);
    const exclusiveCount = deleteInfo?.exclusive_skills.length ?? 0;
    try {
      const res = await apiRequest<SyncResultFields>(
        `/api/scenes/${encodeURIComponent(sceneId)}?scope=global&delete_exclusive_skills=${deleteExclusive ? 'true' : 'false'}&auto_sync=${autoSync ? 'true' : 'false'}`,
        { method: 'DELETE' },
      );
      const syncError = getSyncError(res);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(
          deleteExclusive && exclusiveCount > 0
            ? t('scenesDeletedWithSkillsToast', { scene: sceneId, n: exclusiveCount })
            : t('scenesDeletedToast', { scene: sceneId }),
          'success',
        );
      }
      const id = sceneId;
      onClose();
      await onDeleted(id);
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setDeleting(false);
    }
  }

  return (
    <Dialog.Root open={Boolean(sceneId)} onOpenChange={(v) => !v && onClose()}>
      <Dialog.Portal>
        <Dialog.Backdrop className="base-modal-backdrop fixed inset-0 z-50 bg-black/35 backdrop-blur-[2px]" />
        <Dialog.Popup className="base-modal-popup fixed top-1/2 left-1/2 z-50 w-[min(520px,92vw)] -translate-x-1/2 -translate-y-1/2 rounded-2xl border border-border bg-surface p-6 shadow-2xl outline-none">
          <div className="flex items-start justify-between gap-3">
            <div className="flex items-center gap-2.5">
              <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-rose-500/15 text-rose-600 dark:text-rose-400">
                <AlertTriangle className="h-4.5 w-4.5" />
              </span>
              <Dialog.Title className="text-base font-semibold text-ink">
                {t('scenesDeleteDialogTitle', { scene: sceneId || '' })}
              </Dialog.Title>
            </div>
            <Dialog.Close
              aria-label={t('close')}
              className="rounded-lg p-1 text-ink-muted hover:bg-surface-subtle"
            >
              <X className="h-4 w-4" />
            </Dialog.Close>
          </div>

          <div className="mt-4 space-y-3.5 text-xs">
            {loading ? (
              <div className="flex items-center justify-center py-6 text-ink-muted">
                <Loader2 className="mr-2 h-4 w-4 animate-spin" />
                {t('loading')}
              </div>
            ) : deleteInfo ? (
              <>
                {deleteInfo.exclusive_skills.length > 0 ? (
                  <div className="rounded-xl border border-rose-200/80 bg-rose-50/60 p-3.5 dark:border-rose-900/50 dark:bg-rose-950/25">
                    <p className="leading-relaxed text-rose-800 dark:text-rose-300">
                      {t('scenesDeleteExclusiveHint', {
                        n: deleteInfo.exclusive_skills.length,
                      })}
                    </p>
                    <div className="mt-2.5 flex flex-wrap gap-1.5">
                      {deleteInfo.exclusive_skills.map((id) => (
                        <span
                          key={id}
                          className="rounded-md bg-white/80 px-2 py-0.5 font-mono text-[11px] font-medium text-rose-700 dark:bg-rose-950/60 dark:text-rose-200"
                        >
                          {id}
                        </span>
                      ))}
                    </div>
                  </div>
                ) : (
                  <p className="text-ink-muted">{t('scenesDeleteNoExclusive')}</p>
                )}

                {deleteInfo.shared_skills.length > 0 && (
                  <div className="rounded-xl border border-border bg-surface-subtle/60 p-3.5">
                    <p className="text-ink-secondary">
                      {t('scenesDeleteSharedHint', {
                        n: deleteInfo.shared_skills.length,
                      })}
                    </p>
                    <div className="mt-2 flex flex-wrap gap-1.5">
                      {deleteInfo.shared_skills.map((id) => (
                        <span
                          key={id}
                          className="rounded-md border border-border bg-surface px-2 py-0.5 font-mono text-[11px] text-ink-secondary"
                        >
                          {id}
                        </span>
                      ))}
                    </div>
                  </div>
                )}
              </>
            ) : null}
          </div>

          <div className="mt-6 flex flex-wrap items-center justify-end gap-2">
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
              onClick={() => executeDelete(false)}
              className="pressable rounded-xl border border-border bg-surface px-4 py-2 text-xs font-medium text-ink hover:bg-surface-subtle disabled:opacity-50"
            >
              {t('scenesDeleteOnlyBtn')}
            </button>
            {deleteInfo && deleteInfo.exclusive_skills.length > 0 && (
              <button
                type="button"
                disabled={deleting}
                onClick={() => executeDelete(true)}
                className="pressable inline-flex items-center justify-center gap-1.5 rounded-xl bg-rose-600 px-4 py-2 text-xs font-medium text-white hover:bg-rose-700 disabled:opacity-50"
              >
                {deleting && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                {t('scenesDeleteWithSkillsBtn', {
                  n: deleteInfo.exclusive_skills.length,
                })}
              </button>
            )}
          </div>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
