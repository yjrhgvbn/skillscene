export type LangCode = 'zh-CN' | 'en';
export type NavView = 'layer1' | 'skills' | 'discover' | 'settings';
export type SubdirMode = 'auto' | 'force';
export type TriggerMode = 'explicit' | 'implicit' | 'agents_md';
export type SceneMemberPlacementMode = 'auto' | 'force_subdir' | 'stub';
export type ResolvedMemberPlacement = 'subdir' | 'stub' | 'standalone';

export interface AppSettings {
  ui_lang: LangCode;
  meta_skill_lang: LangCode;
  auto_sync: boolean;
  auto_check_updates: boolean;
  auto_update: boolean;
  update_interval_hours: number;
  github_mirror?: string | null;
  theme: 'light' | 'dark' | 'system';
  last_update_check_at?: string | null;
  cli_latest_version?: string | null;
  cli_latest_url?: string | null;
  cli_update_checked_at?: string | null;
}

export interface CliUpdateStatus {
  current_version: string;
  latest_version?: string | null;
  latest_tag?: string | null;
  release_url?: string | null;
  update_available: boolean;
  checked_at?: string | null;
  from_cache: boolean;
}

export interface ScheduleStatus {
  supported: boolean;
  backend: string;
  enabled: boolean;
  interval_hours: number;
  allow_removals: boolean;
  config_path?: string | null;
  log_path: string;
  recent_logs: string[];
}

export interface SkillSceneMountRef {
  scene_id: string;
  scope: 'global' | 'project';
  mount: 'auto' | 'inline' | 'stub';
  resolved_mode: string;
}

export interface SkillMountsInfo {
  direct_scopes: string[];
  scenes: SkillSceneMountRef[];
}

export interface SkillUpdateStatus {
  skill_id: string;
  remote_commit?: string | null;
  update_available: boolean;
  status: 'up_to_date' | 'update_available' | 'local_only' | 'source_missing' | 'error';
  message?: string | null;
  checked_at: string;
}

export interface LibrarySkill {
  id: string;
  name: string;
  description: string;
  source_type: string;
  source_uri: string;
  resolved_commit?: string | null;
  content_sha256: string;
  capabilities: string[];
  body_bytes: number;
  body_preview: string;
  resource_files: string[];
  script_files: string[];
  installed_at: string;
  updated_at: string;
  note?: string | null;
  note_updated_at?: string | null;
  mounts: SkillMountsInfo;
  update_status?: SkillUpdateStatus | null;
}

export interface Layer1DirectSkill {
  id: string;
  name: string;
  description: string;
  scope: 'global' | 'project';
  reason?: string | null;
  in_scenes: string[];
  note?: string | null;
  update_available: boolean;
}

export interface Layer1SceneMember {
  id: string;
  name: string;
  description: string;
  enabled: boolean;
  role?: string | null;
  use_when?: string | null;
  note?: string | null;
  mount: 'auto' | 'inline' | 'stub';
  force_subdir?: boolean;
  has_scripts?: boolean;
  placement_mode?: SceneMemberPlacementMode;
  resolved_placement?: ResolvedMemberPlacement;
  source_type?: string;
  update_available?: boolean;
  also_in_layer1: boolean;
  is_exclusive: boolean;
}

export interface Layer1Scene {
  scene_id: string;
  artifact_name: string;
  scope: 'global' | 'project';
  enabled: boolean;
  force_subdir?: boolean | null;
  effective_force_subdir?: boolean;
  mode: TriggerMode;
  description: string;
  not_for?: string | null;
  member_count: number;
  enabled_member_count: number;
  exclusive_skill_count: number;
  outdated_count: number;
  updatable_skill_ids: string[];
  members: Layer1SceneMember[];
}

export interface DetectedToolInfo {
  key: string;
  display_name: string;
  category: 'coding' | 'assistant' | 'custom';
  is_custom: boolean;
  detected: boolean;
  detected_path?: string | null;
  global_skills_dir: string;
  resolved_global_skills_dir: string;
  project_skills_dir?: string | null;
  supports_shared_agents_dir: boolean;
  supports_symlink: boolean;
}

export interface ToolsListOutput {
  total: number;
  builtin_total: number;
  custom_total: number;
  detected_count: number;
  global_targets: string[];
  project_targets?: string[] | null;
  tools: DetectedToolInfo[];
}

export interface SubdirPlacementRule {
  path: string;
  mode: SubdirMode;
  skills: string[];
  scenes: string[];
}

export interface DetectedSubdirInfo {
  path: string;
  hints: string[];
}

