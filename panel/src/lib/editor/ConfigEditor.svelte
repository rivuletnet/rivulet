<script lang="ts">
  import { tr } from '../locale';

  // The CodeMirror view for the configuration text. Imported on demand, so the editor's
  // code loads only when someone opens it.
  import { onMount } from 'svelte';
  import type { Problem } from '../config-check';
  import type { SchemaIndex } from '../schema';
  import { createEditor, type EditorHandle } from './codemirror';

  interface Props {
    text: string;
    problems: Problem[];
    schema: SchemaIndex | null;
    tags: { outbounds: string[]; ruleSets: string[]; inbounds: string[] };
    onchange: (text: string) => void;
    /** Set to an offset to move the cursor there. */
    reveal?: { offset: number } | null;
  }
  let { text, problems, schema, tags, onchange, reveal = null }: Props = $props();

  let host: HTMLDivElement | undefined = $state();
  let editor: EditorHandle | null = null;

  onMount(() => {
    if (!host) return;
    editor = createEditor(
      host,
      text,
      { schema: () => schema, tags: () => tags },
      (t) => onchange(t),
      tr('配置文件内容', 'Configuration file contents', 'Содержимое файла конфигурации'),
    );
    return () => editor?.destroy();
  });

  // Text set from outside (the form view, a reload) replaces the document.
  $effect(() => {
    editor?.setText(text);
  });

  $effect(() => {
    const list = problems;
    editor?.setDiagnostics(
      list.map((p) => ({
        from: p.from,
        to: p.to,
        severity: 'error' as const,
        message: p.source === 'kernel' ? tr('内核：$1', 'Core: $1', 'Ядро: $1', p.message) : p.message,
      })),
    );
  });

  $effect(() => {
    if (reveal) editor?.reveal(reveal.offset);
  });
</script>

<div class="cm-host" bind:this={host}></div>

<style>
  .cm-host {
    min-height: 420px;
    height: 100%;
  }
  .cm-host :global(.cm-editor) {
    height: 100%;
    min-height: 420px;
  }
</style>
