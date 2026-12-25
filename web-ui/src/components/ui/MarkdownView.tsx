import { useMemo, useState } from 'react';
import { ChevronDown, ChevronRight } from 'lucide-react';
import { renderSafeMarkdown, splitFrontmatter } from '../../lib/markdown';
import { useI18n } from '../../i18n/translations';

interface MarkdownViewProps {
  rawMarkdown: string;
  showFrontmatterToggle?: boolean;
  className?: string;
}

export function MarkdownView({
  rawMarkdown,
  showFrontmatterToggle = true,
  className = '',
}: MarkdownViewProps) {
  const { t } = useI18n();
  const [fmOpen, setFmOpen] = useState(false);

  const { parsed, html } = useMemo(() => {
    const split = splitFrontmatter(rawMarkdown || '');
    return {
      parsed: split,
      html: renderSafeMarkdown(split.body || rawMarkdown || ''),
    };
  }, [rawMarkdown]);

  const fmEntries = Object.entries(parsed.frontmatter);

  return (
    <div className={className}>
      {showFrontmatterToggle && parsed.rawFrontmatter && fmEntries.length > 0 && (
        <div className="mb-4 rounded-xl border border-border bg-surface-subtle/70">
          <button
            type="button"
            onClick={() => setFmOpen((v) => !v)}
            className="flex w-full items-center gap-2 px-3 py-2 text-left text-xs font-medium text-ink-muted hover:text-ink"
          >
            {fmOpen ? (
              <ChevronDown className="h-3.5 w-3.5" />
            ) : (
              <ChevronRight className="h-3.5 w-3.5" />
            )}
            <span>{t('drawerFrontmatterToggle')}</span>
            <span className="ml-auto font-mono text-[11px] opacity-75">
              {fmEntries.length} fields
            </span>
          </button>
          {fmOpen && (
            <div className="border-t border-border px-3 py-2.5 text-xs">
              <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1.5">
                {fmEntries.map(([k, v]) => (
                  <div key={k} className="contents">
                    <dt className="font-mono text-ink-muted">{k}</dt>
                    <dd className="text-ink-secondary break-words">{v}</dd>
                  </div>
                ))}
              </dl>
            </div>
          )}
        </div>
      )}
      <div
        className="skill-prose"
        dangerouslySetInnerHTML={{ __html: html }}
      />
    </div>
  );
}
