export interface ApiEnvelope<T> {
  ok: boolean;
  data?: T;
  warnings: string[];
  errors: { code: string; message: string; hint?: string }[];
  next_actions: string[];
}

export interface SyncResultFields {
  synced?: boolean;
  sync_error?: string | null;
}

export interface UpdateFailureItem {
  skill_id: string;
  error: string;
}

export interface BatchUpdateResultFields {
  result?: {
    updated?: unknown[];
    failed?: UpdateFailureItem[];
  };
}

export function formatUpdateFailures(
  failed: UpdateFailureItem[] | undefined,
  maxItems = 2,
): string {
  if (!failed || failed.length === 0) return '';
  const shown = failed
    .slice(0, maxItems)
    .map((item) => `${item.skill_id}: ${item.error}`);
  if (failed.length > maxItems) {
    shown.push(`+${failed.length - maxItems}`);
  }
  return shown.join(' ; ');
}

export function extractRepoWebUrl(sourceUri?: string | null): string | null {
  if (!sourceUri) return null;
  const raw = sourceUri.split('#')[0].trim();
  if (!raw) return null;
  if (raw.startsWith('git@github.com:')) {
    const repo = raw
      .slice('git@github.com:'.length)
      .replace(/\.git$/i, '')
      .replace(/\/+$/, '');
    return repo ? `https://github.com/${repo}` : null;
  }
  if (/^https?:\/\//i.test(raw)) {
    return raw.replace(/\.git$/i, '').replace(/\/+$/, '');
  }
  return null;
}

export function getSyncError(
  res: ApiEnvelope<SyncResultFields | undefined>,
): string | null {
  const err = res.data?.sync_error;
  return typeof err === 'string' && err.trim().length > 0 ? err.trim() : null;
}

export async function triggerAutoSync(enabled: boolean): Promise<string | null> {
  if (!enabled) return null;
  try {
    await apiRequest('/api/sync', { method: 'POST' });
    return null;
  } catch (err) {
    if (err instanceof ApiError && err.hint) {
      return `${err.message} (${err.hint})`;
    }
    return err instanceof Error ? err.message : String(err);
  }
}

export class ApiError extends Error {
  code: string;
  hint?: string;
  status: number;

  constructor(message: string, code: string, status: number, hint?: string) {
    super(message);
    this.name = 'ApiError';
    this.code = code;
    this.status = status;
    this.hint = hint;
  }
}

function getCsrfToken(): string {
  return (
    document.querySelector('meta[name="skillscene-token"]')?.getAttribute('content') || ''
  );
}

export async function apiRequest<T>(
  path: string,
  options: { method?: 'GET' | 'POST' | 'PUT' | 'DELETE' | 'PATCH'; body?: unknown } = {},
): Promise<ApiEnvelope<T>> {
  const method = options.method || 'GET';
  const headers: Record<string, string> = { Accept: 'application/json' };
  let body: string | undefined;

  if (options.body !== undefined) {
    headers['Content-Type'] = 'application/json';
    body = JSON.stringify(options.body);
  }
  if (method !== 'GET') {
    headers['X-SkillScene-Token'] = getCsrfToken();
  }

  const res = await fetch(path, {
    method,
    headers,
    body,
    credentials: 'same-origin',
  });

  const text = await res.text();
  let env: ApiEnvelope<T>;
  try {
    env = text
      ? JSON.parse(text)
      : { ok: res.ok, warnings: [], errors: [], next_actions: [] };
  } catch {
    throw new ApiError(`HTTP ${res.status}`, 'E_INTERNAL', res.status);
  }

  if (!res.ok || !env.ok) {
    const first = env.errors?.[0];
    throw new ApiError(
      first?.message || `Request failed (${res.status})`,
      first?.code || 'E_INTERNAL',
      res.status,
      first?.hint,
    );
  }
  return env;
}