export interface ProjectSubdirsInfo {
  project_root: string;
  has_project: boolean;
  subdir_mode: SubdirMode;
  rules: SubdirPlacementRule[];
  detected_subdirs: DetectedSubdirInfo[];
}

export interface BootstrapData {
  version: string;
  home: string;
  project_root: string;
  has_project: boolean;
  has_local_override: boolean;
  can_pick_folder: boolean;
  force_scene_subdir?: boolean;
  settings: AppSettings;
  cli_update?: CliUpdateStatus | null;
  schedule?: ScheduleStatus | null;
  supported_langs: { code: LangCode; label: string }[];
  library: LibrarySkill[];
  layer1: {
    direct_skills: Layer1DirectSkill[];
    scenes: Layer1Scene[];
    total_entries: number;
    description_chars: number;
    description_bytes: number;
  };
  config: {
    global: {
      defaults: { targets: string[]; force_scene_subdir?: boolean };
      direct: { id: string; reason?: string | null }[];
      scenes: Record<
        string,
        {
          trigger: { mode: TriggerMode; description: string; not_for?: string | null };
          skills: {
            id: string;
            role?: string | null;
            use_when?: string | null;
            note?: string | null;
            mount: 'auto' | 'inline' | 'stub';
          }[];
        }
      >;
    };
    project?: {
      project: string;
      git_strategy: 'local-exclude' | 'repo-committed';
      agents_md: 'off' | 'managed-block';
      targets: string[];
      subdir_mode?: SubdirMode;
      subdirectories?: SubdirPlacementRule[];
    } | null;
  };
  tools: ToolsListOutput;
  updates_summary: {
    outdated_count: number;
    last_checked_at?: string | null;
  };
  subdirs: {
    subdir_mode: SubdirMode;
    rules: SubdirPlacementRule[];
  };
}

export interface SyncStatusDriftItem {
  kind: string;
  path: string;
  detail: string;
}

export interface SyncStatusData {
  in_sync: boolean;
  pending_changes: number;
  drift_count: number;
  affected_tools: string[];
  affected_scopes: string[];
  drift_items?: SyncStatusDriftItem[];
  check_error?: string | null;
}

export interface RemoteSkillItem {
  id: string;
  source: string;
  skill_id: string;
  name: string;
  installs: number;
  weekly_installs: number[];
  is_official: boolean;
  installed: boolean;
}

export interface RemoteSkillsPage {
  skills: RemoteSkillItem[];
  total: number;
  has_more: boolean;
  page: number;
  query?: string | null;
}

export interface RemoteSkillPreview {
  source: string;
  skill_id: string;
  repo_url: string;
  subpath?: string | null;
  name: string;
  description: string;
  body: string;
  raw_skill_md: string;
}

export type SkillFileKind = 'markdown' | 'text' | 'image' | 'font' | 'binary';

export interface SkillFileEntry {
  path: string;
  size_bytes: number;
  kind: SkillFileKind;
  editable: boolean;
}

export interface SkillDetailData {
  record: LibrarySkill;
  raw_skill_md: string;
  body: string;
  note?: string | null;
  note_updated_at?: string | null;
  script_files: string[];
  resource_files: string[];
  file_entries?: SkillFileEntry[];
  mounts: SkillMountsInfo;
  skill_root: string;
}

export interface SceneDeleteInfo {
  scope: string;
  scene_id: string;
  member_skills: string[];
  exclusive_skills: string[];
  shared_skills: string[];
}

export interface ScenePreviewData {
  scene_id: string;
  artifact_name: string;
  description_chars: number;
  description_bytes: number;
  rendered_skill_md: string;
  entry_body_bytes: number;
  max_body_bytes: number;
  inline_count: number;
  stub_count: number;
  direct_ref_count: number;
  warnings: string[];
}

export interface SnapshotSummary {
  id: string;
  created_at: string;
  reason: string;
  scope: string;
  deployment_count: number;
  kept_copy_count: number;
}

export interface HostBudgetSummary {
  tool: string;
  display_name: string;
  tier0_count: number;
  tier0_stub_count: number;
  tier1_scene_count: number;
  deployed_count: number;
  description_chars: number;
  description_bytes: number;
  reference_budget: number;
  reference_unit: string;
  utilization_pct: number;
}

export interface ScannedSkill {
  suggested_id: string;
  name: string;
  description: string;
  canonical_path: string;
  found_in_tools: string[];
  already_in_store: boolean;
  store_sha256_matches: boolean;
}

export interface InspectedSkill {
  suggested_id: string;
  rel_path: string;
  name: string;
  description: string;
  already_in_store: boolean;
  store_sha256_matches: boolean;
}
