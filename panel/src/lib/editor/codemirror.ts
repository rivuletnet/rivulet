import { tr } from '../locale';
// The configuration text editor: CodeMirror 6 with only the modules it uses, JSONC
// highlighting from a small stream tokenizer, and completion, hover help and error marks
// driven by the kernel's JSON Schema. Loaded on demand; the rest of the panel never
// imports it.
import {
  autocompletion,
  closeBrackets,
  closeBracketsKeymap,
  completionKeymap,
  type Completion,
  type CompletionContext,
  type CompletionResult,
} from '@codemirror/autocomplete';
import { defaultKeymap, history, historyKeymap, indentWithTab } from '@codemirror/commands';
import {
  bracketMatching,
  HighlightStyle,
  indentOnInput,
  indentUnit,
  StreamLanguage,
  syntaxHighlighting,
  type StringStream,
} from '@codemirror/language';
import { lintGutter, setDiagnostics, type Diagnostic } from '@codemirror/lint';
import { EditorState } from '@codemirror/state';
import {
  Decoration,
  drawSelection,
  EditorView,
  MatchDecorator,
  ViewPlugin,
  type DecorationSet,
  type ViewUpdate,
  highlightActiveLine,
  highlightActiveLineGutter,
  hoverTooltip,
  keymap,
  lineNumbers,
} from '@codemirror/view';
import { tags } from '@lezer/highlight';
import { locate, parse, toValue, type Path } from '../jsonc';
import { plain, type SchemaIndex } from '../schema';
import { WORDS } from '../words';

// --- highlighting

interface TokenState {
  comment: boolean;
}

const jsonc = StreamLanguage.define<TokenState>({
  name: 'jsonc',
  startState: () => ({ comment: false }),
  token(stream: StringStream, state: TokenState): string | null {
    if (state.comment) {
      if (stream.skipTo('*/')) {
        stream.match('*/');
        state.comment = false;
      } else stream.skipToEnd();
      return 'comment';
    }
    if (stream.eatSpace()) return null;
    if (stream.match('//')) {
      stream.skipToEnd();
      return 'comment';
    }
    if (stream.match('/*')) {
      state.comment = true;
      return 'comment';
    }
    if (stream.match(/^"(?:[^"\\]|\\.)*"?/)) {
      return stream.match(/^\s*:/, false) ? 'propertyName' : 'string';
    }
    if (stream.match(/^-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/)) return 'number';
    if (stream.match(/^(?:true|false|null)\b/)) return 'atom';
    stream.next();
    return 'punctuation';
  },
  languageData: { commentTokens: { line: '//', block: { open: '/*', close: '*/' } } },
});

const highlight = HighlightStyle.define([
  { tag: tags.propertyName, color: 'var(--code-key)' },
  { tag: tags.string, color: 'var(--code-string)' },
  { tag: tags.comment, color: 'var(--code-comment)', fontStyle: 'italic' },
  { tag: [tags.number, tags.atom, tags.bool], color: 'var(--code-number)' },
  { tag: tags.punctuation, color: 'var(--t4)' },
]);

