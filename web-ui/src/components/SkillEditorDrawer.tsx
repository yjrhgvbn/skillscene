import { useEffect, useMemo, useState } from 'react';
import { Dialog } from '@base-ui/react/dialog';
import { Tabs } from '@base-ui/react/tabs';
import {
  AlertTriangle,
  ArrowUpCircle,
  BookOpen,
  Check,
  Code2,
  Copy,
  ExternalLink,
  Eye,
  File,
  FilePlus2,
  FileText,
  FolderOpen,
  Image as ImageIcon,
  Layers,
  Loader2,
  Pencil,
  RotateCcw,
  Save,
  Search,
  Sparkles,
  StickyNote,
  Trash2,
  Type,
  Unlink,
  X,
} from 'lucide-react';
import type {
  Layer1Scene,
  LibrarySkill,
  SkillDetailData,
  SkillFileEntry,
  SkillRecord,
} from '../types/api';
import {
  apiRequest,
  extractRepoWebUrl,
  getSyncError,
  type SyncResultFields,
} from '../lib/api';
import { formatBytes, slugifyId } from '../lib/markdown';
import { useI18n } from '../i18n/translations';
import { useToast } from './ui/ToastProvider';
import { ToggleSwitch } from './ui/ToggleSwitch';
import { MarkdownView } from './ui/MarkdownView';
import { ScenePickerPopover } from './ui/ScenePickerPopover';

export type SkillDrawerState =
  | { open: false }
  | { open: true; mode: 'create'; presetScene?: string }
  | { open: true; mode: 'edit'; skillId: string; initialTab?: 'read' | 'edit' | 'files' };

interface SkillEditorDrawerProps {
  state: SkillDrawerState;
  onClose: () => void;
  allScenes: Layer1Scene[];
  libraryById: Map<string, LibrarySkill>;
  onMutated: () => Promise<void>;
  onQuickCreateScene: (sceneId: string) => Promise<void>;
  onUpdateSingleSkill: (skillId: string) => Promise<void>;
  onOpenScene?: (sceneId: string) => void;
}

function FontPreviewCard({
  skillId,
  filePath,
  sizeBytes,
}: {
  skillId: string;
  filePath: string;
  sizeBytes: number;
}) {
  const { t } = useI18n();
  const [fontFamily, setFontFamily] = useState<string | null>(null);
  const [error, setError] = useState(false);

  useEffect(() => {
    let active = true;
    setFontFamily(null);
    setError(false);
    const familyName = `SkillPreviewFont_${Date.now()}_${Math.random().toString(36).slice(2, 7)}`;
    const url = `/api/library/${encodeURIComponent(skillId)}/file?path=${encodeURIComponent(filePath)}`;
    const face = new FontFace(familyName, `url("${url}")`);

    face
      .load()
      .then((loaded) => {
        if (!active) return;
        document.fonts.add(loaded);
        setFontFamily(familyName);
      })
      .catch(() => {
        if (active) setError(true);
      });

    return () => {
      active = false;
      document.fonts.delete(face);
    };
  }, [skillId, filePath]);

  const baseName = filePath.split('/').pop() || filePath;

  return (
    <div className="space-y-4">
      <div className="flex items-center justify-between rounded-xl border border-border bg-surface-subtle/50 px-4 py-3 text-xs">
        <div className="flex items-center gap-2">
          <Type className="h-4 w-4 text-accent" />
          <span className="font-semibold text-ink">{t('skillsFileFontSampleTitle')}</span>
        </div>
        <span className="font-mono text-[11px] text-ink-muted">
          {formatBytes(sizeBytes)}
        </span>
      </div>

      {error ? (
        <div className="rounded-xl border border-border bg-surface-subtle/30 p-6 text-center text-xs text-ink-muted">
          {t('skillsFileBinaryDesc')}
        </div>
      ) : !fontFamily ? (
        <div className="flex items-center justify-center py-12 text-xs text-ink-muted">
          <Loader2 className="mr-2 h-4 w-4 animate-spin" />
          {t('loading')}
        </div>
      ) : (
        <div
          className="space-y-5 rounded-2xl border border-border bg-surface p-6 text-ink"
          style={{ fontFamily: `"${fontFamily}", sans-serif` }}
        >
          <div className="text-3xl leading-tight tracking-tight">{baseName}</div>
          <div className="text-xl leading-snug">
            The quick brown fox jumps over the lazy dog.
          </div>
          <div className="text-lg tracking-wide text-ink-secondary">
            ABCDEFGHIJKLMNOPQRSTUVWXYZ · abcdefghijklmnopqrstuvwxyz
          </div>
          <div className="text-lg text-ink-secondary">
            0123456789 !@#$%^&amp;*() — += {'{}'} [] /?
          </div>
          <div className="text-base text-ink-secondary">
            敏捷的棕色狐狸跳过了懒惰的狗 · 清晰排版与字体细节预览
          </div>
        </div>
      )}
    </div>
  );
}

function fileIconFor(kind: SkillFileEntry['kind']) {
  switch (kind) {
    case 'markdown':
      return FileText;
    case 'text':
      return Code2;
    case 'image':
      return ImageIcon;
    case 'font':
      return Type;
    default:
      return File;
  }
}

