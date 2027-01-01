import { flushSync, mount, tick, unmount } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MockKernel } from '../../../mock/kernel';
import { localKernel } from '../../../mock/local';
import type { Level } from '../api/schema.gen';
import { AppState } from '../stores/app.svelte';
import { appContext } from '../stores/context';
import { router } from '../stores/router.svelte';
import { ui } from '../stores/ui.svelte';
import Insight from './Insight.svelte';

let stop: (() => void) | null = null;
afterEach(() => {
  stop?.();
  document.body.innerHTML = '';
});

async function settle() {
  for (let i = 0; i < 6; i++) {
    await new Promise((done) => setTimeout(done, 5));
    await tick();
    flushSync();
  }
}

async function open(param: string | null, { phone = false, level = 'destructive' as Level } = {}) {
  window.scrollTo = vi.fn();
  window.scrollBy = vi.fn();
  ui.phone = phone;
  const app = new AppState(localKernel(new MockKernel({ connections: 200 })));
  app.start({ username: 'x', level });
  router.go('insight', param);
  await settle();
  const page = mount(Insight, { target: document.body, context: appContext(app) });
  stop = () => {
    void unmount(page);
    app.stop();
  };
  await settle();
  return app;
}
const text = () => document.body.textContent.replace(/\s+/g, ' ');
const buttons = (label: RegExp) =>
  [...document.querySelectorAll('button')].filter((b) => label.test(b.textContent.trim()));

describe.each([false, true])('insight, on a phone: %s', (phone) => {
  it('lists connections, and only some of them are in the page', async () => {
    const app = await open(null, { phone });
    const rows = document.querySelectorAll('[role=listitem]').length;
    expect(app.insight.links.rows.length).toBeGreaterThan(100);
    expect(rows).toBeGreaterThan(5);
    expect(rows).toBeLessThan(60);
  });

  it('tells of a problem, with the names sites go by', async () => {
    await open('problem/1', { phone });
    expect(text()).toContain('慢在 东京 01');
    expect(text()).toContain('YouTube');
    expect(text()).not.toContain('youtube.com');
  });

  it('returns to discoveries when leaving a problem and its chart', async () => {
    await open('problem/1', { phone });
    expect(text()).toContain('慢在 东京 01');
    router.go('insight', 'discoveries');
    await settle();
    expect(text()).toContain('流量最多的网站');
  });

  it('offers a slow site another node', async () => {
    await open('site/github.com', { phone });
    expect(text()).toContain('换到 香港 01');
    const actions = buttons(/^(测一下|只换|换整个)/);
    expect(actions).toHaveLength(3);
    expect(actions.every((b) => !b.disabled)).toBe(true);
  });

  it('shows a read-only account the same, and lets it change nothing', async () => {
    await open('site/github.com', { phone, level: 'read_only' });
    expect(text()).toContain('换到 香港 01');
    const actions = buttons(/^(测一下|只换|换整个)/);
    expect(actions).toHaveLength(3);
    expect(actions.every((b) => b.disabled)).toBe(true);
  });

  it('goes back to the others when a problem is gone', async () => {
    await open('problem/999', { phone });
    expect(router.param).toBe(phone ? 'problems' : 'discoveries');
  });
});

it('knows an app by its first letter, and one nobody knows by a sign', async () => {
  await open(null);
  const plate = (name: string) => {
    const row = [...document.querySelectorAll('button')].find(
      (b) => b.querySelector('.icon') && b.querySelector('.ellipsis')?.textContent === name,
    );
    return row?.querySelector('.icon');
  };
  expect(plate('Safari')?.textContent.trim()).toBe('S');
  expect(plate('终端')?.textContent.trim()).toBe('终');
  expect(plate('未知进程')?.textContent.trim()).toBe('');
  expect(plate('未知进程')?.querySelector('svg')).toBeTruthy();
});