const theme = EditorView.theme(
  {
    '&': { color: 'var(--t1)', backgroundColor: 'transparent', fontSize: '12.5px', height: '100%' },
    '.cm-scroller': { fontFamily: 'var(--mono)', lineHeight: '20px' },
    '.cm-content': { caretColor: 'var(--t1)', padding: '10px 0' },
    '.cm-cursor, .cm-dropCursor': { borderLeftColor: 'var(--t1)', borderLeftWidth: '1.5px' },
    '&.cm-focused': { outline: 'none' },
    '&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection': {
      backgroundColor: 'var(--accent-selection) !important',
    },
    '.cm-gutters': { backgroundColor: 'var(--panel-card)', border: 'none', color: 'var(--code-gutter)' },
    '.cm-lineNumbers .cm-gutterElement': { padding: '0 10px 0 12px', minWidth: '32px' },
    '.cm-activeLine': { backgroundColor: 'var(--panel-hover)' },
    '.cm-activeLineGutter': { backgroundColor: 'transparent', color: 'var(--t3)' },
    '.cm-matchingBracket': { backgroundColor: 'var(--panel-line-strong)', outline: 'none' },
    '.cm-tooltip': {
      backgroundColor: 'var(--panel-raised2)',
      border: '1px solid var(--panel-line-strong)',
      borderRadius: '10px',
      boxShadow: 'var(--shadow-pop)',
      color: 'var(--t2)',
      fontFamily: 'var(--font)',
      overflow: 'hidden',
    },
    '.cm-tooltip.cm-tooltip-autocomplete > ul': { fontFamily: 'var(--font)', maxHeight: '240px' },
    '.cm-tooltip.cm-tooltip-autocomplete > ul > li': { padding: '5px 10px', lineHeight: '18px' },
    '.cm-tooltip-autocomplete ul li[aria-selected]': {
      backgroundColor: 'var(--accent-selection)',
      color: 'var(--t1)',
    },
    '.cm-completionLabel': { fontFamily: 'var(--mono)', fontSize: '12px', color: 'var(--t1)' },
    '.cm-completionDetail': {
      marginLeft: '10px',
      fontStyle: 'normal',
      color: 'var(--t3)',
      fontSize: '12px',
    },
    '.cm-completionInfo': { maxWidth: '320px', padding: '8px 10px', fontSize: '12px', lineHeight: '1.5' },
    '.cm-completionIcon': { display: 'none' },
    '.cm-hover': { padding: '8px 10px', maxWidth: '340px', fontSize: '12px', lineHeight: '1.5' },
    '.cm-hover b': { fontFamily: 'var(--mono)', color: 'var(--t1)', fontWeight: '500' },
    '.cm-diagnostic': { fontFamily: 'var(--font)', fontSize: '12px', padding: '6px 10px' },
    '.cm-diagnostic-error': { borderLeft: '2px solid var(--danger)', color: 'var(--danger-text)' },
    '.cm-diagnostic-warning': { borderLeft: '2px solid var(--reject)' },
    '.cm-lintRange-error': {
      backgroundImage: 'none',
      textDecoration: 'underline wavy var(--danger)',
      textUnderlineOffset: '3px',
    },
    '.cm-lint-marker': { width: '0.8em', height: '0.8em' },
    '.cm-gutter-lint': { width: '14px' },
    '.cm-hidden-value': {
      color: 'var(--temporary)',
      backgroundColor: 'var(--temporary-tint)',
      borderRadius: '3px',
      fontStyle: 'italic',
    },
    '.cm-panels': { backgroundColor: 'var(--panel-raised)', color: 'var(--t2)' },
  },
  { dark: true },
);

// --- hidden values

/**
 * The placeholders the kernel shows for hidden values over HTTP (`"(redacted)"` for a
 * password hash, `?(redacted)` for a rule set's URL query), marked so they read as what
 * they are: left as they are, they keep the real value when written back.
 */
const placeholderMarks = new MatchDecorator({
  regexp: /\(redacted\)/g,
  decoration: Decoration.mark({
    class: 'cm-hidden-value',
    attributes: {
      title: tr(
        '内核隐去的值：原样留着，写入时换回原来的值；改了用户名、规则集的 tag 或地址就要写真实的值',
        'Redacted by the core. Leave unchanged to restore the original value when saving. If you change the username, rule set tag or address, enter the actual value.',
        'Ядро скрыло значение. Оставьте как есть для восстановления при записи. При изменении имени пользователя, тега или адреса набора правил введите настоящее значение.',
      ),
    },
  }),
});
const placeholders = ViewPlugin.fromClass(
  class {
    decorations: DecorationSet;
    constructor(view: EditorView) {
      this.decorations = placeholderMarks.createDeco(view);
    }
    update(u: ViewUpdate) {
      this.decorations = placeholderMarks.updateDeco(u, this.decorations);
    }
  },
  { decorations: (v) => v.decorations },
);

// --- schema-driven help

