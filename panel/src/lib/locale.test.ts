import { afterEach, expect, it, vi } from 'vitest';
import { resolveLanguage } from './locale';

afterEach(() => {
  vi.unstubAllGlobals();
  localStorage.clear();
  vi.resetModules();
});

it('uses the first supported language, including Traditional Chinese tags, unless overridden', () => {
  expect(resolveLanguage('system', ['fr', 'zh-Hant-TW', 'ru'])).toBe('zh');
  expect(resolveLanguage('system', ['de', 'RU-KZ', 'en-GB'])).toBe('ru');
  expect(resolveLanguage('system', ['en-CA', 'zh-CN'])).toBe('en');
  expect(resolveLanguage('system', ['ja'])).toBe('en');
  expect(resolveLanguage('en', ['zh'])).toBe('en');
});

it('localizes quantities without interpreting the inserted data', async () => {
  vi.resetModules();
  localStorage.setItem('rivulet.language', 'ru');
  const { plural, manual, tr } = await import('./locale');
  const { ago, speed, ms } = await import('./format');
  expect(manual).toBe('https://rivuletnet.github.io/rivulet/ru/');
  expect(tr('名 $1', 'Name $1', 'Имя $1', '名字 $1 $2')).toBe('Имя 名字 $1 $2');
  expect(
    [1, 2, 5, 11, 21].map((n) => plural(n, '个节点', ['node', 'nodes'], ['узел', 'узла', 'узлов'])),
  ).toEqual(['1 узел', '2 узла', '5 узлов', '11 узлов', '21 узел']);
  expect(speed(1234)).toBe('1,23 КБ/с');
  expect(ms(2.3)).toBe('2,3 мс');
  expect(ago(0, 120000)).toBe('2 минуты назад');
});

it.each([
  ['zh', '变慢', '连不上', '打不开'],
  ['en', 'Slow', 'Unreachable', 'Unavailable'],
  ['ru', 'Медленно', 'Нет связи', 'Недоступен'],
] as const)('uses standalone problem states for %s', async (choice, slow, node, site) => {
  vi.resetModules();
  localStorage.setItem('rivulet.language', choice);
  const { said } = await import('./insight/problems');
  expect([said('slow', 'exit'), said('failing', 'exit'), said('failing', 'site')]).toEqual([
    slow,
    node,
    site,
  ]);
});

it('keeps the current tab usable when both storage operations are denied', async () => {
  vi.resetModules();
  const denied = () => {
    throw new DOMException('Access denied', 'SecurityError');
  };
  vi.stubGlobal('localStorage', { getItem: denied, setItem: denied });
  vi.stubGlobal('navigator', { languages: ['pt', 'en-GB'] });
  const reload = vi.fn();
  vi.stubGlobal('location', { reload });
  vi.stubGlobal('history', {
    state: { panelIndex: 2 },
    replaceState(this: { state: unknown }, state: unknown) {
      this.state = state;
    },
  });
  const { language, chooseLanguage, manual } = await import('./locale');
  expect(language).toBe('en');
  expect(manual).toBe('https://rivuletnet.github.io/rivulet/en/');
  chooseLanguage('ru');
  expect(reload).toHaveBeenCalled();
  expect(history.state.panelIndex).toBe(2);
  vi.resetModules();
  expect((await import('./locale')).language).toBe('ru');
});

it('retains a tab-only choice when navigating to a new route and reloading', async () => {
  vi.resetModules();
  const initial = { url: location.href, state: history.state };
  try {
    history.replaceState({ panelLanguage: 'ru', panelIndex: 2 }, '', '#/overview');
    const { router } = await import('./stores/router.svelte');
    router.go('nodes');
    await vi.waitFor(() => expect(router.page).toBe('nodes'));
    expect(history.state).toMatchObject({ panelLanguage: 'ru', panelIndex: 3 });
    vi.resetModules();
    expect((await import('./locale')).language).toBe('ru');
  } finally {
    history.replaceState(initial.state, '', initial.url);
  }
});

it.each([
  ['zh', '节点', '直连', '强制使用可靠流', '只用 IP 包'],
  ['en', 'Node', 'Direct', 'Require reliable streams', 'IP packets only'],
  ['ru', 'Узел', 'Напрямую', 'Требовать надёжные потоки', 'Только IP-пакеты'],
] as const)(
  'selects shared terms and schema options for %s without changing the submitted values',
  async (choice, node, direct, reliable, packets) => {
    vi.resetModules();
    localStorage.setItem('rivulet.language', choice);
    const { WORDS } = await import('./words');
    expect([WORDS.node, WORDS.direct]).toEqual([node, direct]);
    const { loadSchemaText, schemaText } = await import('./schema');
    await loadSchemaText();
    const { Catalog } = await import('./catalog');
    const { default: schema } = await import('../../../crates/config/schema/config.json');
    const catalog = new Catalog(schema);
    expect(catalog.label('direct')).toBe(direct);
    expect(schemaText('名字 (custom)')).toBe('名字 (custom)');
    const field = catalog.spec('tsubasa')?.fields.get('streams');
    if (!field || !catalog.index) throw Error('missing streams');
    expect(field.title).toBe('Streams');
    expect(field.description).toContain('UDP');
    expect(/[\p{Script=Han}]/u.test(field.description)).toBe(choice === 'zh');
    const titles: Record<string, string> = {};
    const doc = { nodes: [{ type: 'tsubasa' }] };
    expect(catalog.index.choices(['nodes', 0, 'streams'], doc, titles)).toContain(false);
    expect(titles).toEqual({ true: reliable, false: packets });
    const { mount, unmount, flushSync } = await import('svelte');
    const { default: SchemaField } = await import('./components/SchemaField.svelte');
    const target = document.createElement('div');
    const onchange = vi.fn();
    const component = mount(SchemaField, {
      target,
      props: { field, index: catalog.index, value: undefined, onchange },
    });
    flushSync();
    const control = target.querySelector('select');
    if (!control) throw Error('missing streams selector');
    expect([...control.options].slice(-2).map((o) => [o.value, o.textContent.trim()])).toEqual([
      ['true', reliable],
      ['false', packets],
    ]);
    for (const value of ['true', 'false', '']) {
      control.value = value;
      control.dispatchEvent(new Event('change', { bubbles: true }));
    }
    expect(onchange.mock.calls).toEqual([[true], [false], [undefined]]);
    await unmount(component);
  },
);
