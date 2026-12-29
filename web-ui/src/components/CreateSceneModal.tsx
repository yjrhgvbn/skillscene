import { useEffect, useState } from 'react';
import { Dialog } from '@base-ui/react/dialog';
import { Check, Copy, Loader2, Sparkles, X } from 'lucide-react';
import { apiRequest, triggerAutoSync } from '../lib/api';
import { slugifyId } from '../lib/markdown';
import { useI18n } from '../i18n/translations';
import { useToast } from './ui/ToastProvider';

interface CreateSceneModalProps {
  open: boolean;
  onClose: () => void;
  initialSkillIds?: string[];
  autoSync: boolean;
  onCreated: (sceneId: string) => Promise<void>;
}

export function CreateSceneModal({
  open,
  onClose,
  initialSkillIds = [],
  autoSync,
  onCreated,
}: CreateSceneModalProps) {
  const { t } = useI18n();
  const { notify } = useToast();

  const [newId, setNewId] = useState('');
  const [newDesc, setNewDesc] = useState('');
  const [creating, setCreating] = useState(false);
  const [copiedPrompt, setCopiedPrompt] = useState(false);

  useEffect(() => {
    if (open) {
      setNewId('');
      setNewDesc('');
      setCopiedPrompt(false);
    }
  }, [open]);

  const aiPrompt =
    initialSkillIds.length > 0
      ? t('sceneAiPromptSelected', { skills: initialSkillIds.join(', ') })
      : t('sceneAiPromptGeneral');

  async function handleCopyPrompt() {
    try {
      await navigator.clipboard.writeText(aiPrompt);
      setCopiedPrompt(true);
      notify(t('sceneAiCopiedBtn'), 'success');
      window.setTimeout(() => setCopiedPrompt(false), 2400);
    } catch {
      notify(aiPrompt, 'info');
    }
  }

  async function handleSubmit(e: React.FormEvent) {
    e.preventDefault();
    const id = slugifyId(newId);
    if (!id) return;
    setCreating(true);
    try {
      await apiRequest('/api/scenes', {
        method: 'POST',
        body: {
          id,
          description: newDesc.trim() || `Skills for ${id}`,
          mode: 'implicit',
          scope: 'global',
        },
      });
      for (const skillId of initialSkillIds) {
        await apiRequest(`/api/scenes/${encodeURIComponent(id)}/skills`, {
          method: 'POST',
          body: { skill_id: skillId, scope: 'global', mount: 'auto' },
        });
      }
      const syncError = await triggerAutoSync(autoSync);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('scenesCreatedToast', { scene: id }), 'success');
      }
      onClose();
      await onCreated(id);
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setCreating(false);
    }
  }

  return (
    <Dialog.Root open={open} onOpenChange={(v) => !v && onClose()}>
      <Dialog.Portal>
        <Dialog.Backdrop className="base-modal-backdrop fixed inset-0 z-50 bg-black/35 backdrop-blur-[2px]" />
        <Dialog.Popup className="base-modal-popup fixed top-1/2 left-1/2 z-50 max-h-[88vh] w-[min(540px,92vw)] -translate-x-1/2 -translate-y-1/2 overflow-y-auto rounded-2xl border border-border bg-surface p-6 shadow-2xl outline-none">
          <div className="flex items-center justify-between">
            <Dialog.Title className="text-base font-semibold text-ink">
              {t('scenesCreateDialogTitle')}
            </Dialog.Title>
            <Dialog.Close
              aria-label={t('close')}
              className="rounded-lg p-1 text-ink-muted hover:bg-surface-subtle"
            >
              <X className="h-4 w-4" />
            </Dialog.Close>
          </div>

          {/* Primary Recommendation: Copy Prompt for AI */}
          <div className="mt-4 rounded-2xl border border-accent-border bg-accent-soft/60 p-4">
            <div className="flex items-center gap-2 text-xs font-semibold text-accent">
              <Sparkles className="h-4 w-4 shrink-0" />
              <span>{t('sceneAiHintTitle')}</span>
            </div>
            <p className="mt-1 text-[11.5px] leading-relaxed text-ink-secondary">
              {t('sceneAiHintDesc')}
            </p>
            <div className="mt-2.5 flex items-start gap-2 rounded-xl border border-accent-border/80 bg-surface p-3">
              <p className="min-w-0 flex-1 select-all font-mono text-[11.5px] leading-relaxed text-ink break-words">
                {aiPrompt}
              </p>
              <button
                type="button"
                onClick={handleCopyPrompt}
                className="pressable inline-flex shrink-0 items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-xs font-medium text-white hover:bg-accent-hover"
              >
                {copiedPrompt ? (
                  <>
                    <Check className="h-3.5 w-3.5" />
                    {t('sceneAiCopiedBtn')}
                  </>
                ) : (
                  <>
                    <Copy className="h-3.5 w-3.5" />
                    {t('sceneAiCopyBtn')}
                  </>
                )}
              </button>
            </div>
          </div>

          {/* Subtle Divider */}
          <div className="my-5 flex items-center gap-3">
            <div className="h-px flex-1 bg-border" />
            <span className="text-[11px] font-medium text-ink-muted">
              {t('sceneManualDivider')}
            </span>
            <div className="h-px flex-1 bg-border" />
          </div>

          {/* Secondary Manual Creation Form */}
          <form onSubmit={handleSubmit} className="space-y-3.5">
            {initialSkillIds.length > 0 && (
              <div className="rounded-xl border border-border bg-surface-subtle/50 p-3">
                <div className="text-[11px] font-medium text-ink-secondary">
                  {t('sceneSelectedSkillsPreview', { n: initialSkillIds.length })}
                </div>
                <div className="mt-1.5 flex max-h-20 flex-wrap gap-1.5 overflow-y-auto">
                  {initialSkillIds.map((id) => (
                    <span
                      key={id}
                      className="rounded-md border border-border bg-surface px-2 py-0.5 font-mono text-[11px] text-ink"
                    >
                      {id}
                    </span>
                  ))}
                </div>
              </div>
            )}

            <div>
              <label className="mb-1.5 block text-xs font-medium text-ink-secondary">
                {t('scenesCreateIdLabel')} *
              </label>
              <input
                type="text"
                required
                value={newId}
                onChange={(e) => setNewId(e.target.value)}
                placeholder={t('scenesCreateIdPlaceholder')}
                className="w-full rounded-xl border border-border bg-surface px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
              />
              {newId.trim() && (
                <div className="mt-1 font-mono text-[11px] text-ink-muted">
                  ID: {slugifyId(newId)}
                </div>
              )}
            </div>

            <div>
              <label className="mb-1.5 block text-xs font-medium text-ink-secondary">
                {t('scenesCreateDescLabel')}
              </label>
              <textarea
                rows={2}
                value={newDesc}
                onChange={(e) => setNewDesc(e.target.value)}
                placeholder={t('scenesCreateDescPlaceholder')}
                className="w-full resize-none rounded-xl border border-border bg-surface px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
              />
            </div>

            <div className="flex justify-end gap-2 pt-2">
              <button
                type="button"
                onClick={onClose}
                className="pressable rounded-xl border border-border px-4 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle"
              >
                {t('cancel')}
              </button>
              <button
                type="submit"
                disabled={creating || !slugifyId(newId)}
                className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-4 py-2 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
              >
                {creating && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                {initialSkillIds.length > 0
                  ? t('scenesCreateWithSkillsBtn', { n: initialSkillIds.length })
                  : t('createAndSync')}
              </button>
            </div>
          </form>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
