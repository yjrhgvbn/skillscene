import { marked } from 'marked';
import DOMPurify from 'dompurify';

marked.setOptions({
  gfm: true,
  breaks: true,
});

export interface SplitSkillDoc {
  frontmatter: Record<string, string>;
  rawFrontmatter: string | null;
  body: string;
}

export function splitFrontmatter(raw: string): SplitSkillDoc {
  const normalized = (raw || '').replace(/^\uFEFF/, '').replace(/\r\n/g, '\n');
  const lines = normalized.split('\n');
  if (lines[0]?.trim() !== '---') {
    return { frontmatter: {}, rawFrontmatter: null, body: normalized };
  }

  let endIdx = -1;
  for (let i = 1; i < lines.length; i++) {
    const t = lines[i].trim();
    if (t === '---' || t === '...') {
      endIdx = i;
      break;
    }
  }
  if (endIdx === -1) {
    return { frontmatter: {}, rawFrontmatter: null, body: normalized };
  }

  const fmLines = lines.slice(1, endIdx);
  const fm: Record<string, string> = {};
  for (const line of fmLines) {
    const match = /^([a-zA-Z0-9_-]+):\s*(.*)$/.exec(line);
    if (match) {
      const val = match[2].trim().replace(/^["']|["']$/g, '');
      if (val && val !== '>' && val !== '>-' && val !== '|' && val !== '|-') {
        fm[match[1]] = val;
      }
    }
  }

  return {
    frontmatter: fm,
    rawFrontmatter: fmLines.join('\n'),
    body: lines.slice(endIdx + 1).join('\n').trim(),
  };
}

export function renderSafeMarkdown(markdown: string): string {
  const html = marked.parse(markdown || '', { async: false }) as string;
  return DOMPurify.sanitize(html, {
    USE_PROFILES: { html: true },
  });
}

export function formatInstalls(count: number): string {
  if (count >= 1_000_000) return `${(count / 1_000_000).toFixed(1)}M`;
  if (count >= 1_000) return `${(count / 1_000).toFixed(1)}K`;
  return String(count);
}

export function formatBytes(bytes: number): string {
  if (bytes < 1000) return `${bytes} B`;
  const kb = bytes / 1000;
  if (kb < 1000) return `${kb.toFixed(1)} KB`;
  return `${(kb / 1000).toFixed(2)} MB`;
}

export function formatShortDate(iso?: string | null, lang: string = 'zh-CN'): string {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  try {
    return new Intl.DateTimeFormat(lang, {
      month: 'short',
      day: 'numeric',
      hour: '2-digit',
      minute: '2-digit',
      hour12: false,
    }).format(d);
  } catch {
    return iso.slice(0, 16).replace('T', ' ');
  }
}

export function slugifyId(raw: string): string {
  return raw
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9._-]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 64);
}
