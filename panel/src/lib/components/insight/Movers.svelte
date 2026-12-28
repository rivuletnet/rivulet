<script lang="ts" module>
  import type {
    InsightCondition,
    InsightOrigin,
    InsightProblem,
    InsightSiteUsage,
  } from '../../api/schema.gen';
  import { said, Troubles } from '../../insight/problems';
  import { sitePoint, sourcePoint, type Point } from '../../insight/rows';

  export interface Mover {
    point: Point;
    down: number;
    up: number;
    /** What is wrong with it, as a problem listed beside it says. */
    note?: InsightCondition | undefined;
  }

  /** The apps or the sites by what they moved. No app is noted: what cannot be reached is a site
   * or an outbound it uses. */
  export function movers(
    axis: 'source' | 'site',
    from: {
      apps: readonly InsightOrigin[];
      sites: readonly InsightSiteUsage[];
      listed: readonly InsightProblem[];
    },
    search: string,
  ): Mover[] {
    const troubles = new Troubles(from.listed);
    const all: Mover[] =
      axis === 'source'
        ? from.apps.map((o) => ({
            point: sourcePoint(o),
            down: o.downloaded_bytes,
            up: o.uploaded_bytes,
          }))
        : from.sites.map((s) => ({
            point: sitePoint(s.site),
            down: s.downloaded_bytes,
            up: s.uploaded_bytes,
            note: troubles.at(sitePoint(s.site))?.condition,
          }));
    const q = search.trim().toLowerCase();
    return all
      .filter((m) => !q || m.point.title.toLowerCase().includes(q) || m.point.key.toLowerCase().includes(q))
      .sort((a, b) => b.down + b.up - a.down - a.up);
  }
</script>

<script lang="ts">
  import { size } from '../../format';
  import Figure from './Figure.svelte';
  import SubjectIcon from './SubjectIcon.svelte';

  interface Props {
    rows: readonly Mover[];
    /** What the longest bar stands for. */
    most: number;
    phone?: boolean;
    onpick: (p: Point) => void;
  }
  let { rows, most, phone = false, onpick }: Props = $props();
  const part = (bytes: number) => `max(1.5px, ${(bytes / Math.max(1, most)) * 100}%)`;
</script>

<ul class:phone>
  {#each rows as m (m.point.key)}
    <li>
      <button
        type="button"
        title="{m.point.title}  ↓ {size(m.down)}  ↑ {size(m.up)}"
        onclick={() => onpick(m.point)}
      >
        <SubjectIcon point={m.point} size={phone ? 30 : 26} />
        <span class="name">
          <span class="ellipsis">{m.point.title}</span>
          {#if m.note}<span class="note {m.note}">{said(m.note, m.point.axis)}</span>{/if}
        </span>
        <span class="figure"><Figure value={m.down + m.up} of="bytes" size={phone ? 15 : 13.5} /></span>
        <span class="bar">
          <i class="down" style:width={part(m.down)}></i><i class="up" style:width={part(m.up)}></i>
        </span>
      </button>
    </li>
  {/each}
</ul>

<style>
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  button {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr) 60px minmax(0, 18%);
    align-items: center;
    column-gap: 11px;
    width: 100%;
    height: 40px;
    padding: 0 10px;
    border: 0;
    border-radius: var(--r-control);
    background: none;
    color: var(--t1);
    font-size: var(--fs-13);
    text-align: left;
  }
  button:hover {
    background: var(--fill);
  }
  .name {
    display: flex;
    align-items: baseline;
    gap: 8px;
    min-width: 0;
  }
  .note {
    flex: none;
    font-size: 11.5px;
    color: var(--reject);
  }
  .failing {
    color: var(--danger);
  }
  .figure {
    text-align: right;
  }
  .bar {
    display: flex;
    gap: 2px;
  }
  i {
    height: 5px;
    border-radius: 2px;
  }
  .down {
    background: var(--down-bar);
  }
  .up {
    background: var(--up-bar);
  }
  @container (max-width: 330px) {
    ul:not(.phone) button {
      grid-template-columns: auto minmax(0, 1fr) auto;
    }
    ul:not(.phone) .bar {
      display: none;
    }
  }
  .phone li + li {
    border-top: 1px solid var(--line);
  }
  .phone button {
    grid-template-columns: auto minmax(0, 1fr) auto;
    height: 58px;
    padding: 0;
    column-gap: 12px;
    font-size: 15px;
    border-radius: 0;
    align-content: center;
    row-gap: 5px;
  }
  .phone button:hover {
    background: none;
  }
  .phone button > :global(.icon) {
    grid-row: span 2;
  }
  .phone .bar {
    grid-column: 2 / -1;
  }
</style>
