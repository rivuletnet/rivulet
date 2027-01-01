<script lang="ts" module>
  import { tr } from '../../locale';

  export interface Picked {
    /** The bar pointed at or chosen. */
    index: number;
    /** The middle of the bar, from the left of the plot. */
    x: number;
  }
</script>

<script lang="ts">
  // Downloads above a line and uploads below it, over a day or ten. The bars of a problem
  // stand out under its name; a chosen problem leaves the others quiet.
  import { WORDS } from '../../words';
  import type { InsightOverview, InsightProblem } from '../../api/schema.gen';
  import {
    layoutOf,
    marksOf,
    NAME_LINE,
    placeNames,
    ticksOf,
    title,
    type Names,
  } from '../../insight/problems';

  interface Props {
    overview: InsightOverview;
    problems: readonly InsightProblem[];
    selected: number | null;
    names: Names;
    days: boolean;
    /** The period ends now. */
    live: boolean;
    height: number;
    phone?: boolean;
    picked?: number | null;
    onproblem: (id: number) => void;
    onbar: (p: Picked) => void;
  }
  let {
    overview,
    problems,
    selected,
    names,
    days,
    live,
    height,
    phone = false,
    picked = null,
    onproblem,
    onbar,
  }: Props = $props();

  let width = $state(0);
  let hover = $state<number | null>(null);

  let bars = $derived(overview.bars);
  let layout = $derived(layoutOf(bars, width, height));
  // A note tells of nothing that was slow or failed, unless it was asked for.
  let marks = $derived(marksOf(problems, bars, overview.until_ms));
  let marked = $derived.by(() => {
    const out: boolean[] = bars.map(() => false);
    for (const m of marks)
      if (selected === null || m.id === selected) for (let i = m.from; i <= m.to; i++) out[i] = true;
    return out;
  });
  /** What is not of the chosen problem or bar steps back. */
  const quiet = (i: number) => (picked !== null ? i !== picked : selected !== null && !marked[i]);

  let font = $derived(phone ? 12 : 11.5);
  let canvas: CanvasRenderingContext2D | null | undefined;
  /** A name's width, and the name cut in its middle when it is too long for the plot. */
  function fit(text: string, most: number): { text: string; width: number } {
    canvas ??= typeof document === 'undefined' ? null : document.createElement('canvas').getContext('2d');
    const measure = (s: string) => {
      if (!canvas) return s.length * font;
      canvas.font = `600 ${font}px -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif`;
      return canvas.measureText(s).width + 2;
    };
    let cut = text;
    for (let keep = text.length - 1; measure(cut) > most && keep > 2; keep--)
      cut = `${text.slice(0, Math.ceil(keep / 2))}…${text.slice(text.length - Math.floor(keep / 2))}`;
    return { text: cut, width: Math.ceil(measure(cut)) };
  }

  let labels = $derived.by(() => {
    if (width === 0) return [];
    const most = Math.min(190, width * 0.42);
    const texts = new Map(
      problems
        .filter((p) => marks.some((m) => m.id === p.id))
        .map((p) => [p.id, fit(title(p, names), most)] as const),
    );
    const places = placeNames(
      selected === null ? marks : marks.filter((m) => m.id === selected),
      new Map([...texts].map(([id, t]) => [id, t.width])),
      layout.downs.map((h) => layout.zero - h),
      layout.step,
      width,
    );
    return [...places].map(([id, place]) => ({ id, ...place, text: texts.get(id)?.text ?? '' }));
  });

  let ticks = $derived.by(() => {
    const span = Math.max(1, overview.until_ms - overview.since_ms);
    const every = days ? (width > 760 ? 1 : 2) : width > 1100 ? 3 : 6;
    return ticksOf(overview.since_ms, overview.until_ms, days, every)
      .map((t) => ({ ...t, x: ((t.at - overview.since_ms) / span) * width }))
      .filter((t) => t.x > 22 && t.x < width - (live ? 48 : 26));
  });

  const under = (e: MouseEvent) => {
    const box = (e.currentTarget as Element).getBoundingClientRect();
    return Math.min(bars.length - 1, Math.max(0, Math.floor((e.clientX - box.left) / layout.step)));
  };
  const pick = (index: number) => onbar({ index, x: (index + 0.5) * layout.step });

  function onkeydown(e: KeyboardEvent) {
    const from = hover ?? picked ?? bars.length - 1;
    if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
      e.preventDefault();
      hover = Math.min(bars.length - 1, Math.max(0, from + (e.key === 'ArrowLeft' ? -1 : 1)));
    } else if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      pick(from);
    }
  }
