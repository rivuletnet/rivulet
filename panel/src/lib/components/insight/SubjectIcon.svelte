<script lang="ts">
  // What an app, a site or an outbound is known by: a site's own picture when the kernel has
  // one, a program's first letter as no browser can have its icon, else a sign for its kind,
  // all on a plate of the same size.
  import type { Point } from '../../insight/rows';
  import { useApp } from '../../stores/context';
  import Icon, { type IconName } from '../Icon.svelte';

  interface Props {
    point: Point;
    size?: number;
  }
  let { point, size = 20 }: Props = $props();
  const app = useApp();
  const { icons } = app.insight;

  let site = $derived(point.axis === 'site' ? point.key : null);
  let image = $derived(site === null ? null : icons.get(site));
  $effect(() => {
    if (site !== null) icons.want(site);
  });

  /** The sign, or null for a program known by its name. */
  let sign = $derived.by((): IconName | null => {
    if (point.axis === 'exit') return app.role(point.key) === 'direct' ? 'arrow-out' : 'route';
    if (point.axis !== 'source') return 'globe';
    if (point.key === 'system/unknown') return 'more';
    if (point.key.startsWith('rivulet/')) return 'logo';
    return /^(device|local)\//.test(point.key) ? 'device' : null;
  });
  let letter = $derived([...point.title.trimStart()][0]?.toUpperCase() ?? '·');
</script>

<span
  class="icon"
  class:exit={point.axis === 'exit'}
  class:pictured={image}
  class:letter={!sign}
  style:width="{size}px"
  style:height="{size}px"
  style:font-size="{size * 0.5}px"
  style:border-radius="{Math.round(size * 0.24)}px"
  aria-hidden="true"
>
  {#if image}
    <img src={image} alt="" />
  {:else if sign}
    <Icon name={sign} size={Math.round(size * 0.64)} />
  {:else}{letter}
  {/if}
</span>

<style>
  .icon {
    display: inline-flex;
    flex: none;
    align-items: center;
    justify-content: center;
    overflow: hidden;
    background: var(--panel-raised2);
    color: var(--t3);
  }
  .exit {
    background: var(--accent-tint);
    color: var(--accent-text);
  }
  .letter {
    box-shadow: inset 0 0 0 1px var(--line);
    color: var(--t2);
    font-weight: 600;
    line-height: 1;
  }
  .pictured {
    background: var(--icon-plate);
  }
  img {
    width: 78%;
    height: 78%;
    object-fit: contain;
  }
</style>
