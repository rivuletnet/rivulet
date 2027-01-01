<script lang="ts">
  import { tr } from '../locale';

  import { ruleNumber, WORDS } from '../words';
  import { onMount, tick } from 'svelte';
  import Dialog from '../components/Dialog.svelte';
  import { fill, message } from '../text';
  import { groups, ruleLines, type Group } from '../rule-layout';
  import type { ConfigView, HitCount, RouteHits, RuleFinding, RuleSetMatch } from '../api/schema.gen';
  import Button from '../components/Button.svelte';
  import Card from '../components/Card.svelte';
  import ExpirySelect, { DEFAULT_EXPIRY, expiryLabel } from '../components/ExpirySelect.svelte';
  import Icon from '../components/Icon.svelte';
  import OutboundTag from '../components/OutboundTag.svelte';
  import PageHeader from '../components/PageHeader.svelte';
  import PatchReview from '../components/PatchReview.svelte';
  import RouteImpact from '../components/RouteImpact.svelte';
  import RouteTrace from '../components/RouteTrace.svelte';
  import RuleEditor from '../components/RuleEditor.svelte';
  import Segmented from '../components/Segmented.svelte';
  import Switch from '../components/Switch.svelte';
  import Tag from '../components/Tag.svelte';
  import { finalOutbound } from '../config-model';
  import { asDestination, explain, type Explanation } from '../explain';
  import { ago, count, span } from '../format';
  import { overlayTitle } from '../history';
  import { canonical, type PatchOp } from '../patch';
  import {
    describeConditions,
    draftProblem,
    fieldOf,
    findingNote,
    fromDraft,
    insertChange,
    moveChange,
    neverMatches,
    origins,
    removeChange,
    replaceChange,
    toDraft,
    type RuleChange,
    type RuleDraft,
    type RuleOrigin,
  } from '../rule-edit';
  import { useApp } from '../stores/context';
  import { href, router } from '../stores/router.svelte';
  import { ui } from '../stores/ui.svelte';

  const app = useApp();

  type Obj = Record<string, unknown>;
  const rulesOf = (c: unknown): Obj[] => {
    const list = c && typeof c === 'object' ? (c as Obj).rules : null;
    return Array.isArray(list) ? (list as Obj[]) : [];
  };

  let hits = $state<RouteHits | null>(null);
  let findings = $state<RuleFinding[]>([]);
  let query = $state('');
  let filter = $state<'all' | 'hit' | 'off'>('all');

  /** The rule being edited: its effective position, or `new`. */
  let selected = $state<number | 'new' | null>(null);
  let draft = $state<RuleDraft | null>(null);
  let baseline = $state('');
  let newAt = $state(0);
  let removing = $state(false);
  let move = $state<{ from: number; to: number } | null>(null);
  let review = $state(false);
  let busy = $state(false);
  let expires = $state<number | null>(DEFAULT_EXPIRY);

  // Keep indices, comments and patches on the same generation while editing.
  let base = $state.raw<ConfigView | null>(null);
  let model = $derived(base ?? app.config);
  let list = $derived(origins(model?.config, model?.file.config, model?.overlays ?? [], model?.rule_blocks));
  let fileRules = $derived(rulesOf(model?.file.config));
  let blocks = $derived(groups(list, model?.rule_blocks));
  let currentGroup = $derived(typeof selected === 'number' ? blocks[selected] : undefined);
  let comments = $derived(new Map(model?.rule_comments?.map((c) => [c.index, c])));
  let lines = $derived(list.map((o) => ruleLines(o, comments.get(o.index), app.ruleSets)));
  let comment = $state('');
  let original = $state('');
  let pending = $state(false);
  let block = $state<{ first: number; side: 'above' | 'below'; last?: number } | null>(null);
  let noteChanged = $derived(comment !== original);
  let resume = $state<(() => void) | null>(null);
  let side: HTMLElement;
  let previous: HTMLElement | null = null;
  let canWrite = $derived(app.can('config.write') && !!model?.file.path && model.file.from_file);
  let finalTag = $derived(finalOutbound(model?.config));
  let temporary = $derived(list.filter((o) => o.overlay).length);
  let shadowed = $derived(new Map(findings.filter((f) => f.policy === 'route').map((f) => [f.rule, f])));

  async function loadHits() {
    try {
      hits = await app.kernel.rpc.call('route.hits', {});
    } catch {
      // Older kernels have no counts; the column stays empty.
    }
  }

  onMount(() => {
    void loadHits();
    const t = setInterval(() => void loadHits(), 5000);
    router.guard = hold;
    return () => {
      cancelDrag();
      clearInterval(t);
      router.guard = undefined;
    };
  });

  // Findings for the rules in effect: an empty patch checks the configuration as it is.
  $effect(() => {
    const generation = app.config?.generation;
    if (generation === undefined || !app.can('config.plan')) return;
    void loadHits();
    app.kernel.rpc.call('config.plan', { patch: '[]' }).then(
      (p) => (findings = p.findings ?? []),
      () => (findings = []),
    );
  });

  // Counts follow a rule by its name (unique in a valid configuration), so they stay with
  // it when rules move; an unnamed rule falls back to its position.
  let hitsByName = $derived(
    new Map((hits?.rules ?? []).filter((h) => h.name).map((h) => [h.name as string, h])),
  );
  function hitOf(o: RuleOrigin) {
    const name = typeof o.rule.name === 'string' ? o.rule.name : null;
    if (name) return hitsByName.get(name) ?? null;
    const h = hits?.rules[o.index];
    return h && !h.name ? h : null;
  }
  let maxHits = $derived(Math.max(1, hits?.final.hits ?? 0, ...(hits?.rules.map((h) => h.hits) ?? [0])));

  // --- the list, with a pending move shown in place

  let ordered = $derived.by(() => {
    if (!move) return list;
    const rest = list.filter((_, i) => i !== move?.from);
    rest.splice(move.to, 0, list[move.from] as RuleOrigin);
    return rest;
  });

  let positions = $derived(new Map(ordered.map((o, i) => [o.index, i])));
  // A pending move joins the destination block. Do not repeat the
  // source heading in the middle of another block.
  let displayedGroups = $derived.by(() => {
    const copy = blocks.slice();
    if (move) {
      const anchor = ordered.slice(move.to + 1).find((o) => o.fileIndex !== null) ?? ordered[move.to - 1];
      if (anchor) copy[move.from] = blocks[anchor.index] as Group;
    }
    return copy;
  });
  let destination = $derived(asDestination(query));
  let shown = $derived(
    ordered.filter((o) => {
      if (filter === 'hit' && !(hitOf(o)?.hits ?? 0)) return false;
      if (filter === 'off' && o.rule.disabled !== true) return false;
      if (!query.trim() || destination) return true;
      const q = query.trim().toLowerCase();
      return `${String(o.rule.name ?? '')} ${describeConditions(o.rule)} ${String(o.rule.to ?? '')} ${comments.get(o.index)?.text ?? ''} ${blocks[o.index]?.above ?? ''} ${blocks[o.index]?.below ?? ''}`
        .toLowerCase()
        .includes(q);
    }),
  );

  // --- trying a destination

  let explanation = $state<Explanation | null>(null);
  let inSets = $state<RuleSetMatch | null>(null);
  let trying = $state('');
  $effect(() => {
    void app.config?.generation;
    const d = destination;
    explanation = null;
    inSets = null;
    trying = '';
    if (!d) return;
    const host = d.replace(/:\d+$/, '').replace(/^\[|\]$/g, '');
    const timer = setTimeout(() => {
      app.kernel.rpc.call('route.explain', { destination: d }).then(
        (r) => {
          if (d === destination) explanation = explain(r, app.config?.config);
        },
        (e: unknown) => (trying = e instanceof Error ? e.message : String(e)),
      );
      app.kernel.rpc.call('rule_set.match', { target: host }).then(
        (r) => {
          if (d === destination) inSets = r;
        },
        () => (inSets = null),
      );
    }, 250);
    return () => clearTimeout(timer);
  });
  let matchedIndex = $derived(explanation?.matched?.index ?? null);

  // --- editing

  function focusPane() {
    void tick().then(() => {
      const heading = side?.querySelector<HTMLElement>('.edit h2');
      heading?.focus({ preventScroll: true });
      heading?.closest('.edit')?.scrollIntoView({ block: 'nearest' });
    });
  }

  function begin() {
    previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    discard(false);
    base = app.config;
  }

  function select(o: RuleOrigin, on?: boolean) {
    if (on !== undefined && selected === o.index && draft && !review && !removing) {
      draft.disabled = !on;
      return;
    }
    if (on === undefined && selected === o.index) {
      focusPane();
      return;
    }
    if (hold(() => select(o, on))) return;
    begin();
    const current = locate(o);
    if (!current) {
      discard();
      return;
    }
    selected = current.index;
    if (previous?.closest('dialog') || previous === document.body)
      previous =
        rows[shown.findIndex((r) => r.index === current.index)]?.querySelector<HTMLElement>('.main') ?? null;
    draft = toDraft(current.rule);
    baseline = canonical(fromDraft(draft));
    original = comment = comments.get(current.index)?.text ?? '';
    if (on !== undefined) draft.disabled = !on;
    focusPane();
  }

  function locate(o: RuleOrigin) {
    const key = canonical(o.rule);
    const matches = list.filter((r) => canonical(r.rule) === key);
    return matches.length === 1 ? matches[0] : matches.find((r) => r.index === o.index);
  }

  function create() {
    if (hold(create)) return;
    begin();
    selected = 'new';
    newAt = list.length;
    draft = toDraft({});
    baseline = canonical(fromDraft(draft));
    focusPane();
  }

  function editBlock(group: Group, side: 'above' | 'below', at?: number) {
    // A write or reorder may change the file positions while the dialog is open.
    const anchor = list.find((o) => o.fileIndex === (at ?? group.fileFirst));
    if (
      hold(() => {
        const next = anchor && locate(anchor);
        const target = next && blocks[next.index];
        if (next && next.fileIndex !== null && target)
          editBlock(target, side, at === undefined ? undefined : next.fileIndex);
      })
    )
      return;
    const first = at ?? group.fileFirst;
    if (first === null) return;
    begin();
    block = { first, side, last: at };
    original = comment = at === undefined ? (group[side] ?? '') : '';
    focusPane();
  }

  function discard(restore = true) {
    selected = null;
    draft = null;
    move = null;
    removing = review = pending = false;
    comment = original = '';
    block = null;
    keeping = null;
    base = null;
    if (restore) previous?.focus();
  }

  function hold(next: () => void): boolean {
    cancelDrag();
    if (busy || app.undoing || resume) return true;
    if (pending && document.activeElement instanceof HTMLInputElement) document.activeElement.blur();
    if (!change && !pending) return false;
    resume = next;
    return true;
  }

  function continueEditing() {
    resume = null;
    focusPane();
  }

  function leave() {
    const next = resume;
    resume = null;
    discard(!next);
    next?.();
  }

  async function saved(generation: number) {
    busy = true;
    if (app.config?.generation !== generation) {
      const current = await app.run(
        () => app.kernel.rpc.config(),
        tr('刷新配置失败', 'Could not refresh configuration', 'Не удалось обновить конфигурацию'),
      );
      if (current && current.generation >= (app.config?.generation ?? 0)) app.config = current;
    }
    busy = false;
    leave();
  }

  function closeEditor() {
    if (!hold(() => discard())) discard();
  }

  function escape(e: KeyboardEvent) {
    if (drag && e.key === 'Escape') {
      e.preventDefault();
      return cancelDrag();
    }
    if (busy || e.key !== 'Escape' || e.isComposing || e.defaultPrevented || resume || !base) return;
    e.preventDefault();
    if (review) review = false;
    else if (keeping) keeping = null;
    else closeEditor();
  }

  $effect(() => {
    if (!change && !pending) return;
    const warn = (e: BeforeUnloadEvent) => {
      e.preventDefault();
      e.returnValue = true;
    };
    window.addEventListener('beforeunload', warn);
    return () => window.removeEventListener('beforeunload', warn);
  });

  let change = $derived.by((): { c: RuleChange; what: string; note: string } | null => {
    if (block) {
      if (!noteChanged) return null;
      return {
        c: {
          overlay: [],
          write: [
            {
              op: 'set_rule_block',
              section: 'rules',
              first: block.first,
              last: block.last,
              [block.side]: comment,
            },
          ],
        },
        what: message['rule.edit_note'] ?? '',
        note: tr('修改规则注释', 'Edit rule comments', 'Изменить комментарии к правилу'),
      };
    }
    if (move) {
      const c = moveChange(list, fileRules, move.from, move.to);
      const name = String(list[move.from]?.rule.name ?? ruleNumber(move.from + 1));
      return (
        c && {
          c,
          what: tr(
            '把「$1」移到第 $2 条后',
            'After moving “$1” to position $2',
            'После перемещения «$1» на позицию $2',
            name,
            move.to + 1,
          ),
          note: tr('规则「$1」调整顺序', 'Reorder rule “$1”', 'Переместить правило «$1»', name),
        }
      );
    }
    if (selected === null || !draft) return null;
    const name = draft.name.trim() || describeConditions(fromDraft(draft));
    if (removing && typeof selected === 'number') {
      return {
        c: removeChange(list, fileRules, selected),
        what: tr('删掉这条规则后', 'After deleting this rule', 'После удаления правила'),
        note: tr('删除规则「$1」', 'Delete rule “$1”', 'Удалить правило «$1»', name),
      };
    }
    const value = fromDraft(draft);
    const changed = canonical(value) !== baseline;
    if (!changed && !noteChanged) return null;
    if (selected === 'new')
      return {
        c: insertChange(list, fileRules, newAt, value, comment),
        what: tr('加上这条规则后', 'With this rule', 'С этим правилом'),
        note: tr('新增规则「$1」', 'Add rule “$1”', 'Добавить правило «$1»', name),
      };
    const was = list[selected]?.rule;
    const what =
      was && was.disabled !== value.disabled
        ? value.disabled
          ? tr('停用这条规则后', 'After disabling this rule', 'После отключения правила')
          : tr('启用这条规则后', 'After enabling this rule', 'После включения правила')
        : tr('改动后', 'After the change', 'После изменения');
    return {
      c: replaceChange(
        list,
        fileRules,
        selected,
        changed ? value : (was ?? value),
        noteChanged ? comment : undefined,
      ),
      what,
      note:
        was && was.disabled !== value.disabled
          ? value.disabled
            ? tr('规则「$1」停用这条规则', 'Disable rule “$1”', 'Отключить правило «$1»', name)
            : tr('规则「$1」启用这条规则', 'Enable rule “$1”', 'Включить правило «$1»', name)
          : tr('规则「$1」改动', 'Edit rule “$1”', 'Изменить правило «$1»', name),
    };
  });

  let editing = $derived(typeof selected === 'number' ? list[selected] : null);
  let problem = $derived.by(() => {
    if (base && (base.generation !== app.config?.generation || base.file.path !== app.config?.file.path))
      return tr(
        '配置已更改，请重新打开这条规则',
        'Configuration changed. Reopen this rule.',
        'Конфигурация изменилась. Снова откройте правило.',
      );
    if (!draft || removing || move || !change) return '';
    const empty = draft.rows.find((r) => !r.values.length);
    if (empty)
      return (
        tr('请填写', 'Enter ', 'Заполните поле ') +
        fieldOf(empty.field).label +
        tr('，或去掉这个条件', ' or remove this condition', ' или уберите условие')
      );
    const others = list
      .filter((o) => o.index !== selected)
      .map((o) => (typeof o.rule.name === 'string' ? o.rule.name : ''))
      .filter(Boolean);
    return draftProblem(draft, others);
  });

  async function applyTemporarily() {
    if (!change || problem || !base || noteChanged || busy) return;
    const before = base.generation;
    busy = true;
    const r = await app.run(
      () =>
        app.kernel.rpc.call('overlay.add', {
          patch: JSON.stringify(change?.c.overlay),
          note: change?.note ?? null,
          expires_in_ms: expires,
          base_generation: before,
          connection_policy: 'disconnect',
        }),
      tr('临时应用失败', 'Could not apply temporary change', 'Не удалось применить временное изменение'),
    );
    busy = false;
    if (r) {
      app.toast(
        tr('已临时应用$1', 'Applied temporarily: $1', 'Применено временно: $1', expiryLabel(expires)),
        'info',
        {
          remove: r.id,
          made: r.generation,
        },
      );
      await saved(r.generation);
    }
  }

  async function revoke(o: RuleOrigin) {
    if (!o.overlay || hold(() => void revoke(o))) return;
    busy = true;
    const id = o.overlay.id;
    const r = await app.run(
      () => app.kernel.rpc.call('overlay.remove', { id }),
      tr('撤销失败', 'Could not undo', 'Не удалось отменить'),
    );
    busy = false;
    if (r) {
      app.toast(
        tr(
          '已撤销临时修改：$1',
          'Undid temporary change: $1',
          'Отменено временное изменение: $1',
          overlayTitle(o.overlay),
        ),
        'info',
        {
          made: r.generation,
          restore: o.overlay,
        },
      );
      await saved(r.generation);
    }
  }

  /** Writing a temporary rule into the file: the same rule in its place, and the overlay goes with it. */
  let keeping = $state<RuleOrigin | null>(null);
  let keepOps = $derived.by((): PatchOp[] | null => {
    if (!editing?.overlay) return null;
    const ops = editing.overlay.ops;
    if (!Array.isArray(ops)) return null;
    const op = (ops as PatchOp[]).find(
      (op) =>
        (op.op === 'replace_rule' || op.op === 'insert_rule') &&
        op.section === 'rules' &&
        canonical(op.value) === canonical(editing?.rule),
    );
    if (op?.op === 'replace_rule') {
      if (typeof op.rule !== 'string' || !fileRules.some((r) => r.name === op.rule)) return null;
      return [op];
    }
    return insertChange(list, fileRules, editing.index, editing.rule).write;
  });
  /** One that changes more than the rule stays. */
  let replaced = $derived(
    keeping?.overlay && Array.isArray(keeping.overlay.ops) && keeping.overlay.ops.length === 1
      ? [keeping.overlay.id]
      : [],
  );
  function kept(generation: number) {
    const stays = !!keeping?.overlay && replaced.length === 0;
    keeping = null;
    if (stays)
      app.toast(
        tr(
          '这条临时修改还改了别的，留着没撤销',
          'This change also affects other settings, so it was kept',
          'Изменение затрагивает и другие настройки, поэтому сохранено',
        ),
      );
    return saved(generation);
  }

  // --- dragging

  let rows: HTMLElement[] = $state([]);
  let drag = $state.raw<{
    grip: HTMLElement;
    pointer: number;
    start: number;
    from: number;
    dy: number;
    to: number;
    rects: DOMRect[];
  } | null>(null);

  function startDrag(e: PointerEvent, i: number) {
    const o = ordered[i];
    if (drag || !o || o.overlay || o.fileIndex === null || move || app.undoing || e.button !== 0) return;
    e.preventDefault();
    const grip = e.currentTarget as HTMLElement;
    grip.setPointerCapture(e.pointerId);
    const rects = rows.slice(0, ordered.length).map((r) => r.getBoundingClientRect());
    drag = { grip, pointer: e.pointerId, start: e.clientY, from: i, dy: 0, to: i, rects };
  }

  function moveDrag(e: PointerEvent) {
    if (!drag || drag.pointer !== e.pointerId) return;
    const { from, rects, start } = drag;
    const source = rects[from];
    if (!source) return;
    const dy = e.clientY - start;
    const center = source.top + source.height / 2 + dy;
    let to = 0;
    for (const [i, rect] of rects.entries()) {
      if (i !== from && center > rect.top + rect.height / 2) to++;
    }
    drag = { ...drag, dy, to };
  }

  function cancelDrag() {
    if (!drag) return;
    const { grip, pointer } = drag;
    drag = null;
    if (grip.hasPointerCapture?.(pointer)) grip.releasePointerCapture(pointer);
  }

  function finishDrag(e: PointerEvent) {
    if (!drag || drag.pointer !== e.pointerId) return;
    if (e.type !== 'pointerup') return cancelDrag();
    // A final move at the release position may not have been delivered.
    moveDrag(e);
    const { from, to } = drag;
    cancelDrag();
    if (to !== from) {
      startMove(from, to);
      if (move) focusPane();
    }
  }

  function startMove(from: number, to: number) {
    if (!move) {
      const o = list[from];
      if (
        !o ||
        hold(() => {
          const current = locate(o);
          if (current) startMove(current.index, Math.min(to, list.length - 1));
        })
      )
        return;
      begin();
    }
    if (from === to) {
      discard();
      return;
    }
    review = false;
    move = { from, to };
  }

  function gripKey(e: KeyboardEvent, i: number) {
    if (move && (e.key === 'Enter' || e.key === ' ')) {
      e.preventDefault();
      focusPane();
      return;
    }
    if (e.key !== 'ArrowUp' && e.key !== 'ArrowDown') return;
    e.preventDefault();
    const to = Math.max(0, Math.min(list.length - 1, i + (e.key === 'ArrowUp' ? -1 : 1)));
    if (to !== i) {
      startMove(move ? move.from : i, to);
      const grip = e.currentTarget as HTMLElement;
      void tick().then(() => grip.focus());
    }
  }

  function shift(i: number): number {
    if (!drag || i === drag.from) return 0;
    const h = drag.rects[drag.from]?.height ?? 0;
    if (drag.from < i && i <= drag.to) return -h;
    if (drag.to <= i && i < drag.from) return h;
    return 0;
  }

  function expiry(o: RuleOrigin): string {
    const e = o.overlay?.expires_at_ms;
    return e ? span(e - app.now) : tr('直到撤销', 'Until undone', 'До отмены');
  }

  // A review belongs to the generation it was opened on. A clean inspector
  // can follow an external change without keeping a stale list on screen.
  $effect(() => {
    if (
      !base ||
      busy ||
      (base.generation === app.config?.generation && base.file.path === app.config?.file.path) ||
      change ||
      pending
    )
      return;
    discard(false);
  });

  let canChange = $derived(app.can('overlay.add') || app.can('config.write'));
  let movingName = $derived(move ? (lines[move.from]?.title ?? '') : '');
  let title = $derived(
    block
      ? message['rule.note_prompt']
      : selected === 'new'
        ? message['rule.rule_prompt']
        : fill(message['rule.changed'] ?? '', { name: editing ? lines[editing.index]?.title : movingName }),
  );