export interface EditorContext {
  schema: () => SchemaIndex | null;
  /** Names that references take: nodes, groups and endpoints, rule sets, inbounds. */
  tags: () => { outbounds: string[]; ruleSets: string[]; inbounds: string[] };
}

/** Fields whose values name a node, group or endpoint, a rule set or an inbound. */
function referenceKind(path: Path): 'outbounds' | 'ruleSets' | 'inbounds' | null {
  const key = [...path].reverse().find((p) => typeof p === 'string');
  if (key === undefined) return null;
  if (['to', 'outbound', 'final', 'detour', 'default', 'download_detour', 'preferred_by'].includes(key))
    return 'outbounds';
  if (key === 'members' && typeof path.at(-1) === 'number') return 'outbounds';
  if (key === 'rule_set') return 'ruleSets';
  if (key === 'inbound') return 'inbounds';
  return null;
}

/** Puts a key in, with its quotes and the colon after it unless they are there already. */
function applyKey(name: string) {
  return (view: EditorView, _c: Completion, from: number, to: number) => {
    const doc = view.state.doc;
    const open = doc.sliceString(from - 1, from) === '"';
    const close = doc.sliceString(to, to + 1) === '"';
    const end = close ? to + 1 : to;
    const colon = /^\s*:/.test(doc.sliceString(end, end + 40));
    const insert = `${open ? '' : '"'}${name}"${colon ? '' : ': '}`;
    view.dispatch({ changes: { from, to: end, insert }, selection: { anchor: from + insert.length } });
  };
}

function completions(ctx: EditorContext) {
  return (context: CompletionContext): CompletionResult | null => {
    const schema = ctx.schema();
    if (!schema) return null;
    const text = context.state.doc.toString();
    const { root } = parse(text);
    const doc = toValue(root);
    const at = locate(root, context.pos);
    if (!at) return null;
    if (at.where === 'key') {
      const present = new Set(at.object?.props.map((p) => p.key));
      // Inside a quoted key being typed, or a bare word where a key goes.
      const typing = at.from < at.to;
      const closed = typing && at.to - at.from >= 2 && text[at.to - 1] === '"';
      const word = typing ? null : context.matchBefore(/"?[\w-]*/);
      if (!typing && !context.explicit && (!word || word.from === word.to)) return null;
      const current = typing ? text.slice(at.from + 1, closed ? at.to - 1 : at.to) : '';
      const fields = schema.fields(at.path, doc).filter((f) => !present.has(f.name) || f.name === current);
      const options: Completion[] = fields.map((f) => ({
        label: f.name,
        detail: f.required ? tr('必填', 'Required', 'Обязательно') : undefined,
        info: plain(f.description) || undefined,
        apply: applyKey(f.name),
        boost: f.required ? 1 : 0,
      }));
      const from = typing ? at.from + 1 : (word?.from ?? context.pos) + (word?.text.startsWith('"') ? 1 : 0);
      return { from, to: closed ? at.to - 1 : typing ? at.to : context.pos, options, validFor: /^[\w-]*$/ };
    }
    // A value: fixed choices from the schema, then names the field refers to.
    const titles: Record<string, string> = {};
    const values: Completion[] = schema.choices(at.path, doc, titles).map((v) => {
      const label = JSON.stringify(v);
      return { label, detail: titles[label], info: plain(schema.description(at.path, doc)) || undefined };
    });
    const ref = referenceKind(at.path);
    if (ref) {
      for (const t of ctx.tags()[ref])
        values.push({
          label: JSON.stringify(t),
          detail: {
            outbounds: tr('出口', 'Outbounds', 'Выходы'),
            ruleSets: WORDS.ruleSet,
            inbounds: tr('入站', 'Inbound', 'Вход'),
          }[ref],
        });
    }
    if (!values.length) return null;
    const node = at.node;
    const scalar = node && node.kind !== 'object' && node.kind !== 'array';
    const word = context.matchBefore(/"[^"]*|[\w-]+/);
    if (!scalar && !context.explicit && !word) return null;
    return {
      from: scalar ? node.from : (word?.from ?? context.pos),
      to: scalar ? node.to : context.pos,
      options: values,
      validFor: /^"?[^"]*"?$/,
    };
  };
}

