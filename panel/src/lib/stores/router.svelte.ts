import { tr } from '../locale';
// Hash routes, so the kernel serves one page for every address: `#/insight/problems`.
import { WORDS } from '../words';

export const PAGES = [
  'overview',
  'nodes',
  'tailscale',
  'insight',
  'rules',
  'config',
  'logs',
  'device',
] as const;
export type Page = (typeof PAGES)[number];

/**
 * The phone's tab bar has room for five: Tailscale is reached from 概览 and 节点 there,
 * 规则 and 本机 from 配置.
 */
export const TAB_PAGES: readonly Page[] = ['overview', 'nodes', 'insight', 'config', 'logs'];

/** The tab that stands for a page not in the tab bar. */
export function tabFor(page: Page): Page {
  return page === 'tailscale' ? 'nodes' : page === 'rules' || page === 'device' ? 'config' : page;
}

export const PAGE_LABELS: Record<Page, string> = {
  overview: tr('概览', 'Overview', 'Обзор'),
  nodes: tr(WORDS.node, 'Nodes', 'Узлы'),
  tailscale: 'Tailscale',
  insight: tr('洞察', 'Insights', 'Аналитика'),
  rules: WORDS.rule,
  config: tr('配置', 'Configuration', 'Конфигурация'),
  logs: tr('日志', 'Logs', 'Журнал'),
  device: WORDS.device,
};

export function parseHash(hash: string): { page: Page; param: string | null } {
  const [page, ...rest] = hash.replace(/^#\/?/, '').split('/');
  const param = rest.join('/');
  const p = (PAGES as readonly string[]).includes(page ?? '') ? (page as Page) : 'overview';
  return { page: p, param: param ? decodeURIComponent(param) : null };
}

export function href(page: Page, param?: string | number | null): string {
  return `#/${page}${param !== undefined && param !== null ? `/${encodeURIComponent(String(param))}` : ''}`;
}

class Router {
  page = $state<Page>('overview');
  param = $state<string | null>(null);
  /** The page shown was come back to. */
  returned = false;
  /** The addresses that led here, this one last. */
  private way: string[] = [];

  /** An editor can hold navigation until its draft is resolved. */
  guard?: (resume: () => void) => boolean;

  constructor() {
    if (typeof window === 'undefined') return;
    this.read();
    // Hash links and browser traversal both fire hashchange. Tag visited
    // entries so cancelling a Back or Forward never overwrites its target.
    const history = window.history;
    const position = () => (history.state as { panelIndex?: number } | null)?.panelIndex;
    let index = position() ?? 0;
    // Hash navigation creates a fresh entry. Preserve the tab's choice when storage is blocked.
    const panelLanguage = history.state?.panelLanguage;
    const mark = (url?: string) =>
      history.replaceState({ ...history.state, panelIndex: index, panelLanguage }, '', url);
    mark();
    window.addEventListener('hashchange', () => {
      const next = window.location.hash;
      const current = this.way.at(-1) ?? '';
      if (current === next) return;
      const target = position();
      const delta = target === undefined ? 0 : target - index;
      if (
        this.guard?.(() => {
          if (delta) history.go(delta);
          else window.location.hash = next;
        })
      ) {
        if (delta) history.go(-delta);
        else mark(current);
        return;
      }
      index = target ?? index + 1;
      if (target === undefined || history.state?.panelLanguage !== panelLanguage) mark();
      this.read();
    });
    window.addEventListener('click', (event) => {
      if (
        !this.guard ||
        event.defaultPrevented ||
        event.button ||
        event.metaKey ||
        event.ctrlKey ||
        event.altKey ||
        event.shiftKey
      )
        return;
      const link =
        event.target instanceof Element ? event.target.closest<HTMLAnchorElement>('a[href^="#/"]') : null;
      if (
        link &&
        !link.target &&
        link.hash !== window.location.hash &&
        this.guard(() => {
          window.location.hash = link.hash;
        })
      )
        event.preventDefault();
    });
  }

  private read(): void {
    const { hash } = window.location;
    this.returned = this.way.length > 1 && this.way.at(-2) === hash;
    if (this.returned) this.way.pop();
    else if (this.way.at(-1) !== hash) this.way = [...this.way.slice(-50), hash];
    const r = parseHash(hash);
    this.page = r.page;
    this.param = r.param;
  }

  go(page: Page, param?: string | number | null): void {
    const next = href(page, param);
    if (window.location.hash !== next) window.location.hash = next;
    else this.read();
  }

  /** The same page under another address: the way back does not lead through this one. */
  replace(page: Page, param?: string | number | null): void {
    if (this.guard?.(() => this.replace(page, param))) return;
    this.way.pop();
    window.history.replaceState(window.history.state, '', href(page, param));
    this.read();
  }

  /** Back to where this page was come to from; for one opened by its address, to `above`. */
  back(page: Page, above?: string | number | null): void {
    if (this.way.length > 1) window.history.back();
    else this.replace(page, above);
  }
}

export const router = new Router();
