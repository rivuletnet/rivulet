import { tr } from '../locale';
// The ways through 洞察. A name leads to the same place wherever it is clicked: in a wide
// window 连接 narrowed to it, on a phone a page of its own.
import type { InsightProblem } from '../api/schema.gen';
import { discovering, paramOf, placeOf, type Place, type Subject } from '../insight/place';
import type { Point, Row } from '../insight/rows';
import { whenFull, title } from '../insight/problems';
import type { AppState } from './app.svelte';
import { LinksState } from './insight.svelte';
import { href, router } from './router.svelte';
import { ui } from './ui.svelte';

export const placeHref = (p: Place): string => href('insight', paramOf(p));
export const go = (p: Place): void => router.go('insight', paramOf(p));
/** The same page under another address: the way back does not lead through it. */
export const turnInto = (p: Place): void => router.replace('insight', paramOf(p));

const isSubject = (p: Point): p is Point & Subject =>
  p.axis === 'source' || p.axis === 'site' || p.axis === 'exit';

/** To an app, a site or an outbound; anything else narrows `links`, the list it was read in. */
export function openPoint(app: AppState, point: Point, links = app.insight.links): void {
  const { insight } = app;
  if (ui.phone && isSubject(point))
    return go({ at: 'subject', subject: { axis: point.axis, key: point.key } });
  const from = placeOf(router.param);
  const { network } = insight.discovery;
  // What was seen there can be of another network than this one.
  if (router.page === 'insight' && discovering(from) && network !== (app.info?.network?.id ?? null))
    insight.links.everywhere = true;
  const list = links.evidence && !ui.phone ? links : insight.links;
  list.follow([insight.named(point)]);
  if (list.evidence) return;
  list.pause(false);
  go({ at: 'links' });
}

export const openProblem = (p: Pick<InsightProblem, 'id'>): void => go({ at: 'problem', id: p.id });

/** One of the connections of `links`. */
export function openLink(links: LinksState, row: Row): void {
  links.inspect(row);
  if (ui.phone) go({ at: 'link', key: row.key });
}

/** The connections of a problem, as far as they are kept; an address opened anew reads them again. */
export async function readEvidence(app: AppState, p: InsightProblem): Promise<void> {
  const { insight } = app;
  if (insight.aside?.evidence?.id === p.id) return;
  const frame = await app.run(
    () => insight.discovery.connections(p),
    tr('读取连接失败', 'Could not load connections', 'Не удалось загрузить подключения'),
  );
  if (!frame) return;
  const words = `${title(p, insight.names)} ${whenFull(p, insight.now())}`;
  const state = new LinksState(app, { id: p.id, title: words, frame });
  state.axis = 'site';
  insight.aside = state;
}
