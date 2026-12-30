import { useEffect, useMemo, useState } from 'react';
import { Dialog } from '@base-ui/react/dialog';
import { Menu } from '@base-ui/react/menu';
import {
  ArrowLeft,
  ArrowUpCircle,
  Check,
  ChevronDown,
  ChevronRight,
  FolderInput,
  Layers,
  Loader2,
  Pencil,
  Plus,
  RefreshCw,
  Save,
  Search,
  SlidersHorizontal,
  Terminal,
  Trash2,
  X,
  Zap,
} from 'lucide-react';
import type {
  Layer1Scene,
  Layer1SceneMember,
  LibrarySkill,
  SceneMemberPlacementMode,
  ScenePreviewData,
} from '../types/api';
import {
  apiRequest,
  getSyncError,
  triggerAutoSync,
  type SyncResultFields,
} from '../lib/api';
import { useI18n } from '../i18n/translations';
import { useToast } from '../components/ui/ToastProvider';
import { ToggleSwitch } from '../components/ui/ToggleSwitch';
import { MarkdownView } from '../components/ui/MarkdownView';
import { DeleteSceneModal } from '../components/DeleteSceneModal';

interface SceneDetailViewProps {
  scene: Layer1Scene;
  library: LibrarySkill[];
  globalForceSceneSubdir?: boolean;
  onBack: () => void;
  onMutated: () => Promise<void>;
  onToggleSceneEnabled: (sceneId: string, next: boolean) => Promise<void>;
  onToggleMemberEnabled: (
    sceneId: string,
    skillId: string,
    next: boolean,
  ) => Promise<void>;
  onUpdateSceneSkills: (scene: Layer1Scene) => Promise<void>;
  onUpdateSingleSkill: (skillId: string) => Promise<void>;
  onOpenSkill: (skillId: string, initialTab?: 'read' | 'edit' | 'files') => void;
}

