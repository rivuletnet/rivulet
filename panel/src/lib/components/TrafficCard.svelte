<script lang="ts" module>
  import { readLocal, writeLocal, tr } from '../locale';

  import type { TrafficRange } from '../api/traffic';

  /** Where the chosen range is kept: the page or the panel left and opened again shows it. */
  export const RANGE_KEY = 'rivulet.traffic.range';

  function savedRange(): TrafficRange {
    const saved = readLocal(RANGE_KEY);
    return saved === 'hour' || saved === 'day' ? saved : 'minute';
  }
</script>

<script lang="ts">
  import { WORDS } from '../words';
  import { size } from '../format';
  import { useApp } from '../stores/context';
  import { ui } from '../stores/ui.svelte';
  import Card from './Card.svelte';
  import Segmented from './Segmented.svelte';
  import SpeedStat from './SpeedStat.svelte';
  import TrafficChart from './TrafficChart.svelte';

  const app = useApp();

  let range = $state<TrafficRange>(savedRange());
  $effect(() => {
    writeLocal(RANGE_KEY, range);
  });
  let points = $derived(app.trafficFor(range));
  // The numbers are the speed now whatever the range.
  let latest = $derived(app.traffic.at(-1) ?? { t: 0, down: 0, up: 0 });
  let peak = $derived(app.peakFor(range));
</script>

<Card label={WORDS.traffic}>
  <div class="traffic">
    <div class="row-head">
      <h2>{WORDS.traffic}</h2>
      <Segmented
        label={tr('时间范围', 'Time range', 'Период')}
        size="sm"
        bind:value={range}
        options={[
          { value: 'minute', label: tr('1 分钟', '1 min', '1 мин') },
          { value: 'hour', label: tr('1 小时', '1 hr', '1 ч') },
          { value: 'day', label: tr('今天', 'Today', 'Сегодня') },
        ]}
      />
    </div>
    <div class="stats">
      <SpeedStat direction="down" current={latest.down} peak={peak.down} compact={ui.phone} />
      <SpeedStat direction="up" current={latest.up} peak={peak.up} compact={ui.phone} />
      {#if !ui.phone}
        <dl class="today num">
          <dt>{tr('今天下载', 'Downloaded today', 'Загружено сегодня')}</dt>
          <dd>{size(app.today.down)}</dd>
          <dt>{tr('今天上传', 'Uploaded today', 'Отправлено сегодня')}</dt>
          <dd>{size(app.today.up)}</dd>
        </dl>
      {/if}
    </div>
    <TrafficChart {points} {range} now={app.now} compact={ui.phone} />
    {#if ui.phone}
      <div class="phone-foot num">
        <span>
          {tr(
            '今天 ↓ $1 · ↑ $2',
            'Today ↓ $1 · ↑ $2',
            'Сегодня ↓ $1 · ↑ $2',
            size(app.today.down),
            size(app.today.up),
          )}
        </span>
      </div>
    {/if}
  </div>
</Card>

<style>
  .traffic {
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 16px 4px 14px;
  }
  .row-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    height: 24px;
  }
  h2 {
    margin: 0;
    min-width: 0;
    font-size: var(--fs-12);
    line-height: 16px;
    font-weight: 400;
    color: var(--t3);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .stats {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    gap: 16px 40px;
  }
  .today {
    margin: 0 0 0 auto;
    display: grid;
    grid-template-columns: auto auto;
    column-gap: 20px;
    row-gap: 4px;
    padding-top: 18px;
    font-size: var(--fs-12);
    line-height: 16px;
  }
  .today dt {
    color: var(--t4);
  }
  .today dd {
    margin: 0;
    text-align: right;
    color: var(--t2);
  }
  .phone-foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t4);
  }
  @media (max-width: 760px) {
    .traffic {
      padding: 14px 0 12px;
      gap: 10px;
    }
    .stats {
      display: grid;
      grid-template-columns: repeat(2, minmax(0, 1fr));
      gap: 12px;
    }
  }
</style>
