<script lang="ts" generics="T extends { readonly key: string }">
  // A list of thousands of rows of one height, of which only those in sight are in the page.
  // It scrolls by itself, or with the page (`page`). What is on screen stays there when rows
  // come above it; at the top, new ones push the others down unless someone holds the list.
  import { untrack, type Snippet } from 'svelte';

  interface Props {
    rows: readonly T[];
    height: number;
    row: Snippet<[T, number]>;
    label: string;
    page?: boolean;
    /** What decides the rows: another list starts from its top. */
    list?: string;
    /** The latest come first, so that what was read moves down as they come. */
    grows?: boolean;
    held?: boolean;
    /** Set while the first row is not in sight. */
    away?: boolean;
    onpointed?: (inside: boolean) => void;
    /** It scrolled by itself, to keep what is on screen there. */
    onmoved?: (by: number) => void;
  }
  let {
    rows,
    height,
    row,
    label,
    page = false,
    list = '',
    grows = false,
    held = false,
    away = $bindable(false),
    onpointed,
    onmoved,
  }: Props = $props();

  const MORE = 6;
  let box: HTMLElement | undefined = $state();
  let body: HTMLElement | undefined = $state();
  let top = $state(0);
  let sight = $state(800);

  function read() {
    if (page) {
      top = Math.max(0, -(body?.getBoundingClientRect().top ?? 0));
      sight = window.innerHeight;
    } else if (box) {
      top = box.scrollTop;
      sight = box.clientHeight || 800;
    }
    away = top > height;
  }

  // A phone's scrolling coasts, and keeping the place would stop it: rows wait until it rests.
  let coasting = $state(false);
  let rest: ReturnType<typeof setTimeout> | undefined;
  function coast() {
    read();
    coasting = true;
    clearTimeout(rest);
    rest = setTimeout(() => (coasting = false), 160);
  }
  let had: { rows: readonly T[]; list: string } | null = null;
  let lines = $derived.by(() => {
    if (coasting && had?.list === list) return had.rows;
    had = { rows, list };
    return rows;
  });

  let first = $derived(Math.max(0, Math.min(Math.floor(top / height), lines.length) - MORE));
  let last = $derived(Math.min(lines.length, Math.ceil((top + sight) / height) + MORE));
  let shown = $derived(lines.slice(first, last));

  $effect(() => {
    read();
    if (page) return;
    const seen = new ResizeObserver(read);
    if (box) seen.observe(box);
    return () => seen.disconnect();
  });

  function move(by: number) {
    onmoved?.(by);
    if (page) window.scrollBy({ top: by });
    else box?.scrollBy({ top: by });
    read();
  }

  export function toTop() {
    if (page) window.scrollTo({ top: 0 });
    else box?.scrollTo({ top: 0 });
    read();
  }

  export function show(key: string) {
    const i = lines.findIndex((r) => r.key === key);
    if (i < 0) return;
    if (i * height < top) move(i * height - top);
    else if ((i + 1) * height > top + sight) move((i + 1) * height - top - sight);
  }

  let before: readonly T[] = [];
  let listed: string | null = null;
  /** Away from the top only because rows came while the list was held. */
  let resting = false;
  $effect(() => {
    const now = lines;
    const id = list;
    const keep = grows;
    const still = held;
    untrack(() => {
      // It may have scrolled since the last event told so.
      read();
      const was = before;
      before = now;
      if (listed !== id) {
        if (listed !== null && top > 0) toTop();
        listed = id;
        resting = false;
        return;
      }
      if (!still && resting) {
        resting = false;
        return toTop();
      }
      if (!keep || was === now || (top === 0 && !still)) return;
      const at = Math.min(was.length - 1, Math.floor(top / height));
      const anchor = was[at];
      if (!anchor) return;
      const place = now.findIndex((r) => r.key === anchor.key);
      if (place < 0 || place === at) return;
      if (top === 0) resting = true;
      move((place - at) * height);
    });
  });
</script>

<svelte:window onscroll={page ? coast : undefined} onresize={page ? read : undefined} />

<div
  class="list"
  class:own={!page}
  bind:this={box}
  onscroll={page ? undefined : read}
  onpointerenter={(e) => e.pointerType === 'mouse' && onpointed?.(true)}
  onpointerleave={() => onpointed?.(false)}
  role="list"
  aria-label={label}
>
  <div class="body" bind:this={body} style:height="{lines.length * height}px">
    <div style:transform="translateY({first * height}px)">
      {#each shown as r, i (r.key)}{@render row(r, first + i)}{/each}
    </div>
  </div>
</div>

<style>
  .list {
    /* It keeps its own place. */
    overflow-anchor: none;
  }
  .own {
    height: 100%;
    overflow-y: auto;
  }
  .body {
    position: relative;
    overflow: clip;
    contain: layout style;
  }
</style>
