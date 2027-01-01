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
