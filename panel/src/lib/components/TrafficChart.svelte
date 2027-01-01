<script lang="ts">
  import { tr } from '../locale';

  import { WORDS } from '../words';
  import { RANGE_STEP_MS, slots, type RatePoint, type Slot, type TrafficRange } from '../api/traffic';
  import { speed, timeOfDay } from '../format';
  import { layout, rangeStart, TRAFFIC_CHART as C } from '../traffic-chart';

  interface Props {
    points: RatePoint[];
    range: TrafficRange;
    now: number;
    /** Phone layout: shorter. */
    compact?: boolean;
  }
  let { points, range, now, compact = false }: Props = $props();

  const HEIGHT = $derived(compact ? 96 : 120);

  // By the second: the newest slot is the last finished second.
  let list = $derived(slots(points, range, range === 'minute' ? now - 1000 : now));
  let width = $state(0);
  let scale = $state(typeof window === 'undefined' ? 2 : window.devicePixelRatio || 1);
  let drawn = $derived(
    layout(
      list.map((s) => s.point),
      width,
      HEIGHT,
      scale,
    ),
  );
  let newestIndex = $derived(drawn.bars.at(-1)?.slot ?? -1);

  let hover = $state<number | null>(null);
  let focused = $state(false);
  let area: HTMLDivElement | undefined = $state();

  function slotAt(clientX: number): number | null {
    const r = area?.getBoundingClientRect();
    if (!r || r.width === 0) return null;
    const i = Math.floor(((clientX - r.left) / r.width) * list.length);
    return i >= 0 && i < list.length ? i : null;
  }

  function onpointermove(e: PointerEvent) {
    scale = window.devicePixelRatio || 1;
    const i = slotAt(e.clientX);
    hover = i !== null && list[i]?.point ? i : null;
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight' && e.key !== 'Home' && e.key !== 'End') return;
    e.preventDefault();
    const filled = list.map((s, i) => (s.point ? i : -1)).filter((i) => i >= 0);
    if (!filled.length) return;
    const cur = hover ?? (filled.at(-1) as number);
    let pos = filled.indexOf(cur);
    if (e.key === 'ArrowLeft') pos = Math.max(0, pos - 1);
    else if (e.key === 'ArrowRight') pos = Math.min(filled.length - 1, pos + 1);
    else if (e.key === 'Home') pos = 0;
    else pos = filled.length - 1;
    hover = filled[pos] ?? null;
  }

  function when(s: Slot): string {
    const step = RANGE_STEP_MS[range];
    if (range === 'day') {
      const h = new Date(s.t).getHours();
      return `${h}:00–${h + 1}:00`;
    }
    const end = s.t + step;
    const ago = Math.max(0, Math.round((now - end) / step));
    const time = range === 'minute' ? timeOfDay(s.t) : timeOfDay(s.t).slice(0, 5);
    if (ago === 0) return tr('$1 · 刚刚', '$1 · just now', '$1 · только что', time);
    return tr(
      '$1 · $2 $3前',
      '$1 · $2 $3 ago',
      '$1 · $2 $3 назад',
      time,
      ago,
      range === 'minute' ? tr('秒', 's', 'с') : tr('分钟', 'min', 'мин'),
    );
  }

  let selected = $derived(hover !== null ? (list[hover] ?? null) : null);
  let strong = $derived(hover ?? newestIndex);
  let other = $derived(hover === null ? C.olderOpacity : C.dimmedOpacity);
  let tipLeft = $derived.by(() => {
    if (hover === null || !width) return 0;
    // Beside the bar, on the side with more room, so the bar itself stays visible.
    const slotW = width / list.length;
    const center = (hover + 0.5) * slotW;
    const tipW = 148;
    const left = center > width / 2 ? center - slotW / 2 - 6 - tipW : center + slotW / 2 + 6;
    return Math.max(0, Math.min(width - tipW, left));
  });

  let summary = $derived.by(() => {
    const span =
      range === 'minute'
        ? tr('过去 60 秒每秒', 'every second for the past minute', 'по секундам за последнюю минуту')
        : range === 'hour'
          ? tr('过去 60 分钟每分钟', 'every minute for the past hour', 'по минутам за последний час')
          : tr('今天每小时', 'every hour today', 'по часам за сегодня');
    return tr('$1的下载和上传速度', 'Download and upload speeds $1', 'Скорость загрузки и отправки $1', span);
  });
  let selectedText = $derived.by(() => {
    if (!selected?.point) return '';
    return tr(
      '$1，下载 $2，上传 $3',
      '$1, download $2, upload $3',
      '$1, загрузка $2, отправка $3',
      when(selected),
      speed(selected.point.down),
      speed(selected.point.up),
    );
  });
