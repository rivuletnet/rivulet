// Where one is in 洞察, as the address says it: `#/insight/site%2Fgithub.com`. Every page has
// one, so that the browser's own way back works; a wide window shows several at once.
import type { Point } from './rows';

export type Subject = Pick<Point, 'key'> & { axis: 'source' | 'site' | 'exit' };

export type Place =
  | { at: 'links' }
  | { at: 'discoveries' }
  | { at: 'problems' }
  /** All the apps, or all the sites, by what they moved. */
  | { at: 'movers'; axis: 'source' | 'site' }
  | { at: 'problem'; id: number }
  | { at: 'subject'; subject: Subject }
  /** The connections of a subject, on a page of their own. */
  | { at: 'through'; subject: Subject; failed: boolean }
  /** Those of a problem. */
  | { at: 'evidence'; id: number }
  | { at: 'link'; key: string }
  /** How a destination would go, or a connection would go now. */
  | { at: 'route'; target: string };

const AXES: Record<string, Subject['axis']> = { app: 'source', site: 'site', exit: 'exit' };
const NAMES: Record<Subject['axis'], string> = { source: 'app', site: 'site', exit: 'exit' };

function subjectOf(text: string): Subject | null {
  const at = text.indexOf('/');
  const axis = AXES[text.slice(0, at)];
  return at > 0 && axis && at + 1 < text.length ? { axis, key: text.slice(at + 1) } : null;
}

const nameOf = (s: Subject): string => `${NAMES[s.axis]}/${s.key}`;

export function placeOf(param: string | null): Place {
  const links: Place = { at: 'links' };
  if (!param) return links;
  if (param === 'discoveries' || param === 'problems') return { at: param };
  if (param === 'apps' || param === 'sites')
    return { at: 'movers', axis: param === 'apps' ? 'source' : 'site' };
  if (param.startsWith('@')) return { at: 'route', target: param.slice(1) };
  if (/^\d+$/.test(param)) return { at: 'link', key: `f${param}` };
  const [head = '', ...rest] = param.split('/');
  const tail = rest.join('/');
  if ((head === 'problem' || head === 'evidence') && /^\d+$/.test(tail))
    return { at: head, id: Number(tail) };
  if (head === 'link' && tail) return { at: 'link', key: tail };
  if (head === 'through') {
    const subject = subjectOf(rest.slice(1).join('/'));
    return subject ? { at: 'through', subject, failed: rest[0] === 'failed' } : links;
  }
  const subject = subjectOf(param);
  return subject ? { at: 'subject', subject } : links;
}

export function paramOf(p: Place): string | null {
  switch (p.at) {
    case 'links':
      return null;
    case 'discoveries':
    case 'problems':
      return p.at;
    case 'movers':
      return p.axis === 'source' ? 'apps' : 'sites';
    case 'problem':
    case 'evidence':
      return `${p.at}/${p.id}`;
    case 'subject':
      return nameOf(p.subject);
    case 'through':
      return `through/${p.failed ? 'failed' : 'all'}/${nameOf(p.subject)}`;
    case 'link':
      return `link/${p.key}`;
    case 'route':
      return `@${p.target}`;
  }
}

/** Where a page leads back to when it was not come to from another. */
export function above(p: Place): Place {
  switch (p.at) {
    case 'problems':
    case 'movers':
      return { at: 'discoveries' };
    case 'problem':
      return { at: 'problems' };
    case 'evidence':
      return { at: 'problem', id: p.id };
    case 'through':
      return { at: 'subject', subject: p.subject };
    default:
      return { at: 'links' };
  }
}

/** Whether it belongs to 发现 rather than to 连接. */
export const discovering = (p: Place): boolean =>
  p.at === 'discoveries' || p.at === 'problems' || p.at === 'movers' || p.at === 'problem';