export function SkillEditorDrawer({
  state,
  onClose,
  allScenes,
  libraryById,
  onMutated,
  onQuickCreateScene,
  onUpdateSingleSkill,
  onOpenScene,
}: SkillEditorDrawerProps) {
  const { t } = useI18n();
  const { notify } = useToast();

  // Create form state
  const [createMode, setCreateMode] = useState<'form' | 'raw'>('form');
  const [cName, setCName] = useState('');
  const [cId, setCId] = useState('');
  const [cDesc, setCDesc] = useState('');
  const [cBody, setCBody] = useState('');
  const [cRaw, setCRaw] = useState('');
  const [cDirect, setCDirect] = useState(true);
  const [cScenes, setCScenes] = useState<string[]>([]);

  // Existing skill detail state
  const [detail, setDetail] = useState<SkillDetailData | null>(null);
  const [loadingDetail, setLoadingDetail] = useState(false);
  const [activeTab, setActiveTab] = useState<'read' | 'edit' | 'files'>('read');
  const [editMode, setEditMode] = useState<'form' | 'raw'>('form');
  const [eName, setEName] = useState('');
  const [eDesc, setEDesc] = useState('');
  const [eBody, setEBody] = useState('');
  const [eRaw, setERaw] = useState('');

  // Personal note (collapsible, tucked cleanly at bottom of Read tab)
  const [noteOpen, setNoteOpen] = useState(false);
  const [noteDraft, setNoteDraft] = useState('');
  const [savingNote, setSavingNote] = useState(false);

  // 2-pane Resource Files Explorer state
  const [fileQuery, setFileQuery] = useState('');
  const [selectedFile, setSelectedFile] = useState<SkillFileEntry | null>(null);
  const [fileContent, setFileContent] = useState('');
  const [filePreviewMode, setFilePreviewMode] = useState<'edit' | 'preview'>('edit');
  const [loadingFile, setLoadingFile] = useState(false);
  const [newFilePath, setNewFilePath] = useState('');
  const [creatingNewFile, setCreatingNewFile] = useState(false);

  // Action states
  const [saving, setSaving] = useState(false);
  const [updating, setUpdating] = useState(false);
  const [detaching, setDetaching] = useState(false);
  const [resetting, setResetting] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);

  const isCreate = state.open && state.mode === 'create';
  const editSkillId = state.open && state.mode === 'edit' ? state.skillId : null;
  const cachedSkill = editSkillId ? libraryById.get(editSkillId) : undefined;

  useEffect(() => {
    if (!state.open) {
      setConfirmDelete(false);
      return;
    }
    if (state.mode === 'create') {
      setCreateMode('form');
      setCName('');
      setCId('');
      setCDesc('');
      setCBody('');
      setCRaw('---\nname: my-skill\ndescription: \n---\n\n# Guidelines\n\n');
      setCDirect(true);
      setCScenes(state.presetScene ? [state.presetScene] : []);
      setDetail(null);
      return;
    }

    setActiveTab(state.initialTab || 'read');
    setEditMode('form');
    setConfirmDelete(false);
    setSelectedFile(null);
    setFileQuery('');
    setCreatingNewFile(false);
    setNewFilePath('');
    setLoadingDetail(true);

    let cancelled = false;
    apiRequest<SkillDetailData>(`/api/library/${encodeURIComponent(state.skillId)}`)
      .then((res) => {
        if (cancelled || !res.data) return;
        const d = res.data;
        setDetail(d);
        setEName(d.record.name || d.record.id);
        setEDesc(d.record.description || '');
        setEBody(d.body || '');
        setERaw(d.raw_skill_md || '');
        setNoteDraft(d.note || '');
        setNoteOpen(Boolean(d.note && d.note.trim().length > 0));
      })
      .catch((err: unknown) => {
        if (!cancelled) {
          notify(err instanceof Error ? err.message : String(err), 'error');
        }
      })
      .finally(() => {
        if (!cancelled) setLoadingDetail(false);
      });

    return () => {
      cancelled = true;
    };
  }, [state, notify]);

  const fileEntries = useMemo<SkillFileEntry[]>(() => {
    if (detail?.file_entries && detail.file_entries.length > 0) {
      return detail.file_entries;
    }
    const raw = detail?.resource_files ?? cachedSkill?.resource_files ?? [];
    return raw.map((path) => ({
      path,
      size_bytes: 0,
      kind: path.toLowerCase().endsWith('.md') ? 'markdown' : 'text',
      editable: true,
    }));
  }, [detail, cachedSkill]);

  const filteredFiles = useMemo(() => {
    const q = fileQuery.trim().toLowerCase();
    if (!q) return fileEntries;
    return fileEntries.filter((f) => f.path.toLowerCase().includes(q));
  }, [fileEntries, fileQuery]);

  async function selectResourceFile(skillId: string, entry: SkillFileEntry) {
    setSelectedFile(entry);
    setCreatingNewFile(false);
    setFilePreviewMode(entry.kind === 'markdown' ? 'preview' : 'edit');
    if (!entry.editable) {
      setFileContent('');
      setLoadingFile(false);
      return;
    }
    setLoadingFile(true);
    try {
      const res = await apiRequest<{ content: string }>(
        `/api/load/${encodeURIComponent(skillId)}?resource=${encodeURIComponent(entry.path)}`,
      );
      setFileContent(res.data?.content ?? '');
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setLoadingFile(false);
    }
  }

  async function handleCreateSubmit(e: React.FormEvent) {
    e.preventDefault();
    if (createMode === 'form' && !cName.trim()) {
      notify(t('drawerNameRequired'), 'error');
      return;
    }
    if (createMode === 'raw' && !cRaw.trim()) {
      notify(t('drawerNameRequired'), 'error');
      return;
    }
    setSaving(true);
    try {
      const bodyPayload =
        createMode === 'raw'
          ? {
              id: cId.trim() || undefined,
              raw_skill_md: cRaw,
              enable_direct: cDirect,
              scenes: cScenes,
              auto_sync: true,
            }
          : {
              id: cId.trim() || undefined,
              name: cName.trim(),
              description: cDesc.trim(),
              body: cBody,
              enable_direct: cDirect,
              scenes: cScenes,
              auto_sync: true,
            };

      const res = await apiRequest<{ record: SkillRecord } & SyncResultFields>(
        '/api/library/create',
        {
          method: 'POST',
          body: bodyPayload,
        },
      );
      const syncError = getSyncError(res);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(
          t('drawerCreatedToast', { name: res.data?.record.name || cName || 'Skill' }),
          'success',
        );
      }
      await onMutated();
      onClose();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSaving(false);
    }
  }

  async function handleSaveEdit() {
    if (!editSkillId) return;
    setSaving(true);
    try {
      const bodyPayload =
        editMode === 'raw'
          ? { raw_skill_md: eRaw, auto_sync: true }
          : { name: eName.trim(), description: eDesc.trim(), body: eBody, auto_sync: true };

      const res = await apiRequest<SyncResultFields>(
        `/api/library/${encodeURIComponent(editSkillId)}/content`,
        {
          method: 'PUT',
          body: bodyPayload,
        },
      );
      const syncError = getSyncError(res);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('drawerSavedToast'), 'success');
      }
      const fresh = await apiRequest<SkillDetailData>(
        `/api/library/${encodeURIComponent(editSkillId)}`,
      );
      if (fresh.data) {
        setDetail(fresh.data);
        setEName(fresh.data.record.name || fresh.data.record.id);
        setEDesc(fresh.data.record.description || '');
        setEBody(fresh.data.body || '');
        setERaw(fresh.data.raw_skill_md || '');
      }
      await onMutated();
      setActiveTab('read');
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSaving(false);
    }
  }

  async function handleSaveResourceFile() {
    if (!editSkillId) return;
    const targetPath = creatingNewFile ? newFilePath.trim() : selectedFile?.path;
    if (!targetPath) return;
    setSaving(true);
    try {
      const res = await apiRequest<SyncResultFields>(
        `/api/library/${encodeURIComponent(editSkillId)}/content`,
        {
          method: 'PUT',
          body: {
            resource_path: targetPath,
            resource_content: fileContent,
            auto_sync: true,
          },
        },
      );
      const syncError = getSyncError(res);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('drawerFileSaved'), 'success');
      }
      const fresh = await apiRequest<SkillDetailData>(
        `/api/library/${encodeURIComponent(editSkillId)}`,
      );
      if (fresh.data) {
        setDetail(fresh.data);
        const found = fresh.data.file_entries?.find((e) => e.path === targetPath);
        if (found) setSelectedFile(found);
      }
      setCreatingNewFile(false);
      setNewFilePath('');
      await onMutated();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSaving(false);
    }
  }

  async function handleSaveNote() {
    if (!editSkillId) return;
    setSavingNote(true);
    try {
      await apiRequest(`/api/library/${encodeURIComponent(editSkillId)}/note`, {
        method: 'PUT',
        body: { note: noteDraft.trim() || null },
      });
      notify(t('drawerNoteSaved'), 'success');
      await onMutated();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSavingNote(false);
    }
  }

  async function handleToggleDirect(next: boolean) {
    if (!editSkillId) return;
    try {
      const res = await apiRequest<SyncResultFields>(
        `/api/library/${encodeURIComponent(editSkillId)}/placement`,
        {
          method: 'PUT',
          body: { direct: next, auto_sync: true },
        },
      );
      const syncError = getSyncError(res);
      if (syncError) notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      await onMutated();
      const fresh = await apiRequest<SkillDetailData>(
        `/api/library/${encodeURIComponent(editSkillId)}`,
      );
      if (fresh.data) setDetail(fresh.data);
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    }
  }

  async function handleSaveScenes(nextScenes: string[]) {
    if (!editSkillId) return;
    try {
      const res = await apiRequest<SyncResultFields>(
        `/api/library/${encodeURIComponent(editSkillId)}/placement`,
        {
          method: 'PUT',
          body: { scenes: nextScenes, auto_sync: true },
        },
      );
      const syncError = getSyncError(res);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('scenePickerUpdated'), 'success');
      }
      await onMutated();
      const fresh = await apiRequest<SkillDetailData>(
        `/api/library/${encodeURIComponent(editSkillId)}`,
      );
      if (fresh.data) setDetail(fresh.data);
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    }
  }

  async function handleDelete() {
    if (!editSkillId) return;
    setSaving(true);
    try {
      const name = detail?.record.name || cachedSkill?.name || editSkillId;
      const res = await apiRequest<SyncResultFields>(
        `/api/library/${encodeURIComponent(editSkillId)}?prune_refs=true&auto_sync=true`,
        { method: 'DELETE' },
      );
      const syncError = getSyncError(res);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('drawerDeletedToast', { name }), 'success');
      }
      await onMutated();
      onClose();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSaving(false);
    }
  }

  async function handleUpdateSkill() {
    if (!editSkillId) return;
    setUpdating(true);
    try {
      await onUpdateSingleSkill(editSkillId);
      const fresh = await apiRequest<SkillDetailData>(
        `/api/library/${encodeURIComponent(editSkillId)}`,
      );
      if (fresh.data) {
        setDetail(fresh.data);
        setEName(fresh.data.record.name || fresh.data.record.id);
        setEDesc(fresh.data.record.description || '');
        setEBody(fresh.data.body || '');
        setERaw(fresh.data.raw_skill_md || '');
      }
    } finally {
      setUpdating(false);
    }
  }

  async function handleDetachSource() {
    if (!editSkillId) return;
    setDetaching(true);
    try {
      await apiRequest(`/api/library/${encodeURIComponent(editSkillId)}/detach-source`, {
        method: 'POST',
        body: {},
      });
      notify(
        t('skillsDetachedToast', {
          name: detail?.record.name || cachedSkill?.name || editSkillId,
        }),
        'success',
      );
      await onMutated();
      const fresh = await apiRequest<SkillDetailData>(
        `/api/library/${encodeURIComponent(editSkillId)}`,
      );
      if (fresh.data) {
        setDetail(fresh.data);
      }
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setDetaching(false);
    }
  }

  async function handleResetDefault() {
    if (!editSkillId) return;
    setResetting(true);
    try {
      const res = await apiRequest<SyncResultFields>(
        `/api/library/${encodeURIComponent(editSkillId)}/reset`,
        { method: 'POST', body: { auto_sync: true } },
      );
      const syncError = getSyncError(res);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('drawerResetDoneToast'), 'success');
      }
      await onMutated();
      const fresh = await apiRequest<SkillDetailData>(
        `/api/library/${encodeURIComponent(editSkillId)}`,
      );
      if (fresh.data) {
        setDetail(fresh.data);
        setEName(fresh.data.record.name || fresh.data.record.id);
        setEDesc(fresh.data.record.description || '');
        setEBody(fresh.data.body || '');
        setERaw(fresh.data.raw_skill_md || '');
        setSelectedFile(null);
        setCreatingNewFile(false);
        setNewFilePath('');
      }
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setResetting(false);
    }
  }

  function copyAbsolutePath(relPath: string) {
    const full = detail?.skill_root ? `${detail.skill_root}/${relPath}` : relPath;
    navigator.clipboard?.writeText(full).then(() => notify(t('copied'), 'info'));
  }

  const currentDirect = Boolean(
    detail?.mounts.direct_scopes.includes('global') ??
      cachedSkill?.mounts.direct_scopes.includes('global'),
  );
  const currentSceneIds = (
    detail?.mounts.scenes ??
    cachedSkill?.mounts.scenes ??
    []
  )
    .filter((s) => s.scope === 'global')
    .map((s) => s.scene_id);
  const sourceType = detail?.record.source_type ?? cachedSkill?.source_type;
  const isBundled = sourceType === 'bundled';
  const isCustomized = Boolean(detail?.customized ?? cachedSkill?.customized);
  const canReset = Boolean(detail?.can_reset ?? cachedSkill?.can_reset);
  const updateAvail = Boolean(cachedSkill?.update_status?.update_available);
  const isSourceMissing = cachedSkill?.update_status?.status === 'source_missing';
  const sourceRepoUrl = isSourceMissing
    ? extractRepoWebUrl(detail?.record.source_uri || cachedSkill?.source_uri)
    : null;

  return (
    <Dialog.Root
      open={state.open}
      onOpenChange={(nextOpen) => {
        if (!nextOpen) onClose();
      }}
    >
      <Dialog.Portal>
        <Dialog.Backdrop className="base-modal-backdrop fixed inset-0 z-40 bg-black/30 backdrop-blur-[2px]" />
        <Dialog.Popup className="base-drawer-popup fixed inset-y-0 right-0 z-50 flex w-full max-w-[820px] flex-col border-l border-border bg-surface shadow-2xl outline-none">
          {isCreate ? (
            /* ================= CREATE NEW SKILL MODE ================= */
            <form onSubmit={handleCreateSubmit} className="flex h-full flex-col">
              <div className="flex items-start justify-between gap-4 border-b border-border px-6 py-4">
                <div>
                  <Dialog.Title className="text-lg font-semibold tracking-tight text-ink">
                    {t('drawerCreateTitle')}
                  </Dialog.Title>
                  <Dialog.Description className="mt-0.5 text-xs text-ink-muted">
                    {t('drawerCreateSubtitle')}
                  </Dialog.Description>
                </div>
                <Dialog.Close
                  aria-label={t('close')}
                  className="rounded-lg p-1.5 text-ink-muted hover:bg-surface-subtle hover:text-ink"
                >
                  <X className="h-4.5 w-4.5" />
                </Dialog.Close>
              </div>

              <div className="flex items-center justify-between border-b border-border bg-surface-subtle/40 px-6 py-2.5">
                <div className="inline-flex rounded-lg border border-border bg-surface p-0.5 text-xs">
                  <button
                    type="button"
                    onClick={() => setCreateMode('form')}
                    className={`rounded-md px-3 py-1 font-medium transition-colors ${
                      createMode === 'form'
                        ? 'bg-accent text-white'
                        : 'text-ink-muted hover:text-ink'
                    }`}
                  >
                    {t('drawerModeForm')}
                  </button>
                  <button
                    type="button"
                    onClick={() => setCreateMode('raw')}
                    className={`rounded-md px-3 py-1 font-medium transition-colors ${
                      createMode === 'raw'
                        ? 'bg-accent text-white'
                        : 'text-ink-muted hover:text-ink'
                    }`}
                  >
                    {t('drawerModeRaw')}
                  </button>
                </div>
                {createMode === 'form' && cName.trim() && (
                  <span className="font-mono text-[11px] text-ink-muted">
                    ID: {cId.trim() || slugifyId(cName) || 'custom-skill'}
                  </span>
                )}
              </div>

              <div className="flex-1 space-y-4 overflow-y-auto px-6 py-5">
                {createMode === 'form' ? (
                  <>
                    <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                      <div>
                        <label className="mb-1.5 block text-xs font-medium text-ink-secondary">
                          {t('drawerFieldName')} *
                        </label>
                        <input
                          type="text"
                          required
                          autoFocus
                          value={cName}
                          onChange={(e) => setCName(e.target.value)}
                          placeholder={t('drawerFieldNamePlaceholder')}
                          className="w-full rounded-xl border border-border bg-surface px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
                        />
                      </div>
                      <div>
                        <label className="mb-1.5 block text-xs font-medium text-ink-secondary">
                          {t('drawerFieldId')}
                        </label>
                        <input
                          type="text"
                          value={cId}
                          onChange={(e) => setCId(e.target.value)}
                          placeholder={t('drawerFieldIdPlaceholder')}
                          className="w-full rounded-xl border border-border bg-surface px-3 py-2 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
                        />
                      </div>
                    </div>

                    <div>
                      <label className="mb-1.5 block text-xs font-medium text-ink-secondary">
                        {t('drawerFieldDesc')}
                      </label>
                      <input
                        type="text"
                        value={cDesc}
                        onChange={(e) => setCDesc(e.target.value)}
                        placeholder={t('drawerFieldDescPlaceholder')}
                        className="w-full rounded-xl border border-border bg-surface px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
                      />
                    </div>

                    <div>
                      <label className="mb-1.5 block text-xs font-medium text-ink-secondary">
                        {t('drawerFieldBody')}
                      </label>
                      <textarea
                        rows={11}
                        value={cBody}
                        onChange={(e) => setCBody(e.target.value)}
                        placeholder={t('drawerFieldBodyPlaceholder')}
                        className="w-full rounded-xl border border-border bg-surface px-3.5 py-2.5 font-mono text-[13px] leading-relaxed text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
                      />
                    </div>
                  </>
                ) : (
                  <>
                    <div>
                      <label className="mb-1.5 block text-xs font-medium text-ink-secondary">
                        {t('drawerFieldId')}
                      </label>
                      <input
                        type="text"
                        value={cId}
                        onChange={(e) => setCId(e.target.value)}
                        placeholder={t('drawerFieldIdPlaceholder')}
                        className="w-full rounded-xl border border-border bg-surface px-3 py-2 font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
                      />
                    </div>
                    <div>
                      <label className="mb-1.5 block text-xs font-medium text-ink-secondary">
                        {t('drawerFieldRaw')}
                      </label>
                      <textarea
                        rows={16}
                        value={cRaw}
                        onChange={(e) => setCRaw(e.target.value)}
                        className="w-full rounded-xl border border-border bg-surface px-3.5 py-2.5 font-mono text-[13px] leading-relaxed text-ink focus:border-accent focus:outline-none"
                      />
                    </div>
                  </>
                )}

                <div className="space-y-3 rounded-xl border border-border bg-surface-subtle/50 p-4">
                  <div className="flex items-center justify-between gap-3">
                    <span className="text-sm font-medium text-ink">
                      {t('drawerEnableLayer1')}
                    </span>
                    <ToggleSwitch
                      checked={cDirect}
                      onCheckedChange={setCDirect}
                      ariaLabel={t('drawerEnableLayer1')}
                    />
                  </div>

                  {allScenes.length > 0 && (
                    <div className="border-t border-border pt-3">
                      <div className="mb-2 text-xs font-medium text-ink-muted">
                        {t('drawerAssignScenes')}
                      </div>
                      <div className="flex flex-wrap gap-2">
                        {allScenes.map((sc) => {
                          const active = cScenes.includes(sc.scene_id);
                          return (
                            <button
                              key={sc.scene_id}
                              type="button"
                              onClick={() =>
                                setCScenes((prev) =>
                                  active
                                    ? prev.filter((id) => id !== sc.scene_id)
                                    : [...prev, sc.scene_id],
                                )
                              }
                              className={`inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1 text-xs font-medium transition-colors ${
                                active
                                  ? 'border-accent bg-accent-soft text-accent'
                                  : 'border-border bg-surface text-ink-secondary hover:border-border-strong'
                              }`}
                            >
                              {active && <Check className="h-3 w-3" />}
                              <span>{sc.scene_id}</span>
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  )}
                </div>
              </div>

              <div className="flex items-center justify-end gap-2.5 border-t border-border px-6 py-3.5">
                <button
                  type="button"
                  onClick={onClose}
                  className="pressable rounded-xl border border-border bg-surface px-4 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle"
                >
                  {t('cancel')}
                </button>
                <button
                  type="submit"
                  disabled={saving}
                  className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-4 py-2 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
                >
                  {saving ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Save className="h-3.5 w-3.5" />
                  )}
                  <span>{saving ? t('saving') : t('createAndSync')}</span>
                </button>
              </div>
            </form>
          ) : (
            /* ================= VIEW & EDIT EXISTING SKILL MODE ================= */
            <div className="flex h-full flex-col">
              {/* Top Header */}
              <div className="border-b border-border px-6 py-4">
                <div className="flex items-start justify-between gap-3">
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <Dialog.Title className="truncate text-lg font-semibold tracking-tight text-ink">
                        {detail?.record.name || cachedSkill?.name || editSkillId}
                      </Dialog.Title>
                      {sourceType &&
                        (isBundled ? (
                          <span className="inline-flex items-center gap-1 rounded-md border border-accent/25 bg-accent-soft px-2 py-0.5 text-[11px] font-medium text-accent">
                            <Sparkles className="h-3 w-3" />
                            {t('skillsSourceBundled')}
                          </span>
                        ) : (
                          <span className="rounded-md bg-surface-subtle px-2 py-0.5 text-[11px] font-medium text-ink-muted">
                            {sourceType === 'git'
                              ? t('skillsSourceGit')
                              : sourceType === 'manual'
                                ? t('skillsSourceManual')
                                : sourceType === 'adopt' || sourceType === 'adopted'
                                  ? t('skillsSourceAdopt')
                                  : t('skillsSourceLocal')}
                          </span>
                        ))}
                      {isCustomized && (
                        <span className="rounded-md border border-amber-300/70 bg-amber-50 px-2 py-0.5 text-[11px] font-medium text-amber-700 dark:border-amber-700/60 dark:bg-amber-950/40 dark:text-amber-300">
                          {t('skillsCustomizedBadge')}
                        </span>
                      )}
                      {cachedSkill && (
                        <span className="font-mono text-[11px] text-ink-muted">
                          {formatBytes(cachedSkill.body_bytes)}
                        </span>
                      )}
                    </div>
                    {(detail?.record.description || cachedSkill?.description) && (
                      <Dialog.Description className="mt-1 line-clamp-2 text-xs text-ink-muted">
                        {detail?.record.description || cachedSkill?.description}
                      </Dialog.Description>
                    )}
                  </div>
                  <Dialog.Close
                    aria-label={t('close')}
                    className="rounded-lg p-1.5 text-ink-muted hover:bg-surface-subtle hover:text-ink"
                  >
                    <X className="h-4.5 w-4.5" />
                  </Dialog.Close>
                </div>

                {/* Placement + Quick Actions */}
                <div className="mt-3.5 flex flex-wrap items-center gap-2.5">
                  <div className="inline-flex items-center gap-2 rounded-xl border border-border bg-surface-subtle/60 px-3 py-1.5">
                    <span className="text-xs font-medium text-ink-secondary">
                      {t('drawerLayer1Switch')}
                    </span>
                    <ToggleSwitch
                      size="sm"
                      checked={currentDirect}
                      onCheckedChange={handleToggleDirect}
                      ariaLabel={t('drawerLayer1Switch')}
                    />
                  </div>

                  <div className="flex flex-wrap items-center gap-1.5">
                    {currentSceneIds.map((sid) => (
                      <button
                        key={sid}
                        type="button"
                        onClick={() => {
                          if (onOpenScene) {
                            onClose();
                            onOpenScene(sid);
                          }
                        }}
                        className="inline-flex items-center gap-1 rounded-lg border border-accent-border bg-accent-soft px-2 py-1 text-xs font-medium text-accent hover:bg-accent hover:text-white"
                      >
                        <Layers className="h-3 w-3" />
                        {sid}
                      </button>
                    ))}
                    <ScenePickerPopover
                      allScenes={allScenes}
                      selectedScenes={currentSceneIds}
                      onSaveScenes={handleSaveScenes}
                      onQuickCreateScene={onQuickCreateScene}
                    />
                  </div>

                  <div className="ml-auto flex items-center gap-2">
                    {canReset && (
                      <button
                        type="button"
                        disabled={resetting}
                        onClick={handleResetDefault}
                        title={t('drawerResetBtnHint')}
                        className="pressable inline-flex items-center gap-1.5 rounded-lg border border-amber-300/80 bg-amber-50 px-2.5 py-1.5 text-xs font-medium text-amber-800 hover:bg-amber-100 disabled:opacity-60 dark:border-amber-700/60 dark:bg-amber-950/40 dark:text-amber-300 dark:hover:bg-amber-950/70"
                      >
                        {resetting ? (
                          <Loader2 className="h-3.5 w-3.5 animate-spin" />
                        ) : (
                          <RotateCcw className="h-3.5 w-3.5" />
                        )}
                        <span>{resetting ? t('drawerResetting') : t('drawerResetBtn')}</span>
                      </button>
                    )}
                    {updateAvail && (
                      <button
                        type="button"
                        disabled={updating}
                        onClick={handleUpdateSkill}
                        className="pressable inline-flex items-center gap-1.5 rounded-lg bg-amber-500 px-2.5 py-1.5 text-xs font-medium text-white hover:bg-amber-600 disabled:opacity-60"
                      >
                        {updating ? (
                          <Loader2 className="h-3.5 w-3.5 animate-spin" />
                        ) : (
                          <ArrowUpCircle className="h-3.5 w-3.5" />
                        )}
                        <span>{updating ? t('updating') : t('drawerUpdateBtn')}</span>
                      </button>
                    )}
                    <button
                      type="button"
                      onClick={() => setConfirmDelete((v) => !v)}
                      className="pressable inline-flex items-center gap-1 rounded-lg border border-border px-2.5 py-1.5 text-xs text-ink-muted hover:border-rose-300 hover:bg-rose-50 hover:text-rose-600 dark:hover:bg-rose-950/30 dark:hover:text-rose-400"
                      title={t('drawerDeleteBtn')}
                      aria-label={t('drawerDeleteBtn')}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                </div>

                {isSourceMissing && (
                  <div className="mt-3 flex flex-wrap items-start justify-between gap-3 rounded-xl border border-amber-200/80 bg-amber-50/80 px-3.5 py-2.5 text-xs dark:border-amber-800/60 dark:bg-amber-950/30">
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5 font-semibold text-amber-800 dark:text-amber-300">
                        <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                        <span>{t('skillsSourceMissingBadge')}</span>
                      </div>
                      <p className="mt-1 leading-relaxed text-amber-900/85 dark:text-amber-200/85">
                        {t('skillsSourceMissingDesc')}
                      </p>
                    </div>
                    <div className="flex shrink-0 items-center gap-1.5">
                      {sourceRepoUrl && (
                        <a
                          href={sourceRepoUrl}
                          target="_blank"
                          rel="noopener noreferrer"
                          className="pressable inline-flex items-center gap-1 rounded-lg border border-amber-300/80 bg-surface px-2.5 py-1.5 text-xs font-medium text-ink-secondary hover:text-ink dark:border-amber-700/60"
                        >
                          <ExternalLink className="h-3.5 w-3.5" />
                          <span>{t('skillsOpenSourceRepo')}</span>
                        </a>
                      )}
                      <button
                        type="button"
                        disabled={detaching}
                        onClick={handleDetachSource}
                        className="pressable inline-flex items-center gap-1 rounded-lg border border-border bg-surface px-2.5 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink disabled:opacity-60"
                      >
                        {detaching ? (
                          <Loader2 className="h-3.5 w-3.5 animate-spin" />
                        ) : (
                          <Unlink className="h-3.5 w-3.5" />
                        )}
                        <span>
                          {detaching
                            ? t('skillsDetachingToLocal')
                            : t('skillsDetachToLocal')}
                        </span>
                      </button>
                    </div>
                  </div>
                )}

                {confirmDelete && (
                  <div className="mt-3 flex flex-wrap items-center justify-between gap-3 rounded-xl border border-rose-200 bg-rose-50/80 px-3.5 py-2.5 text-xs dark:border-rose-900/60 dark:bg-rose-950/30">
                    <div>
                      <div className="font-semibold text-rose-700 dark:text-rose-300">
                        {t('drawerDeleteConfirmTitle')}
                      </div>
                      <div className="text-rose-600/90 dark:text-rose-300/80">
                        {t('drawerDeleteConfirmDesc', {
                          name: detail?.record.name || cachedSkill?.name || editSkillId || '',
                        })}
                      </div>
                    </div>
                    <div className="flex items-center gap-2">
                      <button
                        type="button"
                        onClick={() => setConfirmDelete(false)}
                        className="rounded-lg border border-border bg-surface px-2.5 py-1 text-xs font-medium text-ink-secondary"
                      >
                        {t('cancel')}
                      </button>
                      <button
                        type="button"
                        disabled={saving}
                        onClick={handleDelete}
                        className="rounded-lg bg-rose-600 px-3 py-1 text-xs font-medium text-white hover:bg-rose-700 disabled:opacity-50"
                      >
                        {saving ? t('deleting') : t('delete')}
                      </button>
                    </div>
                  </div>
                )}
              </div>

              {/* Base UI Tabs: Read | Edit | Files (2-Pane IDE Explorer!) */}
              <Tabs.Root
                value={activeTab}
                onValueChange={(v) => setActiveTab(v as 'read' | 'edit' | 'files')}
                className="flex min-h-0 flex-1 flex-col"
              >
                <Tabs.List className="flex items-center gap-1 border-b border-border px-6 pt-2">
                  <Tabs.Tab
                    value="read"
                    className="inline-flex items-center gap-1.5 border-b-2 border-transparent px-3 py-2 text-xs font-medium text-ink-muted transition-colors hover:text-ink data-[selected]:border-accent data-[selected]:text-accent"
                  >
                    <BookOpen className="h-3.5 w-3.5" />
                    {t('drawerTabRead')}
                  </Tabs.Tab>
                  <Tabs.Tab
                    value="edit"
                    className="inline-flex items-center gap-1.5 border-b-2 border-transparent px-3 py-2 text-xs font-medium text-ink-muted transition-colors hover:text-ink data-[selected]:border-accent data-[selected]:text-accent"
                  >
                    <Pencil className="h-3.5 w-3.5" />
                    {t('drawerTabEdit')}
                  </Tabs.Tab>
                  <Tabs.Tab
                    value="files"
                    className="inline-flex items-center gap-1.5 border-b-2 border-transparent px-3 py-2 text-xs font-medium text-ink-muted transition-colors hover:text-ink data-[selected]:border-accent data-[selected]:text-accent"
                  >
                    <FolderOpen className="h-3.5 w-3.5" />
                    {t('drawerTabFiles', { n: fileEntries.length })}
                  </Tabs.Tab>
                </Tabs.List>

                {loadingDetail && !detail ? (
                  <div className="flex flex-1 items-center justify-center gap-2 text-xs text-ink-muted">
                    <Loader2 className="h-4 w-4 animate-spin" />
                    <span>{t('loading')}</span>
                  </div>
                ) : (
                  <>
                    {/* READ TAB */}
                    <Tabs.Panel value="read" className="min-h-0 flex-1 overflow-y-auto px-6 py-5">
                      <MarkdownView rawMarkdown={detail?.raw_skill_md || ''} />

                      <div className="mt-8 rounded-xl border border-border bg-surface-subtle/40">
                        <button
                          type="button"
                          onClick={() => setNoteOpen((v) => !v)}
                          className="flex w-full items-center gap-2 px-3.5 py-2.5 text-left text-xs font-medium text-ink-secondary hover:text-ink"
                        >
                          <StickyNote className="h-3.5 w-3.5 text-ink-muted" />
                          <span>{t('drawerPersonalNote')}</span>
                          {!noteOpen && noteDraft.trim() && (
                            <span className="truncate text-ink-muted">· {noteDraft.trim()}</span>
                          )}
                        </button>
                        {noteOpen && (
                          <div className="border-t border-border p-3.5">
                            <textarea
                              rows={3}
                              value={noteDraft}
                              onChange={(e) => setNoteDraft(e.target.value)}
                              placeholder={t('drawerPersonalNotePlaceholder')}
                              className="w-full rounded-lg border border-border bg-surface px-3 py-2 text-xs text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
                            />
                            <div className="mt-2 flex justify-end">
                              <button
                                type="button"
                                disabled={savingNote}
                                onClick={handleSaveNote}
                                className="pressable rounded-lg border border-border bg-surface px-3 py-1 text-xs font-medium text-ink hover:bg-surface-subtle disabled:opacity-50"
                              >
                                {savingNote ? t('saving') : t('drawerSaveNote')}
                              </button>
                            </div>
                          </div>
                        )}
                      </div>
                    </Tabs.Panel>

                    {/* EDIT TAB */}
                    <Tabs.Panel value="edit" className="flex min-h-0 flex-1 flex-col">
                      <div className="flex items-center justify-between border-b border-border bg-surface-subtle/30 px-6 py-2">
                        <div className="inline-flex rounded-lg border border-border bg-surface p-0.5 text-xs">
                          <button
                            type="button"
                            onClick={() => setEditMode('form')}
                            className={`rounded-md px-2.5 py-1 font-medium transition-colors ${
                              editMode === 'form'
                                ? 'bg-accent text-white'
                                : 'text-ink-muted hover:text-ink'
                            }`}
                          >
                            {t('drawerModeForm')}
                          </button>
                          <button
                            type="button"
                            onClick={() => setEditMode('raw')}
                            className={`inline-flex items-center gap-1 rounded-md px-2.5 py-1 font-medium transition-colors ${
                              editMode === 'raw'
                                ? 'bg-accent text-white'
                                : 'text-ink-muted hover:text-ink'
                            }`}
                          >
                            <Code2 className="h-3 w-3" />
                            {t('drawerModeRaw')}
                          </button>
                        </div>
                        <button
                          type="button"
                          disabled={saving}
                          onClick={handleSaveEdit}
                          className="pressable inline-flex items-center gap-1.5 rounded-lg bg-accent px-3.5 py-1.5 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
                        >
                          {saving ? (
                            <Loader2 className="h-3.5 w-3.5 animate-spin" />
                          ) : (
                            <Save className="h-3.5 w-3.5" />
                          )}
                          <span>{saving ? t('saving') : t('saveAndSync')}</span>
                        </button>
                      </div>

                      <div className="min-h-0 flex-1 space-y-4 overflow-y-auto px-6 py-5">
                        {editMode === 'form' ? (
                          <>
                            <div>
                              <label className="mb-1.5 block text-xs font-medium text-ink-secondary">
                                {t('drawerFieldName')}
                              </label>
                              <input
                                type="text"
                                value={eName}
                                onChange={(e) => setEName(e.target.value)}
                                className="w-full rounded-xl border border-border bg-surface px-3 py-2 text-sm text-ink focus:border-accent focus:outline-none"
                              />
                            </div>
                            <div>
                              <label className="mb-1.5 block text-xs font-medium text-ink-secondary">
                                {t('drawerFieldDesc')}
                              </label>
                              <input
                                type="text"
                                value={eDesc}
                                onChange={(e) => setEDesc(e.target.value)}
                                className="w-full rounded-xl border border-border bg-surface px-3 py-2 text-sm text-ink focus:border-accent focus:outline-none"
                              />
                            </div>
                            <div>
                              <label className="mb-1.5 block text-xs font-medium text-ink-secondary">
                                {t('drawerFieldBody')}
                              </label>
                              <textarea
                                rows={16}
                                value={eBody}
                                onChange={(e) => setEBody(e.target.value)}
                                className="w-full rounded-xl border border-border bg-surface px-3.5 py-2.5 font-mono text-[13px] leading-relaxed text-ink focus:border-accent focus:outline-none"
                              />
                            </div>
                          </>
                        ) : (
                          <textarea
                            rows={22}
                            value={eRaw}
                            onChange={(e) => setERaw(e.target.value)}
                            className="h-full min-h-[380px] w-full rounded-xl border border-border bg-surface px-3.5 py-2.5 font-mono text-[13px] leading-relaxed text-ink focus:border-accent focus:outline-none"
                          />
                        )}
                      </div>
                    </Tabs.Panel>

                    {/* 2-PANE IDE FILE EXPLORER TAB (handles 82+ files & ALL file types!) */}
                    <Tabs.Panel value="files" className="flex min-h-0 flex-1 overflow-hidden">
                      {/* Left Scrollable File List Pane */}
                      <div className="flex w-64 shrink-0 flex-col border-r border-border bg-surface-subtle/30">
                        <div className="flex items-center gap-1.5 border-b border-border p-2.5">
                          <div className="relative min-w-0 flex-1">
                            <Search className="pointer-events-none absolute top-1/2 left-2.5 h-3 w-3 -translate-y-1/2 text-ink-muted" />
                            <input
                              type="text"
                              value={fileQuery}
                              onChange={(e) => setFileQuery(e.target.value)}
                              placeholder={t('skillsFilterFilesPlaceholder', {
                                n: fileEntries.length,
                              })}
                              className="w-full rounded-lg border border-border bg-surface py-1 pr-2 pl-7 text-[11px] text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
                            />
                          </div>
                          <button
                            type="button"
                            onClick={() => {
                              setCreatingNewFile(true);
                              setSelectedFile(null);
                              setNewFilePath('references/notes.md');
                              setFileContent('# Reference\n\n');
                              setFilePreviewMode('edit');
                            }}
                            className="pressable shrink-0 rounded-lg border border-border bg-surface p-1.5 text-ink-secondary hover:bg-surface-subtle hover:text-ink"
                            title={t('drawerNewFileBtn')}
                            aria-label={t('drawerNewFileBtn')}
                          >
                            <FilePlus2 className="h-3.5 w-3.5" />
                          </button>
                        </div>

                        <div className="min-h-0 flex-1 overflow-y-auto p-1.5">
                          {fileEntries.length === 0 ? (
                            <div className="px-3 py-8 text-center text-[11px] text-ink-muted">
                              {t('drawerFilesEmpty')}
                            </div>
                          ) : filteredFiles.length === 0 ? (
                            <div className="px-3 py-8 text-center text-[11px] text-ink-muted">
                              {t('skillsNoMatch')}
                            </div>
                          ) : (
                            <div className="space-y-0.5">
                              {filteredFiles.map((entry) => {
                                const Icon = fileIconFor(entry.kind);
                                const active =
                                  !creatingNewFile && selectedFile?.path === entry.path;
                                const parts = entry.path.split('/');
                                const fileName = parts.pop() || entry.path;
                                const folder = parts.join('/');

                                return (
                                  <button
                                    key={entry.path}
                                    type="button"
                                    onClick={() =>
                                      editSkillId && selectResourceFile(editSkillId, entry)
                                    }
                                    className={`flex w-full items-start gap-2 rounded-lg px-2 py-1.5 text-left transition-colors ${
                                      active
                                        ? 'bg-accent-soft text-accent'
                                        : 'text-ink-secondary hover:bg-surface-subtle hover:text-ink'
                                    }`}
                                    title={entry.path}
                                  >
                                    <Icon
                                      className={`mt-0.5 h-3.5 w-3.5 shrink-0 ${
                                        active ? 'text-accent' : 'text-ink-muted'
                                      }`}
                                    />
                                    <div className="min-w-0 flex-1">
                                      <div className="truncate font-mono text-[11.5px] font-medium">
                                        {fileName}
                                      </div>
                                      <div className="flex items-center justify-between gap-2 text-[10px] opacity-70">
                                        <span className="truncate font-mono">
                                          {folder || '/'}
                                        </span>
                                        {entry.size_bytes > 0 && (
                                          <span className="shrink-0 tabular-nums">
                                            {formatBytes(entry.size_bytes)}
                                          </span>
                                        )}
                                      </div>
                                    </div>
                                  </button>
                                );
                              })}
                            </div>
                          )}
                        </div>
                      </div>

                      {/* Right Content Viewer / Editor Pane */}
                      <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden bg-surface">
                        {!selectedFile && !creatingNewFile ? (
                          <div className="flex flex-1 flex-col items-center justify-center p-6 text-center text-xs text-ink-muted">
                            <FolderOpen className="mb-2.5 h-8 w-8 opacity-40" />
                            <p>
                              {fileEntries.length === 0
                                ? t('drawerFilesEmpty')
                                : t('skillsFileSelectPrompt')}
                            </p>
                          </div>
                        ) : creatingNewFile ? (
                          <div className="flex min-h-0 flex-1 flex-col p-5">
                            <div className="mb-3 flex items-center gap-2">
                              <input
                                type="text"
                                autoFocus
                                value={newFilePath}
                                onChange={(e) => setNewFilePath(e.target.value)}
                                placeholder={t('drawerNewFilePlaceholder')}
                                className="min-w-0 flex-1 rounded-lg border border-border bg-surface px-3 py-1.5 font-mono text-xs text-ink focus:border-accent focus:outline-none"
                              />
                              <button
                                type="button"
                                disabled={saving || !newFilePath.trim()}
                                onClick={handleSaveResourceFile}
                                className="pressable inline-flex shrink-0 items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
                              >
                                <Save className="h-3.5 w-3.5" />
                                {t('saveAndSync')}
                              </button>
                            </div>
                            <textarea
                              value={fileContent}
                              onChange={(e) => setFileContent(e.target.value)}
                              className="min-h-0 flex-1 w-full rounded-xl border border-border bg-surface p-3.5 font-mono text-xs leading-relaxed text-ink focus:border-accent focus:outline-none"
                            />
                          </div>
                        ) : selectedFile ? (
                          <>
                            {/* Right Pane Header */}
                            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border px-5 py-2.5">
                              <div className="min-w-0 flex-1">
                                <div className="truncate font-mono text-xs font-semibold text-ink">
                                  {selectedFile.path}
                                </div>
                                {selectedFile.size_bytes > 0 && (
                                  <div className="text-[10px] text-ink-muted">
                                    {formatBytes(selectedFile.size_bytes)} · {selectedFile.kind}
                                  </div>
                                )}
                              </div>

                              <div className="flex shrink-0 items-center gap-1.5">
                                {selectedFile.kind === 'markdown' && (
                                  <div className="inline-flex rounded-lg border border-border bg-surface-subtle/50 p-0.5 text-[11px]">
                                    <button
                                      type="button"
                                      onClick={() => setFilePreviewMode('preview')}
                                      className={`inline-flex items-center gap-1 rounded-md px-2 py-0.5 font-medium ${
                                        filePreviewMode === 'preview'
                                          ? 'bg-surface text-ink shadow-xs'
                                          : 'text-ink-muted hover:text-ink'
                                      }`}
                                    >
                                      <Eye className="h-3 w-3" />
                                      {t('skillsFilePreviewTab')}
                                    </button>
                                    <button
                                      type="button"
                                      onClick={() => setFilePreviewMode('edit')}
                                      className={`inline-flex items-center gap-1 rounded-md px-2 py-0.5 font-medium ${
                                        filePreviewMode === 'edit'
                                          ? 'bg-surface text-ink shadow-xs'
                                          : 'text-ink-muted hover:text-ink'
                                      }`}
                                    >
                                      <Code2 className="h-3 w-3" />
                                      {t('skillsFileCodeTab')}
                                    </button>
                                  </div>
                                )}

                                <button
                                  type="button"
                                  onClick={() => copyAbsolutePath(selectedFile.path)}
                                  className="pressable rounded-lg border border-border p-1.5 text-ink-muted hover:bg-surface-subtle hover:text-ink"
                                  title={t('skillsFileCopyPath')}
                                  aria-label={t('skillsFileCopyPath')}
                                >
                                  <Copy className="h-3.5 w-3.5" />
                                </button>

                                {selectedFile.editable && (
                                  <button
                                    type="button"
                                    disabled={saving}
                                    onClick={handleSaveResourceFile}
                                    className="pressable inline-flex items-center gap-1 rounded-lg bg-accent px-2.5 py-1.5 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
                                  >
                                    <Save className="h-3.5 w-3.5" />
                                    {t('saveAndSync')}
                                  </button>
                                )}
                              </div>
                            </div>

                            {/* Right Pane Body */}
                            <div className="min-h-0 flex-1 overflow-y-auto p-5">
                              {selectedFile.kind === 'image' && editSkillId ? (
                                <div className="flex flex-col items-center justify-center rounded-2xl border border-border bg-surface-subtle/50 p-6">
                                  <img
                                    src={`/api/library/${encodeURIComponent(editSkillId)}/file?path=${encodeURIComponent(selectedFile.path)}`}
                                    alt={selectedFile.path}
                                    className="max-h-[60vh] max-w-full rounded-lg border border-border/50 object-contain shadow-sm"
                                  />
                                </div>
                              ) : selectedFile.kind === 'font' && editSkillId ? (
                                <FontPreviewCard
                                  skillId={editSkillId}
                                  filePath={selectedFile.path}
                                  sizeBytes={selectedFile.size_bytes}
                                />
                              ) : !selectedFile.editable ? (
                                <div className="flex flex-col items-center justify-center rounded-2xl border border-border bg-surface-subtle/40 px-6 py-12 text-center">
                                  <File className="mb-3 h-9 w-9 text-ink-muted opacity-60" />
                                  <div className="font-mono text-xs font-semibold text-ink">
                                    {selectedFile.path}
                                  </div>
                                  <div className="mt-1 text-xs text-ink-muted">
                                    {formatBytes(selectedFile.size_bytes)} ·{' '}
                                    {t('skillsFileBinaryDesc')}
                                  </div>
                                  <button
                                    type="button"
                                    onClick={() => copyAbsolutePath(selectedFile.path)}
                                    className="pressable mt-4 inline-flex items-center gap-1.5 rounded-xl border border-border bg-surface px-3.5 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle"
                                  >
                                    <Copy className="h-3.5 w-3.5" />
                                    {t('skillsFileCopyPath')}
                                  </button>
                                </div>
                              ) : loadingFile ? (
                                <div className="flex items-center justify-center py-12 text-xs text-ink-muted">
                                  <Loader2 className="mr-2 h-4 w-4 animate-spin" />
                                  {t('loading')}
                                </div>
                              ) : selectedFile.kind === 'markdown' &&
                                filePreviewMode === 'preview' ? (
                                <MarkdownView
                                  rawMarkdown={fileContent}
                                  showFrontmatterToggle={false}
                                />
                              ) : (
                                <textarea
                                  value={fileContent}
                                  onChange={(e) => setFileContent(e.target.value)}
                                  className="h-full min-h-[420px] w-full rounded-xl border border-border bg-surface p-3.5 font-mono text-xs leading-relaxed text-ink focus:border-accent focus:outline-none"
                                />
                              )}
                            </div>
                          </>
                        ) : null}
                      </div>
                    </Tabs.Panel>
                  </>
                )}
              </Tabs.Root>
            </div>
          )}
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