function hover(ctx: EditorContext) {
  return hoverTooltip((view, pos) => {
    const schema = ctx.schema();
    if (!schema) return null;
    const text = view.state.doc.toString();
    const { root } = parse(text);
    const at = locate(root, pos);
    if (!at) return null;
    const doc = toValue(root);
    let path: Path;
    let from: number;
    let to: number;
    if (at.where === 'key') {
      if (at.from === at.to) return null;
      const key = text.slice(at.from + 1, at.to - 1);
      path = [...at.path, key];
      from = at.from;
      to = at.to;
    } else {
      if (!at.node) return null;
      path = at.path;
      from = at.node.from;
      to = at.node.to;
    }
    const description = schema.description(path, doc);
    if (!description) return null;
    const name = [...path].reverse().find((p) => typeof p === 'string') ?? '';
    return {
      pos: from,
      end: to,
      above: true,
      create: () => {
        const dom = document.createElement('div');
        dom.className = 'cm-hover';
        const b = document.createElement('b');
        b.textContent = String(name);
        dom.append(b, document.createElement('br'), plain(description));
        return { dom };
      },
    };
  });
}

export interface EditorHandle {
  view: EditorView;
  setText(text: string): void;
  setDiagnostics(list: Diagnostic[]): void;
  /** Puts the cursor at an offset and scrolls it into view. */
  reveal(offset: number): void;
  destroy(): void;
}

export function createEditor(
  parent: HTMLElement,
  text: string,
  ctx: EditorContext,
  onChange: (text: string) => void,
  label: string,
): EditorHandle {
  const view = new EditorView({
    parent,
    state: EditorState.create({
      doc: text,
      extensions: [
        EditorState.phrases.of({
          Completions: tr('补全建议', 'Completions', 'Варианты автодополнения'),
          Diagnostics: tr('诊断', 'Diagnostics', 'Диагностика'),
          'No diagnostics': tr('没有诊断信息', 'No diagnostics', 'Нет сообщений'),
          'Selection deleted': tr('已删除选中内容', 'Selection deleted', 'Выделенный текст удалён'),
          'Control character': tr('控制字符', 'Control character', 'Управляющий символ'),
          close: tr('关闭', 'Close', 'Закрыть'),
        }),
        lineNumbers(),
        highlightActiveLineGutter(),
        lintGutter(),
        history(),
        drawSelection(),
        indentOnInput(),
        bracketMatching(),
        closeBrackets(),
        highlightActiveLine(),
        indentUnit.of('  '),
        EditorView.lineWrapping,
        jsonc,
        syntaxHighlighting(highlight),
        placeholders,
        theme,
        autocompletion({ override: [completions(ctx)], icons: false }),
        hover(ctx),
        keymap.of([
          ...closeBracketsKeymap,
          ...defaultKeymap,
          ...historyKeymap,
          ...completionKeymap,
          indentWithTab,
        ]),
        EditorView.contentAttributes.of({ 'aria-label': label }),
        EditorView.updateListener.of((u) => {
          if (u.docChanged) onChange(u.state.doc.toString());
        }),
      ],
    }),
  });
  return {
    view,
    setText(next: string) {
      if (next === view.state.doc.toString()) return;
      view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: next } });
    },
    setDiagnostics(list: Diagnostic[]) {
      const max = view.state.doc.length;
      view.dispatch(
        setDiagnostics(
          view.state,
          list.map((d) => ({ ...d, from: Math.min(d.from, max), to: Math.min(Math.max(d.to, d.from), max) })),
        ),
      );
    },
    reveal(offset: number) {
      const pos = Math.min(offset, view.state.doc.length);
      view.dispatch({ selection: { anchor: pos }, effects: EditorView.scrollIntoView(pos, { y: 'center' }) });
      view.focus();
    },
    destroy: () => view.destroy(),
  };
}