export function SceneDetailView({
  scene,
  library,
  globalForceSceneSubdir = false,
  onBack,
  onMutated,
  onToggleSceneEnabled,
  onToggleMemberEnabled,
  onUpdateSceneSkills,
  onUpdateSingleSkill,
  onOpenSkill,
}: SceneDetailViewProps) {
  const { t } = useI18n();
  const { notify } = useToast();

  const [descDraft, setDescDraft] = useState(scene.description || '');
  const [notForDraft, setNotForDraft] = useState(scene.not_for || '');
  const [saving, setSaving] = useState(false);

  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [preview, setPreview] = useState<ScenePreviewData | null>(null);
  const [loadingPreview, setLoadingPreview] = useState(false);

  // Add Skills modal
  const [addOpen, setAddOpen] = useState(false);
  const [addSearch, setAddSearch] = useState('');
  const [selectedToAdd, setSelectedToAdd] = useState<Set<string>>(new Set());
  const [addingSkills, setAddingSkills] = useState(false);

  // Delete Scene modal
  const [deleteOpen, setDeleteOpen] = useState(false);

  // Member Trigger & Scene Note modal
  const [editingMember, setEditingMember] = useState<Layer1SceneMember | null>(null);
  const [memberUseWhenDraft, setMemberUseWhenDraft] = useState('');
  const [memberNoteDraft, setMemberNoteDraft] = useState('');
  const [memberRoleDraft, setMemberRoleDraft] = useState('');
  const [savingMemberRules, setSavingMemberRules] = useState(false);

  // Busy states
  const [busySceneToggle, setBusySceneToggle] = useState(false);
  const [busyForceSubdir, setBusyForceSubdir] = useState(false);
  const [busyMemberToggles, setBusyMemberToggles] = useState<Set<string>>(new Set());
  const [busyMemberPlacements, setBusyMemberPlacements] = useState<Set<string>>(new Set());
  const [updatingScene, setUpdatingScene] = useState(false);
  const [updatingMemberIds, setUpdatingMemberIds] = useState<Set<string>>(new Set());

  useEffect(() => {
    setDescDraft(scene.description || '');
    setNotForDraft(scene.not_for || '');
    setPreview(null);
  }, [scene.scene_id, scene.description, scene.not_for]);

  const dirty =
    descDraft.trim() !== (scene.description || '').trim() ||
    notForDraft.trim() !== (scene.not_for || '').trim();

  const availableToAdd = useMemo(() => {
    const existing = new Set(scene.members.map((m) => m.id));
    const q = addSearch.trim().toLowerCase();
    return library.filter((sk) => {
      if (existing.has(sk.id)) return false;
      if (!q) return true;
      return (
        sk.id.toLowerCase().includes(q) ||
        sk.name.toLowerCase().includes(q) ||
        sk.description.toLowerCase().includes(q)
      );
    });
  }, [scene.members, addSearch, library]);

  async function loadPreview() {
    setLoadingPreview(true);
    try {
      const res = await apiRequest<ScenePreviewData>(
        `/api/scenes/${encodeURIComponent(scene.scene_id)}/preview`,
      );
      setPreview(res.data ?? null);
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setLoadingPreview(false);
    }
  }

  async function handleSave() {
    setSaving(true);
    try {
      await apiRequest(`/api/scenes/${encodeURIComponent(scene.scene_id)}`, {
        method: 'PUT',
        body: {
          description: descDraft.trim(),
          not_for: notForDraft.trim() || undefined,
          clear_not_for: notForDraft.trim().length === 0,
        },
      });
      const syncError = await triggerAutoSync();
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('scenesSavedToast'), 'success');
      }
      await onMutated();
      if (advancedOpen) loadPreview();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSaving(false);
    }
  }

  async function handleSetSceneForceSubdir(next: boolean | null) {
    setBusyForceSubdir(true);
    try {
      const res = await apiRequest<SyncResultFields>(
        `/api/scenes/${encodeURIComponent(scene.scene_id)}/force-subdir`,
        {
          method: 'PUT',
          body: {
            force_subdir: next,
            auto_sync: true,
          },
        },
      );
      const syncError = getSyncError(res);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('sceneSubdirPolicySavedToast'), 'success');
      }
      await onMutated();
      if (advancedOpen) loadPreview();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setBusyForceSubdir(false);
    }
  }

  async function handleSetMemberPlacement(
    skillId: string,
    mode: SceneMemberPlacementMode,
  ) {
    setBusyMemberPlacements((prev) => new Set(prev).add(skillId));
    try {
      const res = await apiRequest<SyncResultFields>(
        `/api/scenes/${encodeURIComponent(scene.scene_id)}/skills/${encodeURIComponent(skillId)}/placement`,
        {
          method: 'PUT',
          body: {
            mode,
            auto_sync: true,
          },
        },
      );
      const syncError = getSyncError(res);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('sceneMemberPlacementSavedToast'), 'success');
      }
      await onMutated();
      if (advancedOpen) loadPreview();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setBusyMemberPlacements((prev) => {
        const next = new Set(prev);
        next.delete(skillId);
        return next;
      });
    }
  }

  async function handleRemoveMember(skillId: string) {
    try {
      await apiRequest(
        `/api/scenes/${encodeURIComponent(scene.scene_id)}/skills/${encodeURIComponent(skillId)}`,
        { method: 'DELETE' },
      );
      const syncError = await triggerAutoSync();
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('scenesRemovedMemberToast'), 'success');
      }
      await onMutated();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    }
  }

  function openMemberRules(member: Layer1SceneMember) {
    setEditingMember(member);
    setMemberUseWhenDraft(member.use_when || '');
    setMemberNoteDraft(member.note || '');
    setMemberRoleDraft(member.role || '');
  }

  async function handleSaveMemberRules() {
    if (!editingMember) return;
    setSavingMemberRules(true);
    try {
      const useWhen = memberUseWhenDraft.trim();
      const note = memberNoteDraft.trim();
      const role = memberRoleDraft.trim();
      const res = await apiRequest<SyncResultFields>(
        `/api/scenes/${encodeURIComponent(scene.scene_id)}/skills/${encodeURIComponent(editingMember.id)}`,
        {
          method: 'PUT',
          body: {
            use_when: useWhen || undefined,
            clear_use_when: useWhen.length === 0,
            note: note || undefined,
            clear_note: note.length === 0,
            role: role || undefined,
            clear_role: role.length === 0,
            auto_sync: true,
          },
        },
      );
      const syncError = getSyncError(res);
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('sceneMemberRulesSavedToast'), 'success');
      }
      setEditingMember(null);
      await onMutated();
      if (advancedOpen) loadPreview();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setSavingMemberRules(false);
    }
  }

  async function handleAddSelected() {
    if (selectedToAdd.size === 0) return;
    setAddingSkills(true);
    try {
      const ids = Array.from(selectedToAdd);
      for (const skillId of ids) {
        await apiRequest(
          `/api/scenes/${encodeURIComponent(scene.scene_id)}/skills`,
          {
            method: 'POST',
            body: {
              skill_id: skillId,
              mount: 'auto',
            },
          },
        );
      }
      const syncError = await triggerAutoSync();
      if (syncError) {
        notify(t('syncAutoFailedToast', { error: syncError }), 'error');
      } else {
        notify(t('scenesAddedMembersToast', { n: ids.length }), 'success');
      }
      setAddOpen(false);
      setSelectedToAdd(new Set());
      setAddSearch('');
      await onMutated();
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setAddingSkills(false);
    }
  }

  return (
    <div className="mx-auto w-full max-w-[1680px] space-y-5 pb-12">
      {/* Top Breadcrumb + Primary Actions */}
      <div className="flex flex-wrap items-center justify-between gap-4">
        <div className="flex min-w-0 items-center gap-3">
          <button
            type="button"
            onClick={onBack}
            className="pressable inline-flex items-center gap-1.5 rounded-xl border border-border bg-surface px-3 py-1.5 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink"
          >
            <ArrowLeft className="h-3.5 w-3.5" />
            <span>{t('backToWorkbench')}</span>
          </button>

          <div className="flex min-w-0 items-center gap-2.5">
            <span className="flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-accent">
              <Layers className="h-4 w-4" />
            </span>
            <h1 className="truncate text-xl font-semibold tracking-tight text-ink">
              {scene.scene_id}
            </h1>
            <span
              className={`rounded-full px-2 py-0.5 text-[11px] font-medium ${
                scene.enabled
                  ? 'bg-emerald-500/12 text-emerald-600 dark:text-emerald-400'
                  : 'bg-surface-subtle text-ink-muted'
              }`}
            >
              {scene.enabled ? t('enabledBadge') : t('disabledBadge')}
            </span>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2.5">
          {/* Scene Enable Switch */}
          <div className="inline-flex items-center gap-2 rounded-xl border border-border bg-surface px-3 py-1.5">
            <span className="text-xs font-medium text-ink-secondary">
              {t('skillsLayer1Label')}
            </span>
            <ToggleSwitch
              size="sm"
              checked={scene.enabled}
              disabled={busySceneToggle}
              onCheckedChange={async (val) => {
                setBusySceneToggle(true);
                try {
                  await onToggleSceneEnabled(scene.scene_id, val);
                } finally {
                  setBusySceneToggle(false);
                }
              }}
              ariaLabel={`${t('layer1TurnOff')}: ${scene.scene_id}`}
            />
          </div>

          {scene.updatable_skill_ids.length > 0 && (
            <button
              type="button"
              disabled={updatingScene}
              onClick={async () => {
                setUpdatingScene(true);
                try {
                  await onUpdateSceneSkills(scene);
                } finally {
                  setUpdatingScene(false);
                }
              }}
              className={`pressable inline-flex items-center gap-1.5 rounded-xl px-3.5 py-2 text-xs font-medium disabled:opacity-60 ${
                scene.outdated_count > 0
                  ? 'bg-amber-500 text-white hover:bg-amber-600'
                  : 'border border-border bg-surface text-ink-secondary hover:bg-surface-subtle hover:text-ink'
              }`}
            >
              {updatingScene ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : scene.outdated_count > 0 ? (
                <ArrowUpCircle className="h-3.5 w-3.5" />
              ) : (
                <RefreshCw className="h-3.5 w-3.5" />
              )}
              <span>
                {scene.outdated_count > 0
                  ? t('sceneUpdateCountBtn', { n: scene.outdated_count })
                  : t('sceneUpdateAllBtn')}
              </span>
            </button>
          )}

          <button
            type="button"
            onClick={() => {
              setSelectedToAdd(new Set());
              setAddSearch('');
              setAddOpen(true);
            }}
            className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-3.5 py-2 text-xs font-medium text-white hover:bg-accent-hover"
          >
            <Plus className="h-3.5 w-3.5" />
            {t('scenesAddSkillsBtn')}
          </button>

          <button
            type="button"
            onClick={() => setDeleteOpen(true)}
            className="pressable inline-flex items-center gap-1.5 rounded-xl border border-border bg-surface px-3 py-2 text-xs font-medium text-ink-secondary hover:border-rose-300 hover:bg-rose-50 hover:text-rose-600 dark:hover:bg-rose-950/30 dark:hover:text-rose-400"
          >
            <Trash2 className="h-3.5 w-3.5" />
            {t('scenesDeleteBtn')}
          </button>
        </div>
      </div>

      {/* Disabled Scene Notice */}
      {!scene.enabled && (
        <div className="rounded-2xl border border-border bg-surface-subtle/70 px-4 py-2.5 text-xs text-ink-secondary">
          {t('sceneDisabledNotice')}
        </div>
      )}

      {/* Scene Trigger Description Editor */}
      <div className="rounded-2xl border border-border bg-surface p-5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <label className="text-xs font-semibold text-ink-secondary">
            {t('scenesDescLabel')}
          </label>
          {dirty && (
            <button
              type="button"
              disabled={saving}
              onClick={handleSave}
              className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-3.5 py-1.5 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
            >
              {saving ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <Save className="h-3.5 w-3.5" />
              )}
              {t('saveAndSync')}
            </button>
          )}
        </div>
        <textarea
          rows={2}
          value={descDraft}
          onChange={(e) => setDescDraft(e.target.value)}
          placeholder={t('scenesDescPlaceholder')}
          className="mt-2 w-full resize-none rounded-xl border border-border bg-surface px-3.5 py-2 text-sm leading-relaxed text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
        />

        {/* Scene-Level Subdirectory Placement Policy */}
        <div className="mt-4 flex flex-wrap items-center justify-between gap-3 border-t border-border/70 pt-3.5">
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-1.5 text-xs font-semibold text-ink-secondary">
              <FolderInput className="h-3.5 w-3.5 text-accent" />
              <span>{t('sceneSubdirPolicyLabel')}</span>
            </div>
            <p className="mt-0.5 text-[11px] leading-relaxed text-ink-muted">
              {(scene.effective_force_subdir ??
              (scene.force_subdir ?? globalForceSceneSubdir))
                ? t('sceneSubdirHintForced', { scene: scene.scene_id })
                : t('sceneSubdirHintAuto', { scene: scene.scene_id })}
            </p>
          </div>

          <div className="flex shrink-0 items-center gap-0.5 rounded-xl border border-border bg-surface-subtle/60 p-0.5 text-xs">
            {(
              [
                [
                  'inherit',
                  null,
                  `${t('sceneSubdirFollowGlobal')} (${globalForceSceneSubdir ? t('sceneSubdirForce') : t('sceneSubdirAuto')})`,
                ],
                ['auto', false, t('sceneSubdirAuto')],
                ['force', true, t('sceneSubdirForce')],
              ] as [string, boolean | null, string][]
            ).map(([key, val, label]) => {
              const currentVal = scene.force_subdir ?? null;
              const active = currentVal === val;
              return (
                <button
                  key={key}
                  type="button"
                  disabled={busyForceSubdir}
                  onClick={() => handleSetSceneForceSubdir(val)}
                  className={`rounded-lg px-2.5 py-1 text-[11px] font-medium transition-colors disabled:opacity-50 ${
                    active
                      ? 'bg-accent text-white'
                      : 'text-ink-muted hover:bg-surface hover:text-ink'
                  }`}
                >
                  {label}
                </button>
              );
            })}
          </div>
        </div>
      </div>

      {/* Included Skills Full-Width High-Density Card Grid (with Per-Member ON/OFF Switches!) */}
      <section className="space-y-3">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <h2 className="text-sm font-semibold text-ink">
              {t('scenesMembersHeading')}
            </h2>
            <span className="rounded-full bg-surface-subtle px-2 py-0.5 font-mono text-[11px] text-ink-muted tabular-nums">
              {t('sceneMembersEnabledRatio', {
                enabled: scene.enabled_member_count,
                total: scene.member_count,
              })}
            </span>
          </div>
        </div>

        {scene.members.length === 0 ? (
          <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-border-strong bg-surface/60 px-6 py-12 text-center">
            <p className="text-xs text-ink-muted">{t('scenesEmptyMembers')}</p>
            <button
              type="button"
              onClick={() => {
                setSelectedToAdd(new Set());
                setAddSearch('');
                setAddOpen(true);
              }}
              className="pressable mt-4 inline-flex items-center gap-1.5 rounded-xl bg-accent px-4 py-2 text-xs font-medium text-white hover:bg-accent-hover"
            >
              <Plus className="h-3.5 w-3.5" />
              {t('scenesAddSkillsBtn')}
            </button>
          </div>
        ) : (
          <div className="grid grid-cols-[repeat(auto-fill,minmax(290px,1fr))] gap-3.5">
            {scene.members.map((m) => {
              const isUpdating = updatingMemberIds.has(m.id);
              const canUpdate =
                m.source_type === 'git' || m.source_type === 'local';

              return (
                <div
                  key={m.id}
                  onClick={() => onOpenSkill(m.id, 'read')}
                  className={`group flex cursor-pointer flex-col justify-between rounded-2xl border bg-surface p-4 transition-all hover:border-border-strong ${
                    m.enabled
                      ? 'border-border'
                      : 'border-border/70 opacity-70 hover:opacity-100'
                  }`}
                >
                  <div>
                    <div className="flex items-start justify-between gap-2.5">
                      <div className="flex min-w-0 items-center gap-1.5">
                        <span className="min-w-0 truncate text-sm font-semibold text-ink group-hover:text-accent">
                          {m.name || m.id}
                        </span>
                        {m.has_scripts && (
                          <span className="inline-flex shrink-0 items-center gap-0.5 rounded bg-amber-500/12 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300">
                            <Terminal className="h-2.5 w-2.5" />
                            {t('sceneMemberScriptBadge')}
                          </span>
                        )}
                      </div>
                      <div
                        className="shrink-0"
                        onClick={(e) => e.stopPropagation()}
                      >
                        <ToggleSwitch
                          size="sm"
                          checked={m.enabled}
                          disabled={busyMemberToggles.has(m.id)}
                          onCheckedChange={async (val) => {
                            setBusyMemberToggles((prev) => new Set(prev).add(m.id));
                            try {
                              await onToggleMemberEnabled(scene.scene_id, m.id, val);
                            } finally {
                              setBusyMemberToggles((prev) => {
                                const next = new Set(prev);
                                next.delete(m.id);
                                return next;
                              });
                            }
                          }}
                          ariaLabel={`${t('skillsLayer1Label')}: ${m.name || m.id}`}
                        />
                      </div>
                    </div>

                    <p className="mt-2 line-clamp-2 text-xs leading-relaxed text-ink-muted">
                      {m.description || t('skillsNoDesc')}
                    </p>

                    {(m.use_when || m.note || m.role) && (
                      <button
                        type="button"
                        onClick={(e) => {
                          e.stopPropagation();
                          openMemberRules(m);
                        }}
                        title={[
                          m.role ? `[${m.role}]` : '',
                          m.use_when || '',
                          m.note || '',
                        ]
                          .filter(Boolean)
                          .join(' · ')}
                        className="mt-2 flex w-full items-center gap-1.5 rounded-lg bg-accent-soft/50 px-2 py-1 text-left text-[11px] text-accent transition-colors hover:bg-accent-soft"
                      >
                        <SlidersHorizontal className="h-3 w-3 shrink-0" />
                        <span className="min-w-0 flex-1 truncate">
                          {m.use_when || m.note || m.role}
                        </span>
                      </button>
                    )}
                  </div>

                  {/* Card Footer: Status Tag + Quick Buttons */}
                  <div
                    className="mt-3.5 flex items-center justify-between gap-2 border-t border-border/70 pt-2.5 text-[11px]"
                    onClick={(e) => e.stopPropagation()}
                  >
                    <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                      {m.also_in_layer1 && (
                        <span className="inline-flex items-center gap-0.5 rounded bg-accent-soft px-1.5 py-0.5 font-medium text-accent">
                          <Zap className="h-2.5 w-2.5" />
                          {t('scenesMemberAlsoLayer1')}
                        </span>
                      )}
                      {!m.also_in_layer1 &&
                        (m.has_scripts ||
                          m.placement_mode === 'stub' ||
                          m.placement_mode === 'force_subdir') && (
                          <Menu.Root>
                            <Menu.Trigger
                              disabled={busyMemberPlacements.has(m.id)}
                              className={`inline-flex cursor-pointer items-center gap-0.5 rounded px-1.5 py-0.5 font-medium transition-colors disabled:opacity-50 ${
                                m.resolved_placement === 'subdir'
                                  ? 'bg-emerald-500/12 text-emerald-700 hover:bg-emerald-500/20 dark:text-emerald-300'
                                  : 'bg-amber-500/12 text-amber-700 hover:bg-amber-500/20 dark:text-amber-300'
                              }`}
                            >
                              {busyMemberPlacements.has(m.id) ? (
                                <Loader2 className="h-2.5 w-2.5 animate-spin" />
                              ) : (
                                <FolderInput className="h-2.5 w-2.5" />
                              )}
                              <span>
                                {m.resolved_placement === 'subdir'
                                  ? t('sceneMemberPlacedSubdir')
                                  : t('sceneMemberPlacedStub')}
                              </span>
                              <ChevronDown className="h-2.5 w-2.5 opacity-70" />
                            </Menu.Trigger>
                            <Menu.Portal>
                              <Menu.Positioner
                                side="top"
                                sideOffset={6}
                                align="start"
                                className="z-50"
                              >
                                <Menu.Popup className="base-popup min-w-[178px] rounded-xl border border-border bg-surface p-1 text-xs shadow-xl">
                                  {(
                                    [
                                      ['auto', t('sceneMemberPlacementFollow')],
                                      [
                                        'force_subdir',
                                        t('sceneMemberPlacementForceSubdir'),
                                      ],
                                      ['stub', t('sceneMemberPlacementStub')],
                                    ] as [SceneMemberPlacementMode, string][]
                                  ).map(([modeKey, modeLabel]) => {
                                    const active =
                                      (m.placement_mode ?? 'auto') === modeKey;
                                    return (
                                      <Menu.Item
                                        key={modeKey}
                                        onClick={() =>
                                          handleSetMemberPlacement(m.id, modeKey)
                                        }
                                        className={`flex cursor-pointer items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 outline-none data-[highlighted]:bg-surface-subtle ${
                                          active
                                            ? 'font-semibold text-accent'
                                            : 'text-ink-secondary'
                                        }`}
                                      >
                                        <span>{modeLabel}</span>
                                        {active && (
                                          <Check className="h-3 w-3 shrink-0 text-accent" />
                                        )}
                                      </Menu.Item>
                                    );
                                  })}
                                </Menu.Popup>
                              </Menu.Positioner>
                            </Menu.Portal>
                          </Menu.Root>
                        )}
                      {m.is_exclusive ? (
                        <span className="rounded bg-surface-subtle px-1.5 py-0.5 text-ink-muted">
                          {t('scenesMemberExclusive')}
                        </span>
                      ) : (
                        !m.also_in_layer1 && (
                          <span className="rounded bg-surface-subtle px-1.5 py-0.5 text-ink-muted">
                            {t('scenesMemberShared')}
                          </span>
                        )
                      )}
                    </div>

                    <div className="flex shrink-0 items-center gap-1">
                      {canUpdate &&
                        (m.update_available ? (
                          <button
                            type="button"
                            disabled={isUpdating}
                            onClick={async () => {
                              setUpdatingMemberIds((prev) => new Set(prev).add(m.id));
                              try {
                                await onUpdateSingleSkill(m.id);
                              } finally {
                                setUpdatingMemberIds((prev) => {
                                  const next = new Set(prev);
                                  next.delete(m.id);
                                  return next;
                                });
                              }
                            }}
                            className="pressable inline-flex items-center gap-1 rounded-lg bg-amber-500 px-2 py-1 text-[11px] font-medium text-white hover:bg-amber-600"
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
                            onClick={async () => {
                              setUpdatingMemberIds((prev) => new Set(prev).add(m.id));
                              try {
                                await onUpdateSingleSkill(m.id);
                              } finally {
                                setUpdatingMemberIds((prev) => {
                                  const next = new Set(prev);
                                  next.delete(m.id);
                                  return next;
                                });
                              }
                            }}
                            className="pressable rounded-lg p-1.5 text-ink-muted hover:bg-surface-subtle hover:text-ink"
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
                        onClick={() => openMemberRules(m)}
                        className={`pressable rounded-lg p-1.5 transition-colors ${
                          m.use_when || m.note || m.role
                            ? 'bg-accent-soft/60 text-accent hover:bg-accent-soft'
                            : 'text-ink-muted hover:bg-surface-subtle hover:text-ink'
                        }`}
                        title={t('sceneMemberRulesBtn')}
                        aria-label={t('sceneMemberRulesBtn')}
                      >
                        <SlidersHorizontal className="h-3.5 w-3.5" />
                      </button>

                      <button
                        type="button"
                        onClick={() => onOpenSkill(m.id, 'edit')}
                        className="pressable rounded-lg p-1.5 text-ink-muted hover:bg-surface-subtle hover:text-ink"
                        title={t('edit')}
                        aria-label={t('edit')}
                      >
                        <Pencil className="h-3.5 w-3.5" />
                      </button>

                      <button
                        type="button"
                        onClick={() => handleRemoveMember(m.id)}
                        className="pressable rounded-lg p-1.5 text-ink-muted hover:bg-rose-50 hover:text-rose-600 dark:hover:bg-rose-950/30 dark:hover:text-rose-400"
                        title={t('remove')}
                        aria-label={t('remove')}
                      >
                        <X className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </section>

      {/* Collapsible Advanced & Compiled Preview */}
      <div className="rounded-2xl border border-border bg-surface">
        <button
          type="button"
          onClick={() => {
            const next = !advancedOpen;
            setAdvancedOpen(next);
            if (next && !preview) loadPreview();
          }}
          className="flex w-full items-center gap-2 px-5 py-3.5 text-left text-xs font-semibold text-ink-secondary hover:text-ink"
        >
          {advancedOpen ? (
            <ChevronDown className="h-4 w-4" />
          ) : (
            <ChevronRight className="h-4 w-4" />
          )}
          <span>{t('scenesAdvancedToggle')}</span>
        </button>

        {advancedOpen && (
          <div className="space-y-5 border-t border-border px-5 py-5">
            <div>
              <label className="mb-1.5 block text-xs font-medium text-ink-secondary">
                {t('scenesNotForLabel')}
              </label>
              <input
                type="text"
                value={notForDraft}
                onChange={(e) => setNotForDraft(e.target.value)}
                placeholder={t('scenesNotForPlaceholder')}
                className="w-full rounded-xl border border-border bg-surface px-3.5 py-2 text-xs text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
              />
            </div>

            {dirty && (
              <div className="flex justify-end">
                <button
                  type="button"
                  disabled={saving}
                  onClick={handleSave}
                  className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-4 py-2 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
                >
                  <Save className="h-3.5 w-3.5" />
                  {t('saveAndSync')}
                </button>
              </div>
            )}

            <div className="border-t border-border pt-4">
              <div className="mb-3 flex items-center justify-between">
                <span className="text-xs font-semibold text-ink-secondary">
                  {t('scenesPreviewHeading')}
                </span>
                <button
                  type="button"
                  disabled={loadingPreview}
                  onClick={loadPreview}
                  className="inline-flex items-center gap-1 rounded-lg border border-border px-2.5 py-1 text-[11px] font-medium text-ink-secondary hover:bg-surface-subtle"
                >
                  <RefreshCw
                    className={`h-3 w-3 ${loadingPreview ? 'animate-spin' : ''}`}
                  />
                  {t('scenesLoadPreview')}
                </button>
              </div>

              {loadingPreview ? (
                <div className="flex items-center justify-center py-8 text-xs text-ink-muted">
                  <Loader2 className="mr-2 h-4 w-4 animate-spin" />
                  {t('loading')}
                </div>
              ) : preview ? (
                <div className="max-h-96 overflow-y-auto rounded-xl border border-border bg-surface-subtle/40 p-4">
                  <MarkdownView rawMarkdown={preview.rendered_skill_md} />
                </div>
              ) : null}
            </div>
          </div>
        )}
      </div>

      {/* Add Skills Multi-Select Modal */}
      <Dialog.Root open={addOpen} onOpenChange={setAddOpen}>
        <Dialog.Portal>
          <Dialog.Backdrop className="base-modal-backdrop fixed inset-0 z-40 bg-black/35 backdrop-blur-[2px]" />
          <Dialog.Popup className="base-modal-popup fixed top-1/2 left-1/2 z-50 flex max-h-[80vh] w-[min(540px,92vw)] -translate-x-1/2 -translate-y-1/2 flex-col rounded-2xl border border-border bg-surface shadow-2xl outline-none">
            <div className="flex items-center justify-between border-b border-border px-6 py-4">
              <Dialog.Title className="text-base font-semibold text-ink">
                {t('scenesAddSkillsTitle', { scene: scene.scene_id })}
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
                  value={addSearch}
                  onChange={(e) => setAddSearch(e.target.value)}
                  placeholder={t('scenesAddSkillsSearch')}
                  className="w-full rounded-xl border border-border bg-surface py-1.5 pr-3 pl-9 text-xs text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
                />
              </div>
            </div>

            <div className="min-h-0 flex-1 divide-y divide-border overflow-y-auto px-2 py-1">
              {availableToAdd.length === 0 ? (
                <div className="py-10 text-center text-xs text-ink-muted">
                  {t('skillsNoMatch')}
                </div>
              ) : (
                availableToAdd.map((sk) => {
                  const checked = selectedToAdd.has(sk.id);
                  return (
                    <button
                      key={sk.id}
                      type="button"
                      onClick={() =>
                        setSelectedToAdd((prev) => {
                          const next = new Set(prev);
                          if (next.has(sk.id)) next.delete(sk.id);
                          else next.add(sk.id);
                          return next;
                        })
                      }
                      className="flex w-full items-start gap-3 rounded-xl px-4 py-2.5 text-left hover:bg-surface-subtle"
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
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="text-xs font-semibold text-ink">
                            {sk.name || sk.id}
                          </span>
                          {sk.mounts.scenes.map((ref) => (
                            <span
                              key={`${ref.scope}-${ref.scene_id}`}
                              className="rounded bg-surface-subtle px-1.5 py-0.5 text-[10px] text-ink-muted"
                            >
                              {ref.scene_id}
                            </span>
                          ))}
                        </div>
                        <p className="mt-0.5 line-clamp-1 text-[11px] text-ink-muted">
                          {sk.description || t('skillsNoDesc')}
                        </p>
                      </div>
                    </button>
                  );
                })
              )}
            </div>

            <div className="flex justify-end gap-2 border-t border-border px-6 py-3.5">
              <button
                type="button"
                onClick={() => setAddOpen(false)}
                className="rounded-xl border border-border px-4 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle"
              >
                {t('cancel')}
              </button>
              <button
                type="button"
                disabled={addingSkills || selectedToAdd.size === 0}
                onClick={handleAddSelected}
                className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-4 py-2 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
              >
                {addingSkills && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                {t('scenesAddSkillsConfirm', { n: selectedToAdd.size })}
              </button>
            </div>
          </Dialog.Popup>
        </Dialog.Portal>
      </Dialog.Root>

      {/* Member Trigger & Scene Override Note Modal */}
      <Dialog.Root
        open={editingMember !== null}
        onOpenChange={(open) => {
          if (!open && !savingMemberRules) setEditingMember(null);
        }}
      >
        <Dialog.Portal>
          <Dialog.Backdrop className="base-modal-backdrop fixed inset-0 z-40 bg-black/35 backdrop-blur-[2px]" />
          <Dialog.Popup className="base-modal-popup overscroll-contain fixed top-1/2 left-1/2 z-50 flex max-h-[85vh] w-[min(560px,92vw)] -translate-x-1/2 -translate-y-1/2 flex-col rounded-2xl border border-border bg-surface shadow-2xl outline-none">
            <div className="flex items-start justify-between gap-3 border-b border-border px-6 py-4">
              <div className="min-w-0">
                <Dialog.Title className="truncate text-base font-semibold text-ink">
                  {t('sceneMemberRulesTitle', {
                    skill: editingMember?.name || editingMember?.id || '',
                  })}
                </Dialog.Title>
                <p className="mt-0.5 text-xs text-ink-muted">
                  {t('sceneMemberRulesSubtitle', { scene: scene.scene_id })}
                </p>
              </div>
              <Dialog.Close
                aria-label={t('close')}
                className="rounded-lg p-1 text-ink-muted hover:bg-surface-subtle hover:text-ink"
              >
                <X className="h-4 w-4" />
              </Dialog.Close>
            </div>

            <form
              onSubmit={(e) => {
                e.preventDefault();
                void handleSaveMemberRules();
              }}
              className="flex min-h-0 flex-1 flex-col"
            >
              <div className="space-y-4 overflow-y-auto px-6 py-5">
                <div>
                  <label
                    htmlFor="scene-member-use-when"
                    className="mb-1.5 block text-xs font-semibold text-ink-secondary"
                  >
                    {t('sceneMemberUseWhenLabel')}
                  </label>
                  <textarea
                    id="scene-member-use-when"
                    rows={2}
                    autoFocus
                    value={memberUseWhenDraft}
                    onChange={(e) => setMemberUseWhenDraft(e.target.value)}
                    placeholder={t('sceneMemberUseWhenPlaceholder')}
                    className="w-full resize-none rounded-xl border border-border bg-surface px-3.5 py-2 text-xs leading-relaxed text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
                  />
                </div>

                <div>
                  <label
                    htmlFor="scene-member-note"
                    className="mb-1.5 block text-xs font-semibold text-ink-secondary"
                  >
                    {t('sceneMemberNoteLabel')}
                  </label>
                  <textarea
                    id="scene-member-note"
                    rows={2}
                    value={memberNoteDraft}
                    onChange={(e) => setMemberNoteDraft(e.target.value)}
                    placeholder={t('sceneMemberNotePlaceholder')}
                    className="w-full resize-none rounded-xl border border-border bg-surface px-3.5 py-2 text-xs leading-relaxed text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
                  />
                </div>

                <div>
                  <label
                    htmlFor="scene-member-role"
                    className="mb-1.5 block text-xs font-semibold text-ink-secondary"
                  >
                    {t('sceneMemberRoleLabel')}
                  </label>
                  <input
                    id="scene-member-role"
                    type="text"
                    value={memberRoleDraft}
                    onChange={(e) => setMemberRoleDraft(e.target.value)}
                    placeholder={t('sceneMemberRolePlaceholder')}
                    className="w-full rounded-xl border border-border bg-surface px-3.5 py-2 text-xs text-ink placeholder:text-ink-muted focus:border-accent focus:outline-none"
                  />
                </div>
              </div>

              <div className="flex items-center justify-between gap-2 border-t border-border px-6 py-3.5">
                <button
                  type="button"
                  disabled={
                    savingMemberRules ||
                    (!memberUseWhenDraft && !memberNoteDraft && !memberRoleDraft)
                  }
                  onClick={() => {
                    setMemberUseWhenDraft('');
                    setMemberNoteDraft('');
                    setMemberRoleDraft('');
                  }}
                  className="rounded-xl px-3 py-2 text-xs font-medium text-ink-muted hover:bg-surface-subtle hover:text-ink disabled:opacity-40"
                >
                  {t('sceneMemberRulesClearBtn')}
                </button>
                <div className="flex items-center gap-2">
                  <button
                    type="button"
                    disabled={savingMemberRules}
                    onClick={() => setEditingMember(null)}
                    className="rounded-xl border border-border px-4 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle disabled:opacity-50"
                  >
                    {t('cancel')}
                  </button>
                  <button
                    type="submit"
                    disabled={savingMemberRules}
                    className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-4 py-2 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50"
                  >
                    {savingMemberRules ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    ) : (
                      <Save className="h-3.5 w-3.5" />
                    )}
                    {t('saveAndSync')}
                  </button>
                </div>
              </div>
            </form>
          </Dialog.Popup>
        </Dialog.Portal>
      </Dialog.Root>

      {/* Delete Scene Modal */}
      <DeleteSceneModal
        sceneId={deleteOpen ? scene.scene_id : null}
        onClose={() => setDeleteOpen(false)}
        onDeleted={async () => {
          onBack();
          await onMutated();
        }}
      />
    </div>
  );
}