</script>

<div class="chart">
  <div
    class="plot"
    style:height="{HEIGHT}px"
    role="slider"
    aria-label={summary}
    aria-valuemin={0}
    aria-valuemax={list.length - 1}
    aria-valuenow={hover ?? newestIndex}
    aria-valuetext={selectedText ||
      tr(
        '用左右方向键查看每个时间点',
        'Use left and right arrows to explore the chart',
        'Используйте стрелки влево и вправо для просмотра графика',
      )}
    tabindex="0"
    bind:this={area}
    bind:clientWidth={width}
    {onpointermove}
    onpointerleave={() => !focused && (hover = null)}
    onpointerdown={onpointermove}
    onfocus={() => (focused = true)}
    onblur={() => {
      focused = false;
      hover = null;
    }}
    {onkeydown}
  >
    <svg {width} height={HEIGHT} aria-hidden="true">
      <rect
        class="zero"
        x="0"
        y={drawn.zeroY - C.lineWidth / 2}
        {width}
        height={C.lineWidth}
        opacity={C.lineOpacity}
      />
      {#each drawn.bars as b (b.slot)}
        {@const opacity = b.slot === strong ? 1 : other}
        {#if b.down}<rect class="bar down" {...b.down} {opacity} />{/if}
        {#if b.up}<rect class="bar up" {...b.up} {opacity} />{/if}
      {/each}
    </svg>
    {#if selected?.point}
      <div class="tip" style:left="{tipLeft}px" aria-hidden="true">
        <span class="when num">{when(selected)}</span>
        <span class="row num">
          <span class="key"><i class="swatch down"></i>{WORDS.download}</span>{speed(selected.point.down)}
        </span>
        <span class="row num">
          <span class="key"><i class="swatch up"></i>{WORDS.upload}</span>{speed(selected.point.up)}
        </span>
      </div>
    {/if}
  </div>
  <div class="ends num" aria-hidden="true">
    <span>{rangeStart(range)}</span>
    <span>{tr('现在', 'Now', 'Сейчас')}</span>
  </div>
</div>

<style>
  .chart {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .plot {
    position: relative;
    outline-offset: 4px;
    border-radius: 2px;
    touch-action: pan-y;
  }
  svg {
    display: block;
  }
  .zero {
    fill: var(--t4);
  }
  .bar.down {
    fill: var(--down);
  }
  .bar.up {
    fill: var(--up);
  }
  .tip {
    position: absolute;
    top: -10px;
    width: 148px;
    padding: 8px 10px;
    border-radius: var(--r-control);
    background: var(--panel-raised2);
    border: 1px solid var(--panel-line-strong);
    box-shadow: var(--shadow-pop);
    display: flex;
    flex-direction: column;
    gap: 4px;
    pointer-events: none;
    z-index: 2;
  }
  .when {
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t3);
  }
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    font-size: var(--fs-12);
    line-height: 16px;
  }
  .key {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    color: var(--t2);
  }
  .swatch {
    width: 6px;
    height: 6px;
    border-radius: 1.5px;
  }
  .swatch.down {
    background: var(--down);
  }
  .swatch.up {
    background: var(--up);
  }
  .ends {
    display: flex;
    justify-content: space-between;
    font-size: var(--fs-11);
    line-height: 12px;
    color: var(--t4);
  }
</style>
