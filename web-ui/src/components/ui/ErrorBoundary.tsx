import React from 'react';
import { AlertTriangle, Home, RefreshCw } from 'lucide-react';
import type { LangCode } from '../../types/api';

interface ErrorBoundaryProps {
  lang?: LangCode;
  children: React.ReactNode;
}

interface ErrorBoundaryState {
  error: Error | null;
}

export class ErrorBoundary extends React.Component<
  ErrorBoundaryProps,
  ErrorBoundaryState
> {
  state: ErrorBoundaryState = { error: null };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { error };
  }

  componentDidCatch(error: Error, info: React.ErrorInfo) {
    console.error('[SkillScene UI ErrorBoundary]', error, info.componentStack);
  }

  handleBackHome = () => {
    window.location.hash = '#/';
    this.setState({ error: null });
  };

  handleReload = () => {
    window.location.reload();
  };

  render() {
    if (!this.state.error) {
      return this.props.children;
    }

    const isEn =
      this.props.lang === 'en' ||
      (!this.props.lang &&
        typeof navigator !== 'undefined' &&
        !navigator.language.toLowerCase().startsWith('zh'));

    return (
      <div className="flex h-full min-h-[320px] items-center justify-center bg-canvas p-6">
        <div className="w-full max-w-md rounded-2xl border border-border bg-surface p-6 text-center shadow-lg">
          <div className="mx-auto flex h-11 w-11 items-center justify-center rounded-2xl bg-rose-500/12 text-rose-600 dark:text-rose-400">
            <AlertTriangle className="h-5 w-5" />
          </div>
          <h1 className="mt-3 text-base font-semibold text-ink">
            {isEn ? 'Something went wrong' : '页面渲染出现异常'}
          </h1>
          <p className="mt-1.5 text-xs leading-relaxed text-ink-muted">
            {isEn
              ? 'This view hit an unexpected runtime error. You can return to the Workbench or reload the page.'
              : '当前页面遇到了未预期的运行错误。你可以返回工作台或刷新页面继续使用。'}
          </p>
          {this.state.error.message && (
            <pre className="mt-3 max-h-28 overflow-auto rounded-xl border border-border bg-surface-subtle/60 p-2.5 text-left font-mono text-[11px] break-all whitespace-pre-wrap text-ink-secondary">
              {this.state.error.message}
            </pre>
          )}
          <div className="mt-5 flex items-center justify-center gap-2">
            <button
              type="button"
              onClick={this.handleBackHome}
              className="pressable inline-flex items-center gap-1.5 rounded-xl border border-border bg-surface px-3.5 py-2 text-xs font-medium text-ink-secondary hover:bg-surface-subtle hover:text-ink"
            >
              <Home className="h-3.5 w-3.5" />
              {isEn ? 'Back to Workbench' : '返回工作台'}
            </button>
            <button
              type="button"
              onClick={this.handleReload}
              className="pressable inline-flex items-center gap-1.5 rounded-xl bg-accent px-3.5 py-2 text-xs font-medium text-white hover:bg-accent-hover"
            >
              <RefreshCw className="h-3.5 w-3.5" />
              {isEn ? 'Reload' : '刷新页面'}
            </button>
          </div>
        </div>
      </div>
    );
  }
}