</script>

<svelte:window onkeydown={escape} onblur={cancelDrag} onpagehide={cancelDrag} />
<svelte:document
  onvisibilitychange={() => {
    if (document.hidden) cancelDrag();
  }}
/>

{#if resume && change}
  <Dialog title={title ?? ''} locked={busy} onclose={continueEditing}>
    {#if problem}
      <p class="warn" role="alert">{problem}</p>
      <div class="actions">
        <Button onclick={leave}>{tr('不保存', 'Don’t save', 'Не сохранять')}</Button><Button
          variant="primary"
          onclick={continueEditing}
        >
          {tr('继续编辑', 'Keep editing', 'Продолжить правку')}
        </Button><Button disabled>{tr('保存', 'Save', 'Сохранить')}</Button>
      </div>
    {:else}
      {@const file = canWrite && change.c.write}
      <PatchReview
        ops={file || change.c.overlay}
        mode={file ? 'write' : 'overlay'}
        note={change.note}
        {expires}
        expected={base}
        bind:busy
        ondone={saved}
        ondiscard={leave}
        oncancel={continueEditing}
      />
    {/if}
  </Dialog>
{/if}

{#snippet noteText(text: string)}
  {#each text.split(/`([^`\r\n]+)`/) as part, i (i)}
    {#if i % 2}<code class="mono">{part}</code>{:else}{part}{/if}
  {/each}
{/snippet}

{#snippet caption(group: Group, side: 'above' | 'below')}
  {@const text = group[side]}
  {#if text}
    <div class="caption" class:below={side === 'below'}>
      {#if canWrite && group.fileFirst !== null}
        <button title={message['rule.edit_note']} onclick={() => editBlock(group, side)}>
          <span class="lines">{@render noteText(text)}</span>
        </button>
      {:else}<span class="lines">{@render noteText(text)}</span>{/if}
    </div>
  {/if}
{/snippet}

{#snippet hitCount(h: HitCount | null, disabled = false)}
  <span
    class="hits num"
    title={tr(
      '命中次数从内核启动算起',
      'Matches counted since the core started',
      'Совпадения с момента запуска ядра',
    )}
  >
    {#if disabled}
      <small>{tr('已停用', 'Disabled', 'Отключено')}</small>
    {:else if !h}
      <b>—</b>
    {:else if !h.hits}
      <small>{tr('没命中过', 'No hits', 'Нет совп.')}</small>
    {:else}
      <b>{count(h.hits)}</b>
      {#if h.last_hit_ms}<small>{ago(h.last_hit_ms, app.now)}</small>{/if}
      <span class="bar"><i style:width="{(h.hits / maxHits) * 100}%"></i></span>
    {/if}
  </span>
{/snippet}

{#snippet controls()}
  {#if problem}<p class="warn" role="alert">{problem}</p>{/if}
  {#if change && !problem && change.c.overlay.length && (!noteChanged || !draft || canonical(fromDraft(draft)) !== baseline)}
    <RouteImpact ops={change.c.overlay} what={change.what} />
  {/if}
  <div class="actions">
    {#if change && !noteChanged && app.can('overlay.add')}
      <Button onclick={applyTemporarily} disabled={busy || !!problem}>
        {tr('临时应用', 'Apply temporarily', 'Применить временно')}
      </Button>
      <ExpirySelect bind:value={expires} disabled={busy || !!problem} />
    {/if}
    {#if change?.c.write && canWrite}
      <Button
        variant="primary"
        onclick={() => {
          review = true;
          focusPane();
        }}
        disabled={busy || !!problem}
      >
        {tr('写进配置', 'Save to configuration', 'Записать в конфигурацию')}
      </Button>
    {/if}
    {#if draft && !change}<a class="small link" href={href('config', 'edit')}>
        {tr('在配置文本里打开', 'Open in configuration text', 'Открыть в тексте конфигурации')}
      </a>{/if}
    <span class="grow"></span>
    {#if typeof selected === 'number' && !change && canChange}
      <Button
        variant="ghost"
        icon="trash"
        label={tr('删除这条规则', 'Delete this rule', 'Удалить это правило')}
        onclick={() => (removing = true)}
      />
    {/if}
    {#if change || !draft}<Button variant="ghost" disabled={busy} onclick={() => discard()}>
        {change ? tr('不保存', 'Don’t save', 'Не сохранять') : tr('关闭', 'Close', 'Закрыть')}
      </Button>{/if}
  </div>
{/snippet}

{#snippet reviewFile(ops: PatchOp[])}
  <PatchReview
    {ops}
    mode="write"
    expected={base}
    bind:busy
    ondone={saved}
    oncancel={() => {
      review = false;
      focusPane();
    }}
  />
{/snippet}

<div class="page" inert={app.undoing}>
  <PageHeader
    title={WORDS.rule}
    meta={tr(
      '$1 条$2',
      '$1$2',
      '$1$2',
      list.length,
      temporary ? tr(' · $1 条临时', ' · temporary: $1', ' · временных: $1', temporary) : '',
    )}
  >
    {#snippet actions()}
      <label class="search">
        <Icon name="search" size={14} />
        <span class="sr-only">
          {tr('搜索规则或试一个域名', 'Search rules or test a domain', 'Поиск правил или проверка домена')}
        </span>
        <input
          bind:value={query}
          placeholder={tr(
            '搜索规则或试一个域名…',
            'Search rules or test a domain…',
            'Поиск правил или проверка домена…',
          )}
          autocapitalize="off"
          spellcheck="false"
        />
      </label>
      {#if !ui.phone}
        <Segmented
          label={tr('筛选', 'Filter', 'Фильтр')}
          size="sm"
          bind:value={filter}
          options={[
            { value: 'all', label: tr('全部', 'All', 'Все') },
            { value: 'hit', label: tr('命中过', 'Matched', 'С совпадениями') },
            { value: 'off', label: tr('停用', 'Disabled', 'Отключённые') },
          ]}
        />
      {/if}
      {#if canChange}<Button variant="primary" icon="plus" onclick={create}>
          {tr('新建规则', 'New rule', 'Новое правило')}
        </Button>{/if}
    {/snippet}
  </PageHeader>

  <div class="split" class:active={!!base || !!destination} class:viewer={!canChange}>
    <Card flush label={tr('路由规则', 'Routing rules', 'Правила маршрутизации')}>
      <ol class="rules" class:dragging={!!drag}>
        {#each shown as o, i (canonical(o.rule) + o.index)}
          {@const h = hitOf(o)}
          {@const f = shadowed.get(o.index)}
          {@const pos = positions.get(o.index) ?? o.index}
          {@const line = lines[o.index]}
          {@const group = displayedGroups[o.index]}
          {@const starts = group && (!i || group !== displayedGroups[shown[i - 1]?.index ?? -1])}
          <li class="entry" class:spaced={i > 0 && starts && (group.spaced || !group.above)}>
            {#if starts}{@render caption(group, 'above')}{/if}
            <div
              bind:this={rows[i]}
              class="row"
              class:sel={selected === o.index || (move && move.from === o.index)}
              class:off={o.rule.disabled === true}
              class:hit={matchedIndex === o.index}
              class:lifted={drag?.from === i}
              style:transform={drag ? `translateY(${drag.from === i ? drag.dy : shift(i)}px)` : undefined}
            >
              {#if canChange}<button
                  type="button"
                  class="grip"
                  aria-label={tr(
                    '调整「$1」的顺序：拖动，或按上下方向键',
                    'Reorder “$1” by dragging or using the up and down arrows',
                    'Переместите «$1» мышью или стрелками вверх и вниз',
                    String(o.rule.name ?? ruleNumber(pos + 1)),
                  )}
                  title={o.overlay
                    ? tr(
                        '临时规则的位置由临时修改决定',
                        'Temporary changes determine rule order',
                        'Порядок временных правил задаётся временными изменениями',
                      )
                    : tr('拖动调整顺序', 'Drag to reorder', 'Перетащите для смены порядка')}
                  disabled={!!o.overlay ||
                    o.fileIndex === null ||
                    (move !== null && move.from !== o.index) ||
                    busy ||
                    !!query.trim() ||
                    filter !== 'all'}
                  onpointerdown={(e) => startDrag(e, i)}
                  onpointermove={moveDrag}
                  onpointerup={finishDrag}
                  onpointercancel={finishDrag}
                  onlostpointercapture={finishDrag}
                  onkeydown={(e) => gripKey(e, pos)}
                >
                  <Icon name="grip" size={14} />
                </button>{/if}
              <span class="idx num">{pos + 1}</span>
              <button
                type="button"
                class="main"
                onclick={() => select(o)}
                title={[line?.title, line?.detail, line?.beside].filter(Boolean).join('\n')}
              >
                <span class="rname">
                  <span class="ellipsis">{line?.title}</span>
                  {#if o.overlay}<span class="expiry" title={expiry(o)}>
                      <Icon name="clock" size={13} /><span class="sr-only">
                        {tr('临时规则，', 'Temporary rule, ', 'Временное правило, ')}
                      </span>{expiry(o)}
                    </span>{/if}
                </span>
                {#if line?.beside}
                  <span class="lines">{@render noteText(line.beside)}</span>
                {:else if line?.detail}<span class="rcond ellipsis">{line.detail}</span>{/if}
                {#if f}<span class="note" class:hint={!neverMatches(f)}>{findingNote(f)}</span>{/if}
              </button>
              <span class="rout">
                {#if o.rule.action === 'reject'}
                  <OutboundTag reject />
                {:else}
                  <OutboundTag tag={String(o.rule.to ?? '')} />
                {/if}
              </span>
              {@render hitCount(h, o.rule.disabled === true)}
              {#if canChange}
                <Switch
                  controlled
                  checked={selected === o.index && draft ? !draft.disabled : o.rule.disabled !== true}
                  label={tr(
                    '$1「$2」',
                    '$1“$2”',
                    '$1«$2»',
                    o.overlay
                      ? tr('撤销临时规则', 'Undo temporary rule', 'Отменить временное правило')
                      : (selected === o.index && draft ? draft.disabled : o.rule.disabled === true)
                        ? tr('启用', 'Enable', 'Включить')
                        : tr('停用', 'Disable', 'Отключить'),
                    line?.title,
                  )}
                  disabled={busy ||
                    (!!o.overlay && !(Array.isArray(o.overlay.ops) && o.overlay.ops.length === 1))}
                  onchange={(on) => (o.overlay ? void revoke(o) : select(o, on))}
                />
              {/if}
            </div>
            {#if group && (i === shown.length - 1 || group !== displayedGroups[shown[i + 1]?.index ?? -1])}
              {@render caption(group, 'below')}
            {/if}
          </li>
        {:else}
          <li class="empty">
            {query
              ? tr('没有符合的规则', 'No matching rules', 'Подходящих правил нет')
              : tr('还没有用户规则', 'No user rules yet', 'Пользовательских правил пока нет')}
          </li>
        {/each}
        <li class="entry">
          <div class="final">
            <span class="arrow" aria-hidden="true">↳</span>
            <span class="main">
              <span class="rname">{tr('默认', 'Default', 'По умолчанию')}</span>
              <span class="rcond">
                {tr('未命中的连接', 'Unmatched connections', 'Подключения без совпадений')}
              </span>
            </span>
            <span class="rout"><OutboundTag tag={finalTag ?? ''} /></span>
            {@render hitCount(hits?.final ?? null)}
          </div>
        </li>
      </ol>
    </Card>

    <div class="side" bind:this={side}>
      {#if destination}
        <Card label={tr('试一个域名', 'Test a domain', 'Проверить домен')}>
          <div class="pane">
            <div class="pane-head">
              <h2 class="ellipsis">{destination}</h2>
              <span class="grow"></span>
              {#if explanation?.verdict?.kind === 'route'}
                <OutboundTag tag={explanation.verdict.outbound} />
              {:else if explanation?.verdict?.kind === 'reject'}
                <OutboundTag reject />
              {/if}
            </div>
            <RouteTrace
              {explanation}
              outbounds={app.outbounds}
              compact
              placeholder={trying ||
                tr('正在看会命中哪条规则…', 'Checking which rule matches…', 'Проверка совпадений…')}
            />
            <div>
              <div class="label">
                {tr('在哪些规则集里', 'Matching rule sets', 'Подходящие наборы правил')}
              </div>
              {#if !inSets}
                <p class="muted small">{tr('正在查…', 'Looking up…', 'Поиск…')}</p>
              {:else if !inSets.matches.length}
                <p class="muted small">
                  {tr(
                    '不在任何规则集里$1',
                    'Not in any rule set$1',
                    'Нет ни в одном наборе правил$1',
                    inSets.unavailable?.length
                      ? tr(
                          '（$1 暂时查不了）',
                          ' ($1 unavailable)',
                          ' ($1 недоступно)',
                          inSets.unavailable.map((u) => u.name).join(tr('、', ', ', ', ')),
                        )
                      : '',
                  )}
                </p>
              {:else}
                <ul class="sets">
                  {#each inSets.matches as m, i (i)}
                    <li>
                      <Tag size="xs">{m.name}</Tag>
                      <span class="small">{fieldOf(m.field).label} <code class="mono">{m.value}</code></span>
                      <span class="muted small num">
                        {tr(
                          '第 $1 项$2',
                          'Item $1$2',
                          'Элемент $1$2',
                          m.entry + 1,
                          m.other_conditions
                            ? tr('，另有其他条件', ', with other conditions', ', есть другие условия')
                            : '',
                        )}
                      </span>
                    </li>
                  {/each}
                </ul>
              {/if}
            </div>
          </div>
        </Card>
      {/if}

      {#if block || move}
        <Card
          highlight={!!change}
          label={move ? tr('调整顺序', 'Reorder', 'Изменить порядок') : message['rule.edit_note']}
        >
          <div class="pane edit">
            <div class="pane-head">
              <h2 tabindex="-1">
                {move
                  ? tr('调整顺序', 'Reorder', 'Изменить порядок')
                  : block?.side === 'above'
                    ? tr('上方注释', 'Comments above', 'Комментарии выше')
                    : tr('下方注释', 'Comments below', 'Комментарии ниже')}
              </h2>
            </div>
            {#if move}<p class="small">
                {tr(
                  '把「$1」从第 $2 条移到第 $3 条。',
                  'Move “$1” from position $2 to $3.',
                  'Переместить «$1» с позиции $2 на $3.',
                  movingName,
                  move.from + 1,
                  move.to + 1,
                )}
              </p>{/if}
            {#if review && change?.c.write}
              {@render reviewFile(change.c.write)}
            {:else}
              {#if block}<textarea
                  aria-label={tr('注释', 'Comment', 'Комментарий')}
                  bind:value={comment}
                  rows="4"
                  disabled={busy}></textarea>{/if}
              {@render controls()}
            {/if}
          </div>
        </Card>
      {:else if keeping && keepOps}
        <Card highlight label={tr('写进配置', 'Save to configuration', 'Записать в конфигурацию')}>
          <div class="pane">
            <div class="pane-head">
              <h2 tabindex="-1">
                {tr(
                  '把临时规则写进配置',
                  'Save temporary rule to configuration',
                  'Записать временное правило в конфигурацию',
                )}
              </h2>
            </div>
            <p class="small">
              {tr(
                '在配置文件同样的位置加上这条规则，代替那条临时修改。',
                'Add this rule at the same position in the file, replacing the temporary change.',
                'Добавить правило на ту же позицию в файле вместо временного изменения.',
              )}
            </p>
            <PatchReview
              ops={keepOps}
              mode="write"
              replaces={replaced}
              bind:busy
              expected={base}
              ondone={kept}
              oncancel={() => (keeping = null)}
            />
          </div>
        </Card>
      {:else if draft && selected !== null}
        <Card
          highlight={!!change}
          label={canChange
            ? tr('编辑规则', 'Edit rule', 'Изменить правило')
            : tr('规则详情', 'Rule details', 'Сведения о правиле')}
        >
          <div class="pane edit">
            <div class="pane-head">
              <h2 tabindex="-1" class="ellipsis">
                {selected === 'new'
                  ? tr('新规则', 'New rule', 'Новое правило')
                  : String(editing?.rule.name ?? ruleNumber((editing?.index ?? 0) + 1))}
              </h2>
              <span class="grow"></span>
              {#if selected === 'new'}
                <label class="pos">
                  <span>{tr('放在', 'Position', 'Позиция')}</span>
                  <select bind:value={newAt}>
                    {#each list as o (o.index)}
                      <option value={o.index}>
                        {tr(
                          '第 $1 条「$2」之前',
                          'Before #$1 “$2”',
                          'Перед №$1 «$2»',
                          o.index + 1,
                          String(o.rule.name ?? o.index + 1),
                        )}
                      </option>
                    {/each}
                    <option value={list.length}>{tr('最后', 'Last', 'В конце')}</option>
                  </select>
                </label>
              {:else}
                <Tag size="xs">{ruleNumber(selected + 1)}</Tag>
              {/if}
              <Button
                size="sm"
                variant="ghost"
                icon="close"
                label={tr('关闭详情', 'Close details', 'Закрыть сведения')}
                disabled={busy}
                onclick={closeEditor}
              />
            </div>

            {#if editing?.overlay}
              <div class="temp">
                <p>
                  {tr(
                    '这条规则来自临时修改「$1」，$2。',
                    'This rule comes from the temporary change “$1”, $2.',
                    'Источник правила — временное изменение «$1», $2.',
                    overlayTitle(editing.overlay),
                    editing.overlay.expires_at_ms
                      ? tr(
                          '$1后到期',
                          'expires in $1',
                          'истекает через $1',
                          span(editing.overlay.expires_at_ms - app.now),
                        )
                      : tr('直到撤销', 'Until undone', 'До отмены'),
                  )}
                </p>
                {#if canChange}<div class="actions">
                    <Button onclick={() => editing && revoke(editing)} disabled={!app.can('overlay.remove')}>
                      {tr('撤销', 'Undo', 'Отменить')}
                    </Button>
                    <Button
                      variant="primary"
                      onclick={() => (keeping = editing)}
                      disabled={!canWrite || !keepOps || busy}
                    >
                      {tr('写进配置', 'Save to configuration', 'Записать в конфигурацию')}
                    </Button>
                  </div>{/if}
              </div>
              <p class="small muted">{describeConditions(editing.rule)}</p>
              <div>
                {#if draft.action === 'reject'}<OutboundTag reject />{:else}<OutboundTag
                    tag={draft.outbound}
                  />{/if}
              </div>
              {#if comment}<p class="annotation">{@render noteText(comment)}</p>{/if}
            {:else if review && change?.c.write}
              {@render reviewFile(change.c.write)}
            {:else if !canChange}
              <p class="small">{describeConditions(editing?.rule)}</p>
              {#if draft.action === 'reject'}<div>
                  <OutboundTag reject />
                  {draft.method === 'drop'
                    ? tr('丢弃', 'Drop', 'Отбросить')
                    : tr('明确拒绝', 'Reject explicitly', 'Явно отклонить')}
                </div>
              {:else}<div><OutboundTag tag={draft.outbound} /></div>{/if}
              {#if draft.resolve}<p class="small">
                  {tr(
                    '先解析成 IP 再比较 IP 条件',
                    'Resolve to IP before checking IP conditions',
                    'Разрешать домен перед проверкой условий по IP',
                  )}
                </p>{/if}
              {#if Object.keys(draft.extra).length}<pre>{JSON.stringify(draft.extra, null, 2)}</pre>{/if}
              {#if comment}<p class="annotation">{@render noteText(comment)}</p>{/if}
            {:else}
              {#key selected}<RuleEditor bind:draft bind:pending disabled={removing || busy} />{/key}
              {#if removing}
                <p class="warn">
                  {tr(
                    '删掉之后，原来命中它的连接会往下找别的规则。',
                    'After deletion, connections that used this rule will be checked against subsequent rules.',
                    'После удаления к подходившим подключениям будут применяться следующие правила.',
                  )}
                </p>
              {:else if canWrite && (selected === 'new' || editing?.fileIndex != null)}
                <label>
                  <span class="label">{tr('注释', 'Comment', 'Комментарий')}</span>
                  <textarea bind:value={comment} rows="2" disabled={busy}></textarea>
                </label>
                {#if editing && editing.fileIndex !== null && currentGroup}
                  {@const group = currentGroup}
                  <div class="actions">
                    <Button
                      variant="link"
                      size="sm"
                      onclick={() =>
                        editBlock(
                          group,
                          'above',
                          group.fileFirst === editing?.fileIndex
                            ? undefined
                            : (editing?.fileIndex ?? undefined),
                        )}
                    >
                      {group.above && group.fileFirst === editing.fileIndex
                        ? message['rule.edit_above']
                        : message['rule.note_above']}
                    </Button>
                    {#if blocks[editing.index + 1] !== group}
                      <Button variant="link" size="sm" onclick={() => editBlock(group, 'below')}>
                        {group.below
                          ? tr('改下面的注释', 'Edit comment below', 'Изменить комментарий ниже')
                          : tr('在下面加注释', 'Add comment below', 'Добавить комментарий ниже')}
                      </Button>
                    {/if}
                  </div>
                {/if}
              {:else if comment}<p class="annotation">{@render noteText(comment)}</p>{/if}
              {@render controls()}
              {#if change}<a class="small link" href={href('config', 'edit')}>
                  {tr('在配置文本里打开', 'Open in configuration text', 'Открыть в тексте конфигурации')}
                </a>{/if}
            {/if}
          </div>
        </Card>
      {:else if !destination}
        <Card label={WORDS.rule}>
          <div class="pane hint-pane">
            <p>
              {canChange
                ? tr(
                    '选一条规则查看和修改',
                    'Select a rule to view and edit',
                    'Выберите правило для просмотра и правки',
                  )
                : tr('选一条规则查看详情', 'Select a rule for details', 'Выберите правило для просмотра')}
            </p>
            <p class="muted">
              {tr(
                '输入域名或 IP，查看命中的规则和规则集。',
                'Enter a domain or IP to see matching rules and rule sets.',
                'Введите домен или IP для проверки правил и наборов.',
              )}
            </p>
          </div>
        </Card>
      {/if}
    </div>
  </div>
</div>

<style>
  .page {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }
  .search {
    height: 28px;
    min-width: 200px;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 0 10px;
    border-radius: var(--r-control);
    background: var(--panel-raised);
    border: 1px solid var(--line);
    color: var(--t4);
  }
  .search:focus-within {
    border-color: var(--accent);
  }
  .search input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: 0;
    background: none;
    color: var(--t1);
    font: inherit;
    font-size: var(--fs-12);
  }
  .split {
    display: grid;
    grid-template-columns: minmax(0, 1.35fr) minmax(0, 1fr);
    gap: 16px;
    align-items: start;
  }
  .side {
    display: flex;
    flex-direction: column;
    gap: 16px;
    min-width: 0;
    position: sticky;
    top: 16px;
  }
  .rules {
    list-style: none;
    margin: 0;
    --inset: 14px;
    padding-inline: var(--inset);
    display: grid;
    grid-template-columns:
      var(--grip, 16px) var(--index, 22px) [name] minmax(0, 1fr) fit-content(20%) minmax(
        var(--hit-width, 82px),
        14%
      )
      var(--switch, 36px);
    column-gap: 10px;
  }
  .entry,
  .row,
  .final {
    display: grid;
    grid-column: 1 / -1;
    grid-template-columns: subgrid;
  }
  .entry:not(:first-child)::before {
    content: '';
    grid-column: name / -1;
    height: 1px;
    background: var(--line);
  }
  .row,
  .final {
    position: relative;
    align-items: center;
    margin-inline: calc(-1 * var(--inset));
    padding: 9px var(--inset);
    background: var(--panel-card);
  }
  .arrow {
    grid-column: span 1 / name;
    justify-self: end;
    color: var(--t4);
  }
  .spaced .row:first-child {
    padding-top: 20px;
  }
  .spaced .caption:not(.below) {
    padding-top: 20px;
  }
  .caption + .row {
    padding-top: 2px;
  }
  .row:has(+ .below) {
    padding-bottom: 2px;
  }
  .dragging .row {
    transition: transform 0.15s ease;
  }
  .dragging .row.lifted {
    transition: none;
    z-index: 2;
    background: var(--panel-raised2);
    box-shadow: var(--shadow-lift);
    border-radius: var(--r-control);
  }
  .row.sel {
    background: var(--accent-tint-weak);
  }
  .row.hit {
    box-shadow: inset 2px 0 0 var(--accent);
  }
  .row.off .main,
  .row.off .rout,
  .row.off .hits {
    opacity: 0.5;
  }
  .grip {
    width: 16px;
    height: 24px;
    display: grid;
    place-items: center;
    border: 0;
    background: none;
    color: var(--t4);
    cursor: grab;
    touch-action: none;
    padding: 0;
  }
  .grip:disabled {
    cursor: default;
    opacity: 0.35;
  }
  .idx {
    color: var(--t4);
    font-size: var(--fs-11);
    text-align: right;
  }
  .main {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 1px;
    border: 0;
    background: none;
    padding: 0;
    text-align: left;
    color: inherit;
    font: inherit;
  }
  .rname {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    font-weight: 500;
    font-size: var(--fs-13);
  }
  .rcond {
    color: var(--t3);
    font-size: var(--fs-12);
  }
  .note {
    margin-top: 3px;
    font-size: var(--fs-11);
    color: var(--reject);
  }
  .note.hint {
    color: var(--t3);
  }
  .rout {
    min-width: 0;
    display: flex;
    justify-content: flex-end;
  }
  .hits {
    text-align: right;
    font-size: var(--fs-12);
    line-height: 16px;
    overflow-wrap: anywhere;
  }
  .hits b {
    font-weight: 500;
  }
  .hits small {
    display: block;
    color: var(--t4);
    font-size: var(--fs-11);
  }
  .bar {
    display: block;
    height: 4px;
    border-radius: 2px;
    background: var(--panel-raised2);
    margin-top: 3px;
    overflow: hidden;
  }
  .bar i {
    display: block;
    height: 100%;
    min-width: 7px;
    background: var(--accent);
    border-radius: 2px;
  }
  @media (min-width: 541px) {
    .hits {
      display: grid;
      grid-template-columns: minmax(0, 1fr) auto;
      column-gap: 6px;
      align-items: center;
    }
    .hits b {
      grid-column: 2;
      min-width: 5ch;
    }
    .hits small {
      grid-column: 1 / -1;
    }
    .bar {
      grid-area: 1 / 1;
      margin: 0;
    }
  }
  .empty {
    grid-column: 1 / -1;
    padding-block: 24px;
    color: var(--t3);
    font-size: var(--fs-13);
  }
  .grow {
    flex: 1;
  }
  .muted {
    color: var(--t4);
  }
  .small {
    font-size: var(--fs-12);
    margin: 0;
  }
  .pane {
    padding: 16px 0;
    display: flex;
    flex-direction: column;
    gap: 14px;
    min-width: 0;
  }
  .pane-head {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .pane-head h2 {
    margin: 0;
    font-size: var(--fs-14);
    font-weight: 600;
  }
  .label {
    color: var(--t3);
    font-size: var(--fs-11);
    margin-bottom: 6px;
  }
  .sets {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .sets li {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .sets code {
    font-size: var(--fs-12);
  }
  .actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
    align-items: center;
  }
  .pos {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-12);
    color: var(--t3);
  }
  .pos select {
    max-width: 200px;
    height: 24px;
    border-radius: var(--r-small);
    background: var(--panel-raised);
    border: 1px solid var(--line);
    color: var(--t1);
    font: inherit;
    font-size: var(--fs-12);
  }
  .temp {
    padding: 10px 12px;
    border-radius: var(--r-control);
    background: var(--temporary-tint);
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .temp p {
    margin: 0;
    font-size: var(--fs-12);
    color: var(--t2);
  }
  .warn {
    margin: 0;
    font-size: var(--fs-12);
    color: var(--reject);
  }
  .link {
    color: var(--accent-text);
    text-decoration: none;
  }
  .hint-pane p {
    margin: 0;
    font-size: var(--fs-13);
    line-height: 20px;
    color: var(--t2);
  }
  .hint-pane p.muted {
    font-size: var(--fs-12);
    color: var(--t4);
  }
  .viewer {
    --grip: ;
    --switch: ;
  }
  .caption {
    grid-column: name / -1;
    padding-top: 16px;
  }
  .caption.below {
    padding: 0 0 16px;
  }
  .caption button {
    display: block;
    max-width: 100%;
    border: 0;
    background: none;
    padding: 0;
    text-align: left;
  }
  .lines {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    overflow: hidden;
    overflow-wrap: anywhere;
    white-space: pre-wrap;
    text-wrap-style: pretty;
    color: var(--t3);
    font-size: var(--fs-11);
    line-height: 16px;
  }
  .caption button:hover .lines {
    color: var(--accent-text);
  }
  .expiry {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    flex-shrink: 0;
    color: var(--temporary);
    font-weight: 400;
    font-size: var(--fs-11);
    white-space: nowrap;
  }
  @media (prefers-color-scheme: light) {
    .expiry {
      color: color-mix(in srgb, var(--temporary) 52%, var(--t1));
    }
  }
  .annotation,
  pre {
    white-space: pre-wrap;
    margin: 0;
  }
  .pane {
    overflow-wrap: anywhere;
  }
  textarea {
    display: block;
    width: 100%;
    min-height: 54px;
    resize: vertical;
    field-sizing: content;
    max-height: 40vh;
    border-radius: var(--r-control);
    border: 1px solid var(--line);
    background: var(--panel-raised);
    color: var(--t1);
    font: inherit;
    font-size: var(--fs-13);
    line-height: 1.5;
    padding: 6px 10px;
  }
  .rout :global(.tag) {
    overflow: hidden;
    text-overflow: ellipsis;
    max-width: 100%;
  }
  .pos,
  .pos select {
    min-width: 0;
  }
  .pos span {
    flex-shrink: 0;
  }
  .edit {
    scroll-margin: 16px;
  }
  .side {
    max-height: calc(100dvh - 32px);
    overflow: auto;
  }
  .side > :global(section) {
    flex-shrink: 0;
  }
  @media (max-width: 1080px) {
    .rules {
      column-gap: 6px;
      --inset: 10px;
    }
  }
  @media (max-width: 960px) {
    .split {
      grid-template-columns: minmax(0, 1fr);
    }
    .side {
      position: static;
      max-height: none;
      overflow: visible;
    }
    .split.active .side {
      order: -1;
    }
    .search {
      min-width: 0;
      flex: 1;
    }
  }
  @media (max-width: 760px) {
    .split:not(.viewer) {
      --switch: 51px;
    }
    .split:not(.active) .side {
      display: none;
    }
  }
  @media (max-width: 540px) {
    .rules {
      --hit-width: 56px;
    }
    .split:not(.viewer) {
      --index: ;
    }
    .split:not(.viewer) .idx {
      display: none;
    }
    .rname {
      flex-wrap: wrap;
      gap: 2px 6px;
    }
    .grip {
      height: 38px;
    }
  }
  @media (max-width: 359px) {
    .rules {
      column-gap: 4px;
      --inset: 6px;
    }
  }
</style>
