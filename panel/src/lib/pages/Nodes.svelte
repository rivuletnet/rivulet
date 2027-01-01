<script lang="ts">
  import { plural, tr } from '../locale';

  import { WORDS } from '../words';
  import { tick } from 'svelte';
  import Button from '../components/Button.svelte';
  import Card from '../components/Card.svelte';
  import PageHeader from '../components/PageHeader.svelte';
  import Tag from '../components/Tag.svelte';
  import Dot from '../components/Dot.svelte';
  import Icon from '../components/Icon.svelte';
  import { ui } from '../stores/ui.svelte';
  import { dotTone, summarize } from '../tailscale';
  import Segmented from '../components/Segmented.svelte';
  import { testable as worthTesting } from '../config-model';
  import { size } from '../format';
  import Latency from '../components/Latency.svelte';
  import { flowsPerGroup } from '../nodes';
  import { useApp } from '../stores/context';
  import NodeForm from '../components/NodeForm.svelte';
  import ConclusionList from '../components/ConclusionList.svelte';
  import { aboutGroup } from '../conclusions';
  import PatchReview from '../components/PatchReview.svelte';
  import { groupMembers, type GroupMember, type PatchOp } from '../patch';
  import { href, router } from '../stores/router.svelte';
  import type { OutboundView } from '../config-model';
  import { phrase } from '../reasons';
  import { autoLine, groupNames, isAuto, membersOf as runtimeMembers } from '../groups';

  const app = useApp();
  const testLabel = tr(WORDS.latencyTest, 'Test', 'Проверить');

  let groups = $derived(app.groups);
  let statuses = $derived(app.runtime?.groups ?? {});
  /**
   * The file's groups, then those only the kernel has (a subscription's own manual group),
   * as the kernel describes them.
   */
  let shown = $derived.by<OutboundView[]>(() => {
    const own = new Map(groups.map((g) => [g.name, g]));
    return groupNames([...own.keys()], statuses).map((name) => {
      // Only the kernel knows these, so it says what type they are.
      const type = statuses[name]?.kind ?? '';
      return (
        own.get(name) ?? {
          name,
          type,
          kind: 'group',
          role: 'group',
          label: app.catalog.label(type),
          address: null,
          insecure: false,
          members: statuses[name]?.members ?? [],
          default: null,
          policy: 'disconnect',
        }
      );
    });
  });
  /** Whether a group type has a default member (`default` in its schema): a manual group. */
  const hasDefault = (type: string | undefined) => !!app.catalog.spec(type ?? '')?.fields.has('default');
  let byTag = $derived(new Map(app.outbounds.map((o) => [o.name, o])));
  const protocolOf = (tag: string) => app.catalog.label(app.imported.get(tag)?.protocol ?? '');

  /** A node's address, after a word when its certificate is not checked. */
  function whereTo(tag: string): string {
    const o = byTag.get(tag);
    const insecure = o ? o.insecure : app.imported.get(tag)?.insecure;
    return [insecure ? WORDS.insecure : null, o?.address].filter(Boolean).join(' · ');
  }
  let others = $derived(app.outbounds.filter((o) => o.role !== 'group'));
  let perGroup = $derived(flowsPerGroup(app.flows.open));
  const canTest = $derived(app.can('outbounds.test'));
  /** Whether the latency of an outbound means anything: not for `block` or groups. */
  // A subscription's node is not in the file; anything but a group is worth a test.
  const testable = (tag: string) => {
    const o = byTag.get(tag);
    return o ? worthTesting(o) : !app.runtime?.groups?.[tag];
  };
  let testingAny = $derived(app.testing.size > 0);

  function test(tags: string[]) {
    void app.run(
      () => app.testLatency(tags),
      tr('测速失败', 'Latency test failed', 'Сбой проверки задержки'),
    );
  }
  let pending = $state<string | null>(null);
  let tailnet = $derived(summarize(app.tailscale));

  // Active flows and bytes per outbound come from `stats.get`; a selector's traffic
  // counts toward the member it chose.
  const flowsOf = (tag: string) => app.statsOf(tag)?.active_flows ?? 0;
  const bytesOf = (tag: string) => {
    const o = app.statsOf(tag);
    return o ? size(o.downloaded_bytes + o.uploaded_bytes) : '—';
  };

  type Policy = 'disconnect' | 'preserve' | 'drain';
  // What happens to flows through the previous member, chosen per switch; starts as the
  // group's configured `connection_policy`.
  let policies = $state<Record<string, Policy>>({});
  const policyOf = (g: (typeof groups)[number]): Policy => policies[g.name] ?? g.policy ?? 'disconnect';

  async function select(g: (typeof groups)[number], member: string) {
    if (app.runtime?.selectors[g.name] === member || !app.can('selector.select')) return;
    pending = `${g.name}/${member}`;
    const connection_policy = policyOf(g);
    await app.run(
      () => app.kernel.rpc.call('selector.select', { group: g.name, member, connection_policy }),
      tr('切换节点失败', 'Could not switch nodes', 'Не удалось сменить узел'),
    );
    pending = null;
  }

  // --- editing groups and nodes

  type Obj = Record<string, unknown>;
  type Group = (typeof groups)[number];
  let editing = $state(false);
  let form = $state<{ original: Obj | null; template?: { node: Obj; from: string } } | null>(null);
  /** A new node with the settings of an existing one, under a name not taken yet. */
  function fromTemplate(node: Obj) {
    const from = String(node.name);
    const taken = new Set(app.outbounds.map((o) => o.name));
    let i = 2;
    while (taken.has(`${from}-${i}`)) i++;
    form = { original: null, template: { node: { ...node, name: `${from}-${i}` }, from } };
  }
  let drafts = $state<Record<string, { members: GroupMember[]; default: string | null }>>({});
  let groupSave = $state<'write' | 'overlay' | null>(null);
  let canEdit = $derived(app.can('overlay.add') || app.can('config.write'));

  let fileConfig = $derived(
    (app.config?.file.config ?? app.config?.config) as { nodes?: Obj[]; groups?: Obj[] } | undefined,
  );
  const fileNode = (name: string): Obj | null => fileConfig?.nodes?.find((o) => o.name === name) ?? null;
  const fileGroup = (name: string): Obj | null => fileConfig?.groups?.find((o) => o.name === name) ?? null;
  const original = (g: Group) => groupMembers(fileGroup(g.name) ?? { members: g.members });
  const membersOf = (g: Group) => drafts[g.name]?.members ?? original(g);
  const firstName = (rows: GroupMember[]) => (typeof rows[0] === 'string' ? rows[0] : null);
  const initial = (g: Group) => g.default ?? firstName(original(g));
  const defaultOf = (g: Group) => (drafts[g.name] ? (drafts[g.name]?.default ?? null) : initial(g));
  function change(g: Group, members: GroupMember[], def: string | null) {
    drafts[g.name] = {
      members,
      default:
        def && (members.includes(def) || (def === g.default && members.some((m) => typeof m !== 'string')))
          ? def
          : firstName(members),
    };
  }
  const setDefault = (g: Group, m: string) => change(g, membersOf(g), m);
  const removeMember = (g: Group, m: GroupMember) =>
    change(
      g,
      membersOf(g).filter((x) => x !== m),
      defaultOf(g),
    );
  const addMember = (g: Group, m: string) => m && change(g, [...membersOf(g), m], defaultOf(g));
  const addable = (g: Group) =>
    app.outbounds.map((o) => o.name).filter((t) => t !== g.name && !membersOf(g).includes(t));

  let changedGroups = $derived(
    groups
      .filter((g) => drafts[g.name])
      .filter((g) => {
        const d = drafts[g.name];
        return (
          JSON.stringify(d?.members) !== JSON.stringify(original(g)) || (d?.default ?? null) !== initial(g)
        );
      })
      .map((g) => g.name),
  );
  let groupWhat = $derived.by(() => {
    const parts: string[] = [];
    for (const tag of changedGroups) {
      const g = groups.find((x) => x.name === tag);
      const d = drafts[tag];
      if (!g || !d) continue;
      const what: string[] = [];
      const contents = (rows: GroupMember[]) =>
        rows
          .map((m) => JSON.stringify(m))
          .sort()
          .join();
      if (contents(d.members) !== contents(original(g))) what.push(tr('成员', 'Members', 'Участники'));
      else if (JSON.stringify(d.members) !== JSON.stringify(original(g)))
        what.push(tr('顺序', 'Order', 'Порядок'));
      if (hasDefault(g.type) && (d.default ?? null) !== initial(g))
        what.push(tr('默认改为 $1', 'Default changed to $1', 'По умолчанию: $1', d.default));
      parts.push(tr('$1：$2', '$1: $2', '$1: $2', tag, what.join(tr('、', ', ', ', '))));
    }
    return parts.join(tr('；', '; ', '; '));
  });
  let groupOps = $derived<PatchOp[]>(
    changedGroups.flatMap((tag) => {
      const base = fileGroup(tag);
      const d = drafts[tag];
      if (!base || !d) return [];
      const value: Obj = { ...base, members: d.members };
      // Only a manual group has a default member.
      if (d.default && hasDefault(groups.find((x) => x.name === tag)?.type)) value.default = d.default;
      else Reflect.deleteProperty(value, 'default');
      return [{ op: 'upsert' as const, section: 'groups' as const, name: tag, value }];
    }),
  );

  // Dragging a member: the row follows the pointer, the others make room.
  let rowEls = $state<Record<string, HTMLElement>>({});
  let drag = $state<{
    group: string;
    from: number;
    to: number;
    dy: number;
    heights: number[];
    tops: number[];
  } | null>(null);
  function startDrag(e: PointerEvent, g: Group, i: number) {
    if (e.button !== 0) return;
    e.preventDefault();
    const el = e.currentTarget as HTMLElement;
    el.setPointerCapture(e.pointerId);
    const n = membersOf(g).length;
    const rects = Array.from({ length: n }, (_, k) => rowEls[`${g.name}/${k}`]?.getBoundingClientRect());
    drag = {
      group: g.name,
      from: i,
      to: i,
      dy: 0,
      heights: rects.map((r) => r?.height ?? 0),
      tops: rects.map((r) => r?.top ?? 0),
    };
    const startY = e.clientY;
    const onMove = (ev: PointerEvent) => {
      if (!drag) return;
      const dy = ev.clientY - startY;
      const center = (drag.tops[drag.from] ?? 0) + dy + (drag.heights[drag.from] ?? 0) / 2;
      let to = 0;
      for (let k = 0; k < drag.tops.length; k++)
        if (k !== drag.from && center > (drag.tops[k] ?? 0) + (drag.heights[k] ?? 0) / 2) to++;
      drag = { ...drag, dy, to };
    };
    const onUp = () => {
      el.removeEventListener('pointermove', onMove);
      el.removeEventListener('pointerup', onUp);
      el.removeEventListener('pointercancel', onUp);
      const d = drag;
      drag = null;
      if (d && d.to !== d.from) move(g, d.from, d.to);
    };
    el.addEventListener('pointermove', onMove);
    el.addEventListener('pointerup', onUp);
    el.addEventListener('pointercancel', onUp);
  }
  function move(g: Group, from: number, to: number) {
    const list = [...membersOf(g)];
    const [m] = list.splice(from, 1);
    if (m === undefined) return;
    list.splice(to, 0, m);
    change(g, list, defaultOf(g));
  }
  function gripKey(e: KeyboardEvent, g: Group, i: number) {
    if (e.key !== 'ArrowUp' && e.key !== 'ArrowDown') return;
    e.preventDefault();
    const to = i + (e.key === 'ArrowUp' ? -1 : 1);
    if (to < 0 || to >= membersOf(g).length) return;
    move(g, i, to);
    void tick().then(() =>
      (rowEls[`${g.name}/${to}`]?.querySelector('.grip') as HTMLElement | null)?.focus(),
    );
  }
  function shift(i: number): number {
    if (!drag || i === drag.from) return 0;
    const h = drag.heights[drag.from] ?? 0;
    if (drag.from < i && i <= drag.to) return -h;
    if (drag.to <= i && i < drag.from) return h;
    return 0;
  }

  $effect(() => {
    const target = router.param;
    if (!target) return;
    void tick().then(() => document.getElementById(`group-${target}`)?.scrollIntoView({ block: 'start' }));
  });