</script>

<div class="plot" class:phone style:--font="{font}px" bind:clientWidth={width}>
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
  <svg
    {width}
    {height}
    role="application"
    aria-label={WORDS.traffic}
    tabindex="0"
    onclick={(e) => pick(under(e))}
    onpointermove={(e) => e.pointerType === 'mouse' && (hover = under(e))}
    onpointerleave={() => (hover = null)}
    {onkeydown}
  >
    {#if hover !== null}
      <rect class="hover" x={hover * layout.step} y="0" width={layout.step} {height} />
    {/if}
    {#each layout.downs as h, i (i)}
      {@const x = i * layout.step + (layout.step - layout.bar) / 2}
      {#if h > 0}
        <rect
          class="down"
          class:marked={marked[i]}
          class:quiet={quiet(i)}
          {x}
          y={layout.zero - h}
          width={layout.bar}
          height={h}
          rx={Math.min(2, layout.bar / 3)}
        />
      {/if}
      {#if layout.ups[i]}
        <rect
          class="up"
          class:quiet={quiet(i)}
          {x}
          y={layout.zero + 2}
          width={layout.bar}
          height={layout.ups[i]}
          rx={Math.min(2, layout.bar / 3)}
        />
      {/if}
    {/each}
  </svg>
  {#each labels as l (l.id)}
    <button
      type="button"
      class="name"
      class:quiet={picked !== null}
      style:left="{l.x}px"
      style:top="{l.y}px"
      style:height="{NAME_LINE}px"
      onclick={() => onproblem(l.id)}
    >
      {l.text}
    </button>
  {/each}
  <div class="ticks num" aria-hidden="true">
    {#each ticks as t (t.at)}<span style:left="{t.x}px">{t.label}</span>{/each}
    {#if live}<span class="now">{tr('现在', 'Now', 'Сейчас')}</span>{/if}
  </div>
</div>

<style>
  /* A tap is not the keyboard's focus. */
  .phone svg:focus {
    outline: none;
  }
  .plot {
    position: relative;
  }
  svg {
    display: block;
    cursor: pointer;
    -webkit-tap-highlight-color: transparent;
  }
  .hover {
    fill: var(--fill);
  }
  .down {
    fill: var(--down-bar);
    opacity: 0.86;
  }
  .down.marked {
    fill: var(--reject);
    opacity: 1;
  }
  .up {
    fill: var(--up-bar);
    opacity: 0.8;
  }
  .down.quiet {
    opacity: 0.34;
  }
  .up.quiet {
    opacity: 0.3;
  }
  .name {
    position: absolute;
    padding: 0;
    border: 0;
    background: none;
    color: var(--reject);
    font-size: var(--font);
    font-weight: 600;
    line-height: 16px;
    white-space: nowrap;
  }
  .name.quiet {
    opacity: 0.5;
  }
  .ticks {
    position: relative;
    height: 20px;
    margin-top: 6px;
    font-size: var(--fs-11);
    line-height: 16px;
    color: var(--t3);
  }
  .ticks span {
    position: absolute;
    transform: translateX(-50%);
    white-space: nowrap;
  }
  .ticks .now {
    right: 0;
    transform: none;
  }
</style>
