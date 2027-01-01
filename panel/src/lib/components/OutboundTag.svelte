<script lang="ts">
  import { tr } from '../locale';

  import { WORDS } from '../words';
  // Where a rule sends flows, colored by what it means: direct in green, a rejection in
  // red, anything through a node or group in blue.
  import { useApp } from '../stores/context';
  import Tag from './Tag.svelte';

  interface Props {
    tag?: string;
    reject?: boolean;
    /** The rule's name, shown before the target: `quic · 拦截`. */
    prefix?: string;
  }
  let { tag = '', reject = false, prefix }: Props = $props();
  const app = useApp();

  let role = $derived(app.outbounds.find((o) => o.name === tag)?.role ?? null);
  let tone = $derived<'ok' | 'danger' | 'accent' | 'neutral'>(
    reject || role === 'block' ? 'danger' : role === 'direct' ? 'ok' : role ? 'accent' : 'neutral',
  );
  let text = $derived(
    reject ? tr('拦截', 'Block', 'Блок') : role === 'direct' && tag === 'direct' ? WORDS.direct : tag || '—',
  );
</script>

<Tag {tone} size="xs" title={reject ? tr('拦截连接', 'Block connection', 'Заблокировать подключение') : tag}>
  {prefix ? `${prefix} · ${text}` : text}
</Tag>