</script>

<div class="page">
  <PageHeader
    title={editing ? tr('节点和组', 'Nodes and groups', 'Узлы и группы') : tr(WORDS.node, 'Nodes', 'Узлы')}
  >
    {#snippet actions()}
      {#if editing}
        <Button onclick={() => ((editing = false), (form = null), (drafts = {}))}>
          {tr('完成', 'Done', 'Готово')}
        </Button>
      {:else}
        <Button icon="edit" onclick={() => (editing = true)} disabled={!canEdit}>
          {tr('编辑组和节点', 'Edit groups and nodes', 'Изменить группы и узлы')}
        </Button>
      {/if}
      <Button
        variant="primary"
        icon="plus"
        onclick={() => ((editing = true), (form = { original: null }))}
        disabled={!canEdit}
      >
        {tr('添加节点', 'Add node', 'Добавить узел')}
      </Button>
      <Button
        icon="bolt"
        onclick={() => test([])}
        disabled={!canTest || testingAny}
        title={canTest
          ? tr('测每个选择组的成员', 'Test members of every group', 'Проверить участников всех групп')
          : tr(
              '这个账号不能产生测试流量',
              'This account cannot generate test traffic',
              'Нет прав на создание тестового трафика',
            )}
      >
        {testingAny ? tr('正在测速…', 'Testing…', 'Проверка…') : tr('全部测速', 'Test all', 'Проверить все')}
      </Button>
    {/snippet}
  </PageHeader>

  {#if ui.phone && tailnet}
    <!-- The tab bar has no room for Tailscale; phones reach it from here and from 概览. -->
    <a class="ts-row" href={href('tailscale')}>
      <Icon name="tailnet" />
      <span class="ts-text">
        <span class="ts-name">Tailscale</span>
        <span class="ts-sub num">
          <Dot tone={dotTone(tailnet.tone)} />{tailnet.label}{tailnet.running
            ? tr(' · $1 个在线', ' · $1 online', ' · в сети: $1', tailnet.online)
            : ''}
        </span>
      </span>
      <Icon name="chevron-right" />
    </a>
  {/if}

  <div class="split" class:editing>
    <div class="col">
      {#each editing ? groups : shown as g (g.name)}
        {@const status = statuses[g.name]}
        {@const auto = isAuto(status)}
        {@const current = app.runtime?.selectors[g.name] ?? (status ? status.tcp : g.default)}
        {@const live = runtimeMembers(status, g.members)}
        <div id="group-{g.name}" class="anchor">
          <Card flush label={g.name}>
            {#snippet header()}
              <div class="ghead">
                <span class="gtitle">
                  <span class="gname">{g.name}</span>
                  {#if !groups.some((x) => x.name === g.name)}
                    <Tag size="xs">
                      {app.subscriptions.some((x) => x.name === g.name) ? WORDS.subscription : g.label}
                    </Tag>
                  {:else if auto}
                    <Tag size="xs">{g.label}</Tag>
                  {/if}
                </span>
                <span class="gmeta num">
                  {plural(
                    perGroup[g.name] ?? 0,
                    '条连接',
                    ['connection', 'connections'],
                    ['подключение', 'подключения', 'подключений'],
                  )}
                </span>
              </div>
              <Button
                size="sm"
                icon="bolt"
                onclick={() => test([g.name])}
                disabled={!canTest || live.some((m) => app.testing.has(m))}
                title={canTest
                  ? tr(
                      '测 $1 的所有成员',
                      'Test all members of $1',
                      'Проверить всех участников группы «$1»',
                      g.name,
                    )
                  : tr(
                      '这个账号不能产生测试流量',
                      'This account cannot generate test traffic',
                      'Нет прав на создание тестового трафика',
                    )}
              >
                {testLabel}
              </Button>
              {#if !auto}
                <div class="policy">
                  <span class="policy-label">
                    {tr('切换时旧连接', 'Existing connections', 'Подключения')}
                  </span>
                  <Segmented
                    label={tr(
                      '切换时旧连接怎么处理',
                      'How to handle existing connections when switching',
                      'Что делать с подключениями при переключении',
                    )}
                    size="sm"
                    value={policyOf(g)}
                    disabled={!app.can('selector.select')}
                    options={[
                      { value: 'disconnect', label: tr('断开', 'Close', 'Закрыть') },
                      { value: 'preserve', label: tr('保留', 'Keep', 'Оставить') },
                      { value: 'drain', label: tr('自然结束', 'Drain', 'Завершить') },
                    ]}
                    onchange={(p) => (policies[g.name] = p)}
                  />
                </div>
              {/if}
            {/snippet}
            {#if !editing}
              <ConclusionList items={aboutGroup(app.conclusions, g.name, live)} />
              {#if status?.tcp && status.tcp === current && !status.udp}
                <div class="auto">{phrase('group.no_udp_member', { group: g.name })}</div>
              {/if}
            {/if}
            {#if auto && status && !editing}
              {@const line = autoLine(status, app.now, app.memberName)}
              <div class="auto num">
                <span class="chosen"><span class="net">TCP</span>{line.tcp}</span>
                {#if line.udp}<span class="chosen"><span class="net">UDP</span>{line.udp}</span>{/if}
                <span class="probe">{line.probe}</span>
                <span class="use">
                  <Dot tone={line.inUse ? 'ok' : 'muted'} />{line.inUse
                    ? tr('在用', 'In use', 'Выбран')
                    : tr('空闲', 'Idle', 'Простой')}
                </span>
              </div>
            {/if}
            {#if editing}
              {@const list = membersOf(g)}
              {@const def = defaultOf(g)}
              <ol class="members edit" class:dragging={drag?.group === g.name}>
                {#each list as row, i (row)}
                  {@const source = typeof row !== 'string'}
                  {@const m = typeof row === 'string' ? row : row.subscription}
                  {@const o = source ? undefined : byTag.get(m)}
                  <li
                    bind:this={rowEls[`${g.name}/${i}`]}
                    class:lifted={drag?.group === g.name && drag.from === i}
                    style:transform={drag?.group === g.name
                      ? `translateY(${drag.from === i ? drag.dy : shift(i)}px)`
                      : undefined}
                  >
                    <button
                      type="button"
                      class="grip"
                      aria-label={tr(
                        '调整 $1 在 $2 里的顺序：拖动，或按上下方向键',
                        'Reorder $1 in $2 by dragging or using the up and down arrows',
                        'Переместите $1 в группе $2 мышью или стрелками вверх и вниз',
                        m,
                        g.name,
                      )}
                      onpointerdown={(e) => startDrag(e, g, i)}
                      onkeydown={(e) => gripKey(e, g, i)}
                    >
                      <Icon name="grip" size={14} />
                    </button>
                    {#if auto || source}<span></span>{:else}
                      <button
                        type="button"
                        class="star"
                        class:on={def === m}
                        aria-pressed={def === m}
                        aria-label={tr(
                          '$1：$2',
                          '$1: $2',
                          '$1: $2',
                          def === m
                            ? tr('默认节点', 'Default node', 'Узел по умолчанию')
                            : tr('设为默认', 'Set as default', 'По умолчанию'),
                          m,
                        )}
                        title={def === m
                          ? tr('默认节点', 'Default node', 'Узел по умолчанию')
                          : tr('设为默认', 'Set as default', 'По умолчанию')}
                        onclick={() => setDefault(g, m)}
                      >
                        <Icon name="star" size={14} filled={def === m} />
                      </button>
                    {/if}
                    <span class="name ellipsis">{m}</span>
                    <span class="proto">
                      {#if source}<Tag size="xs">{WORDS.subscription}</Tag>{:else if o}<Tag size="xs">
                          {o.label}
                        </Tag>{/if}
                    </span>
                    <span class="test">
                      {#if !source && testable(m)}
                        <Latency
                          result={app.latency[m]}
                          testing={app.testing.has(m)}
                          now={app.now}
                          tag={m}
                          disabled={!canTest}
                          ontest={() => test([m])}
                        />
                      {/if}
                    </span>
                    <button
                      type="button"
                      class="drop"
                      aria-label={tr('把 $1 移出 $2', 'Remove $1 from $2', 'Убрать $1 из $2', m, g.name)}
                      title={tr('移出这个组', 'Remove from group', 'Убрать из группы')}
                      onclick={() => removeMember(g, row)}
                      disabled={list.length < 2}
                    >
                      <Icon name="close" size={14} />
                    </button>
                  </li>
                {/each}
              </ol>
              {#if addable(g).length}
                <label class="add-member">
                  <span>{tr('加入成员', 'Add member', 'Добавить участника')}</span>
                  <select
                    value=""
                    onchange={(e) => {
                      addMember(g, e.currentTarget.value);
                      e.currentTarget.value = '';
                    }}
                  >
                    <option value="">{tr('选择…', 'Choose…', 'Выбрать…')}</option>
                    {#each addable(g) as t (t)}<option value={t}>{t}</option>{/each}
                  </select>
                </label>
              {/if}
            {:else if auto}
              <ul
                class="members"
                aria-label={tr('$1的成员', 'Members of $1', 'Участники группы «$1»', g.name)}
              >
                {#each live as m (m)}
                  {@const o = byTag.get(m)}
                  {@const selected = current === m}
                  <li class:selected-row={selected}>
                    <div class="pick" class:selected>
                      <span class="mark" aria-label={selected ? tr('在用', 'In use', 'Выбран') : undefined}>
                        {#if selected}<Icon name="check" size={14} />{/if}
                      </span>
                      <span class="name ellipsis">
                        {app.memberName(m)}
                        {#if status?.udp === m && status.udp !== status.tcp}<Tag size="xs" tone="accent">
                            UDP
                          </Tag>{/if}
                      </span>
                      <span class="proto">
                        {#if o}<Tag size="xs">{o.label}</Tag>{:else if app.imported.has(m)}<Tag size="xs">
                            {protocolOf(m)}
                          </Tag>{/if}
                      </span>
                      <span class="server ellipsis">{whereTo(m)}</span>
                      <span class="flows num">{flowsOf(m)}</span>
                      <span class="lat num">{bytesOf(m)}</span>
                    </div>
                    <span class="test">
                      {#if testable(m)}
                        <Latency
                          result={app.latency[m]}
                          testing={app.testing.has(m)}
                          now={app.now}
                          tag={m}
                          disabled={!canTest}
                          ontest={() => test([m])}
                        />
                      {/if}
                    </span>
                  </li>
                {/each}
              </ul>
            {:else}
              <ul
                class="members"
                role="radiogroup"
                aria-label={tr('$1的成员', 'Members of $1', 'Участники группы «$1»', g.name)}
              >
                {#each live as m (m)}
                  {@const o = byTag.get(m)}
                  {@const selected = current === m}
                  <li class:selected-row={selected}>
                    <button
                      type="button"
                      role="radio"
                      aria-checked={selected}
                      class:selected
                      disabled={!app.can('selector.select')}
                      onclick={() => select(g, m)}
                    >
                      <span class="radio" aria-hidden="true"></span>
                      <span class="name ellipsis">{app.memberName(m)}</span>
                      <span class="proto">
                        {#if o}<Tag size="xs">{o.label}</Tag>{:else if app.imported.has(m)}<Tag size="xs">
                            {protocolOf(m)}
                          </Tag>{/if}
                      </span>
                      <span class="server ellipsis">{whereTo(m)}</span>
                      <span class="flows num">{flowsOf(m)}</span>
                      <span class="lat num">
                        {pending === `${g.name}/${m}` ? tr('切换中', 'Switching', 'Смена') : bytesOf(m)}
                      </span>
                    </button>
                    <span class="test">
                      {#if testable(m)}
                        <Latency
                          result={app.latency[m]}
                          testing={app.testing.has(m)}
                          now={app.now}
                          tag={m}
                          disabled={!canTest}
                          ontest={() => test([m])}
                        />
                      {/if}
                    </span>
                  </li>
                {/each}
              </ul>
            {/if}
          </Card>
        </div>
      {/each}

      <Card flush title={tr('所有出口', 'All outbounds', 'Все выходы')}>
        <ul class="members plain all">
          <li class="head" aria-hidden="true">
            <div class="cols">
              <span></span>
              <span>{tr('名字', 'Name', 'Имя')}</span>
              <span>{tr('类型', 'Type', 'Тип')}</span>
              <span>{tr('服务器', 'Server', 'Сервер')}</span>
              <span class="r stat">{tr('连接', 'Connections', 'Подключения')}</span>
              <span class="r stat">{tr('累计流量', 'Total traffic', 'Общий трафик')}</span>
            </div>
            <span class="cols-latency">{tr('延迟', 'Latency', 'Задержка')}</span>
          </li>
          {#each others as o (o.name)}
            <li>
              <div class="row">
                <span></span>
                <span class="name ellipsis">
                  {#if editing && o.role === 'node'}
                    <button
                      type="button"
                      class="edit-link"
                      onclick={() => (form = { original: fileNode(o.name) })}
                    >
                      {o.name}
                    </button>
                  {:else}{o.name}{/if}
                </span>
                <span class="proto"><Tag size="xs">{o.label}</Tag></span>
                <span class="server ellipsis">{whereTo(o.name)}</span>
                <span class="flows num stat">{flowsOf(o.name)}</span>
                <span class="lat num stat">{bytesOf(o.name)}</span>
              </div>
              <span class="test">
                {#if testable(o.name)}
                  <Latency
                    result={app.latency[o.name]}
                    testing={app.testing.has(o.name)}
                    now={app.now}
                    tag={o.name}
                    disabled={!canTest}
                    ontest={() => test([o.name])}
                  />
                {/if}
              </span>
            </li>
          {/each}
        </ul>
      </Card>
    </div>
    {#if editing}
      <div class="side">
        {#if groupOps.length}
          <Card highlight label={tr('组的改动', 'Group changes', 'Изменения групп')}>
            <div class="pane">
              <div class="pane-head"><h2>{tr('组的改动', 'Group changes', 'Изменения групп')}</h2></div>
              <p class="small">{groupWhat}</p>
              {#if groupSave}
                <PatchReview
                  ops={groupOps}
                  mode={groupSave}
                  note={tr(
                    '调整选择组 $1',
                    'Edit group $1',
                    'Изменить группу $1',
                    changedGroups.join(tr('、', ', ', ', ')),
                  )}
                  ondone={() => {
                    drafts = {};
                    groupSave = null;
                  }}
                  oncancel={() => (groupSave = null)}
                />
              {:else}
                <div class="actions">
                  <Button onclick={() => (groupSave = 'overlay')} disabled={!app.can('overlay.add')}>
                    {tr('临时应用', 'Apply temporarily', 'Применить временно')}
                  </Button>
                  <Button
                    variant="primary"
                    onclick={() => (groupSave = 'write')}
                    disabled={!app.can('config.write')}
                  >
                    {tr('写进配置', 'Save to configuration', 'Записать в конфигурацию')}
                  </Button>
                  <span class="grow"></span>
                  <Button variant="ghost" onclick={() => (drafts = {})}>
                    {tr('放弃', 'Discard', 'Отбросить')}
                  </Button>
                </div>
              {/if}
            </div>
          </Card>
        {/if}
        <Card highlight={!!form} label={WORDS.node}>
          {#if form}
            {#key form}
              <NodeForm
                original={form.original}
                template={form.template}
                onclose={() => (form = null)}
                ontemplate={fromTemplate}
              />
            {/key}
          {:else}
            <div class="pane">
              <p class="small">
                {tr(
                  '拖动调整组里的顺序，点星标设默认节点。这里改的是配置，和平时切换当前节点不同。',
                  'Drag to reorder group members. Select the star to set the default node. This edits the configuration. It does not switch the active node.',
                  'Перетаскивайте узлы для изменения порядка. Звёздочка задаёт узел по умолчанию. Это меняет конфигурацию без переключения активного узла.',
                )}
              </p>
              <div class="actions">
                <Button variant="primary" icon="plus" onclick={() => (form = { original: null })}>
                  {tr('添加节点', 'Add node', 'Добавить узел')}
                </Button>
              </div>
            </div>
          {/if}
        </Card>
      </div>
    {/if}
  </div>
  <p class="foot">
    {tr(
      '累计流量从内核启动算起。延迟是经这个出口访问测试地址、到收到响应头为止的时间，只在点「$1」时测； 绿点快于 200 ms，橙点 200–500 ms，红点更慢或失败。切换时旧连接的处理默认是各选择组配置里的 connection_policy，可以在组的右上角按这一次改。',
      'Traffic totals start when the core starts. Latency measures time to response headers from the test URL via this outbound when you select “$1”. Green is under 200 ms, orange is 200–500 ms, red is slower or failed. The group’s connection_policy controls existing connections by default. Override it for one switch in the upper right.',
      'Трафик считается с запуска ядра. По кнопке «$1» измеряется время до получения заголовков ответа от тестового адреса через этот выход. Зелёный — до 200 мс, оранжевый — 200–500 мс, красный — дольше или сбой. Действие с подключениями задаёт connection_policy группы. Для одного переключения его можно изменить справа вверху.',
      testLabel,
    )}
  </p>
</div>

<style>
  .page {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }
  .ts-row {
    display: grid;
    grid-template-columns: 16px minmax(0, 1fr) 16px;
    column-gap: 12px;
    align-items: center;
    min-height: 56px;
    padding: 0 14px 0 16px;
    border-radius: var(--r-card);
    background: var(--panel-card);
    border: 1px solid var(--line);
    color: var(--t1);
  }
  .ts-row:hover {
    text-decoration: none;
  }
  .ts-row > :global(svg) {
    color: var(--t3);
  }
  .ts-row > :global(svg:last-child) {
    color: var(--t4);
  }
  .ts-text {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .ts-name {
    font-size: var(--fs-14);
    line-height: 20px;
    font-weight: 500;
  }
  .ts-sub {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t3);
  }
  .split {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }
  .split.editing {
    display: grid;
    grid-template-columns: minmax(0, 1.35fr) minmax(0, 1fr);
    align-items: start;
  }
  .col,
  .side {
    display: flex;
    flex-direction: column;
    gap: 16px;
    min-width: 0;
  }
  .side {
    position: sticky;
    top: 16px;
  }
  .pane {
    padding: 16px 0;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .pane-head h2 {
    margin: 0;
    font-size: var(--fs-14);
    font-weight: 600;
  }
  .small {
    margin: 0;
    font-size: var(--fs-12);
    line-height: 18px;
    color: var(--t3);
  }
  .actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }
  .grow {
    flex: 1;
  }
  .members.edit li {
    position: relative;
    grid-template-columns: 16px 18px minmax(0, 1fr) auto 96px 24px;
    gap: 10px;
    padding: 0 10px 0 14px;
    min-height: 40px;
    background: var(--panel-card);
  }
  .members.edit li .test {
    padding-right: 0;
  }
  .dragging li {
    transition: transform 0.15s ease;
  }
  .dragging li.lifted {
    transition: none;
    z-index: 2;
    background: var(--panel-raised2);
    box-shadow: var(--shadow-lift);
    border-radius: var(--r-control);
  }
  .grip,
  .star,
  .drop {
    display: grid;
    place-items: center;
    border: 0;
    background: none;
    padding: 0;
    color: var(--t4);
    cursor: pointer;
  }
  .grip {
    cursor: grab;
    touch-action: none;
    height: 28px;
  }
  .star.on {
    color: var(--temporary);
  }
  .star:not(.on) {
    opacity: 0.5;
  }
  .drop:disabled {
    opacity: 0.3;
    cursor: default;
  }
  .add-member {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 14px 10px;
    border-top: 1px solid var(--line);
    font-size: var(--fs-12);
    color: var(--t3);
  }
  .add-member select {
    height: 26px;
    border-radius: var(--r-small);
    background: var(--panel-raised);
    border: 1px solid var(--line);
    color: var(--t1);
    font: inherit;
    font-size: var(--fs-12);
  }
  .name:has(.edit-link) {
    display: flex;
  }
  .edit-link {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    border: 0;
    background: none;
    padding: 0;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
  }
  @media (max-width: 900px) {
    .split.editing {
      display: flex;
    }
    .side {
      position: static;
      order: -1;
    }
  }
  .anchor {
    scroll-margin-top: 16px;
  }
  .ghead {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: baseline;
    gap: 10px;
    padding: 4px 0;
  }
  .gtitle {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .policy {
    display: flex;
    flex-wrap: wrap;
    max-width: 100%;
    align-items: center;
    gap: 8px;
    flex: none;
  }
  .policy-label {
    font-size: var(--fs-12);
    color: var(--t4);
  }
  .gname {
    font-size: var(--fs-14);
    line-height: 20px;
    font-weight: 600;
  }
  .gmeta {
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t4);
  }
  .members {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .members li {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 96px;
    align-items: center;
    border-top: 1px solid var(--line);
  }
  .members li.selected-row {
    background: var(--accent-tint-weak);
  }
  .test {
    display: flex;
    justify-content: flex-end;
    padding-right: 10px;
  }
  .cols-latency {
    padding-right: 16px;
    font-size: var(--fs-11);
    text-align: right;
    color: var(--t4);
  }
  .members button,
  .members .pick,
  .row,
  .cols {
    display: grid;
    grid-template-columns: 16px minmax(120px, 1.2fr) 96px minmax(0, 1.4fr) 84px 96px;
    column-gap: 12px;
    align-items: center;
    width: 100%;
    height: var(--h-row);
    padding: 0 16px;
    border: 0;
    background: transparent;
    color: var(--t1);
    font-size: var(--fs-13);
    text-align: left;
  }
  .members button:hover:not(:disabled) {
    background: var(--panel-hover);
  }
  .members button:disabled {
    cursor: default;
  }
  .cols {
    height: 28px;
    font-size: var(--fs-11);
    color: var(--t4);
  }

  .r {
    text-align: right;
  }
  .radio {
    width: 14px;
    height: 14px;
    border-radius: 50%;
    border: 1.5px solid var(--t4);
  }
  .selected .radio {
    border: 4px solid var(--accent);
    background: var(--on-accent);
  }
  .selected .name {
    font-weight: 500;
  }
  .pick .name {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .mark {
    display: grid;
    place-items: center;
    color: var(--accent-text);
  }
  .auto {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 16px;
    padding: 0 16px 10px;
    font-size: var(--fs-12);
    line-height: 18px;
    color: var(--t3);
  }
  .chosen {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-13);
    color: var(--t1);
  }
  .net {
    padding: 0 4px;
    border-radius: 4px;
    background: var(--panel-raised2);
    font-size: var(--fs-11);
    line-height: 16px;
    color: var(--t3);
  }
  .use {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .server {
    font-size: var(--fs-12);
    color: var(--t4);
  }
  .flows {
    text-align: right;
    font-size: var(--fs-12);
    color: var(--t3);
  }
  .lat {
    display: inline-flex;
    align-items: center;
    justify-content: flex-end;
    gap: 6px;
    font-size: var(--fs-12);
    color: var(--t2);
  }
  /* Beside the editing pane the list is narrow: the counts give way to the server. */
  .all {
    container-type: inline-size;
  }
  @container (max-width: 680px) {
    :where(.all) .row,
    :where(.all) .cols {
      grid-template-columns: 16px minmax(88px, 1fr) 96px minmax(0, 1.6fr);
    }
    :where(.all) .stat {
      display: none;
    }
  }
  .foot {
    margin: 0;
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t4);
  }
  @media (max-width: 760px) {
    .members button,
    .members .pick,
    .row {
      grid-template-columns: 16px minmax(0, 1fr) auto;
      column-gap: 10px;
      height: 48px;
    }
    .members li {
      grid-template-columns: minmax(0, 1fr) 88px;
    }
    .server,
    .flows,
    .lat,
    .members li.head {
      display: none;
    }
    .name {
      font-size: var(--fs-14);
    }
    .ghead {
      /* At its own width, so the controls that do not fit beside it go to the next line. */
      flex: 1 0 auto;
      flex-direction: column;
      gap: 0;
      padding: 8px 0;
    }
    .policy {
      padding-bottom: 8px;
    }
  }
</style>
