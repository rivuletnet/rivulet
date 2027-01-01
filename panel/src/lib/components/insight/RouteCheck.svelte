<script lang="ts">
  import { tr } from '../../locale';

  // How a destination would go now, rule by rule, without opening it; and a rule for it from
  // here on.
  import { rules } from '../../config-model';
  import { explain, type Explanation } from '../../explain';
  import { splitHostPort } from '../../format';
  import { addressOf, transportOf } from '../../insight/rows';
  import { useApp } from '../../stores/context';
  import { bare } from '../../words';
  import QuickRule from '../QuickRule.svelte';
  import RouteTrace from '../RouteTrace.svelte';

  interface Props {
    /** A connection by its key, or `host:port`. */
    target: string;
  }
  let { target }: Props = $props();
  const app = useApp();

  let row = $derived(/^[fr]\d+$/.test(target) ? app.insight.found(target) : null);
  let destination = $derived(row ? row.flow.destination : target);
  let host = $derived(row ? row.host : splitHostPort(target).host);

  let explanation = $state.raw<Explanation | null>(null);
  let failure = $state('');
  let asked = 0;

  let id = $derived(row?.kind === 'active' ? row.id : null);
  $effect(() => {
    void app.config?.generation;
    const params = id === null ? { destination } : { flow_id: id };
    const mine = ++asked;
    failure = '';
    app.kernel.rpc.call('route.explain', params).then(
      (r) => {
        if (mine === asked) explanation = explain(r, app.config?.config);
      },
      (e: unknown) => {
        if (mine !== asked) return;
        explanation = null;
        failure = e instanceof Error ? e.message : String(e);
      },
    );
  });

  // Explaining again with `resolve` sends a real DNS query (test traffic).
  let resolving = $state(false);
  async function resolve() {
    resolving = true;
    const mine = ++asked;
    const r = await app.run(
      () =>
        app.kernel.rpc.call('route.explain', {
          destination,
          network: row?.flow.network ?? null,
          inbound: row?.flow.inbound || null,
          resolve: true,
        }),
      bare('latency.resolve'),
    );
    resolving = false;
    if (r !== undefined && mine === asked) explanation = explain(r, app.config?.config);
  }

  /**
   * The rule that handles this destination now (null: `final`), where a quick rule
   * goes; for an explanation that stopped at a rule needing a lookup, that rule.
   */
  let handling = $derived.by((): { at: number | null; name: string | null } | undefined => {
    const e = explanation;
    if (!e?.verdict) return undefined;
    const matched = e.verdict.kind === 'pending' ? e.rows.find((r) => r.result === 'pending') : e.matched;
    if (!matched || matched.index === null) return { at: null, name: null };
    return { at: matched.index, name: rules(app.config?.config)[matched.index]?.name ?? null };
  });
</script>

<div class="check">
  <header>
    <h2 class="ellipsis" title={row ? addressOf(row) : target}>{row ? addressOf(row) : target}</h2>
    {#if row}<span class="num">{transportOf(row)} · {row.inlet.title} · #{row.id}</span>{/if}
  </header>
  <RouteTrace
    {explanation}
    outbounds={app.outbounds}
    resolve={{ run: resolve, allowed: app.levelAllows('test_traffic'), busy: resolving }}
    placeholder={failure
      ? tr('无法解释：$1', 'Cannot explain route: $1', 'Не удалось объяснить маршрут: $1', failure)
      : tr('正在解释…', 'Checking route…', 'Проверка маршрута…')}
  />
  {#if host}<QuickRule {host} at={handling?.at} atName={handling?.name ?? null} />{/if}
</div>

<style>
  .check {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }
  header {
    min-width: 0;
  }
  h2 {
    margin: 0;
    font-size: var(--fs-17);
    line-height: 24px;
    font-weight: 600;
  }
  header span {
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t3);
  }
</style>
