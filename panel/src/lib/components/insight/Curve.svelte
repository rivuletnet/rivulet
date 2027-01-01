<script lang="ts">
  import { tr } from '../../locale';

  // Times over a period, the usual range behind them. The stretch a problem ran in stands
  // out; the rest is quiet.
  import type { InsightCurve, InsightCurvePoint } from '../../api/schema.gen';
  import { ms, timeOfDay } from '../../format';
  import { legName } from '../../insight/problems';

  interface Props {
    curve: InsightCurve;
    /** The part of it to draw. */
    from: number;
    to: number;
    /** The problem's stretch. */
    stretch?: { from: number; to: number } | null;
    /** The range ends now. */
    live?: boolean;
    height?: number;
  }
  let { curve, from, to, stretch = null, live = false, height = 118 }: Props = $props();

  let width = $state(400);
  let hover = $state<number | null>(null);

  const clock = (t: number) => timeOfDay(t).slice(0, 5);
  const middle = (p: InsightCurvePoint) => p.start_ms + p.duration_ms / 2;

  let points = $derived(curve.points.filter((p) => p.start_ms >= from && p.start_ms < to));
  /** Two steps of a round number that reach over everything drawn. */
  let half = $derived.by(() => {
    const most = Math.max(1, curve.usual_high_ms ?? 0, ...points.map((p) => p.median_ms ?? 0));
    const unit = 10 ** Math.floor(Math.log10(most / 2));
    return [1, 2, 2.5, 5, 10].map((n) => n * unit).find((n) => n * 2 >= most) ?? most;
  });
  let plot = $derived(Math.max(40, width - 56));
  const x = (t: number) => plot * Math.min(1, Math.max(0, (t - from) / Math.max(1, to - from)));
  const y = (v: number) => height * (1 - Math.min(1, v / (half * 2)));
  const inside = (p: InsightCurvePoint) =>
    stretch !== null && middle(p) >= stretch.from && middle(p) < stretch.to;

  interface Line {
    d: string;
    stretch: boolean;
  }
  /** Stretches of one colour; a gap ends one. */
  let lines = $derived.by(() => {
    const out: Line[] = [];
    let last: { p: InsightCurvePoint; v: number } | null = null;
    let alone = true;
    const dot = (l: { p: InsightCurvePoint; v: number }) =>
      out.push({ d: `M${x(middle(l.p))} ${y(l.v)}h0.01`, stretch: inside(l.p) });
    for (const p of points) {
      const v = p.median_ms;
      if (v == null) {
        if (last && alone) dot(last);
        last = null;
        alone = true;
        continue;
      }
      if (last) {
        const marked = inside(last.p) || inside(p);
        const tail = out.at(-1);
        const step = `L${x(middle(p))} ${y(v)}`;
        if (tail && !alone && tail.stretch === marked) tail.d += step;
        else out.push({ d: `M${x(middle(last.p))} ${y(last.v)}${step}`, stretch: marked });
        alone = false;
      }
      last = { p, v };
    }
    if (last && alone) dot(last);
    return out;
  });

  let read = $derived.by(() => {
    if (hover === null) return null;
    const at = hover;
    return points
      .filter((p) => p.median_ms != null)
      .reduce<InsightCurvePoint | null>(
        (best, p) => (!best || Math.abs(x(middle(p)) - at) < Math.abs(x(middle(best)) - at) ? p : best),
        null,
      );
  });
  let started = $derived(stretch && stretch.from > from ? x(stretch.from) : null);

  function point(e: PointerEvent & { currentTarget: SVGSVGElement }) {
    hover = e.clientX - e.currentTarget.getBoundingClientRect().left;
  }
</script>

<div class="curve num" bind:clientWidth={width}>
  <svg
    width={plot}
    {height}
    role="img"
    aria-label="{legName(curve.leg)} {ms(points.findLast((p) => p.median_ms != null)?.median_ms)}"
    onpointermove={point}
    onpointerdown={point}
    onpointerleave={() => (hover = null)}
  >
    {#each [0, half, half * 2] as tick (tick)}
      <rect class="rule" x="0" y={Math.min(height - 1, y(tick))} width={plot} height="1" />
    {/each}
    {#if curve.usual_low_ms != null && curve.usual_high_ms != null}
      <rect
        class="usual"
        x="0"
        y={y(curve.usual_high_ms)}
        width={plot}
        height={Math.max(2, y(curve.usual_low_ms) - y(curve.usual_high_ms))}
      />
    {/if}
    {#each lines as l, i (i)}<path d={l.d} class:stretch={l.stretch} />{/each}
    {#if read?.median_ms != null}<circle cx={x(middle(read))} cy={y(read.median_ms)} r="3" />{/if}
  </svg>
  <span class="ticks" style:height="{height}px">
    {#each [half * 2, half, 0] as tick (tick)}<span>{tick === 0 ? '0' : ms(tick)}</span>{/each}
  </span>
  {#if read?.median_ms != null}
    <span
      class="read"
      style:left="{Math.min(plot - 48, Math.max(48, x(middle(read))))}px"
      style:top="{y(read.median_ms) > 30 ? y(read.median_ms) - 28 : y(read.median_ms) + 9}px"
    >
      {clock(read.start_ms)}&ensp;{ms(read.median_ms)}
    </span>
  {/if}
  <span class="when" style:width="{plot}px">
    <span>{clock(from)}</span>
    {#if stretch && started !== null && started > 54 && started < plot - 54}
      <span class="at" style:left="{started}px">{clock(stretch.from)}</span>
    {/if}
    <span>{live ? tr('现在', 'Now', 'Сейчас') : clock(to)}</span>
  </span>
</div>

<style>
  .curve {
    position: relative;
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    column-gap: 8px;
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t3);
  }
  svg {
    display: block;
    overflow: visible;
    touch-action: pan-y;
  }
  .rule {
    fill: var(--line);
  }
  .usual {
    fill: var(--fill);
  }
  path {
    fill: none;
    stroke: var(--t3);
    stroke-width: 1.75;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  path.stretch {
    stroke: var(--reject);
  }
  circle {
    fill: var(--t1);
  }
  .ticks {
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    margin: -7px 0;
    height: auto;
    padding: 0;
    box-sizing: content-box;
    white-space: nowrap;
  }
  .read {
    position: absolute;
    transform: translateX(-50%);
    padding: 2px 6px;
    border: 1px solid var(--panel-line-strong);
    border-radius: 5px;
    background: var(--panel-raised2);
    color: var(--t1);
    font-weight: 500;
    white-space: nowrap;
    pointer-events: none;
  }
  .when {
    position: relative;
    display: flex;
    justify-content: space-between;
    margin-top: 5px;
  }
  .at {
    position: absolute;
    transform: translateX(-50%);
  }
</style>
