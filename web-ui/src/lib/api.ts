export interface ApiEnvelope<T> {
  ok: boolean;
  data?: T;
  warnings: string[];
  errors: { code: string; message: string; hint?: string }[];
  next_actions: string[];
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
