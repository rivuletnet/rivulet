import { flushSync, mount, unmount } from 'svelte';
import { afterEach, describe, expect, it } from 'vitest';
import type { AppState } from '../stores/app.svelte';
import { appContext } from '../stores/context';
import TrafficCard, { RANGE_KEY } from './TrafficCard.svelte';

const app = {
  now: 0,
  traffic: [],
  today: { down: 0, up: 0 },
  trafficFor: () => [],
  peakFor: () => ({ down: 0, up: 0 }),
} as unknown as AppState;

function render() {
  const target = document.createElement('div');
  document.body.appendChild(target);
  const c = mount(TrafficCard, { target, context: appContext(app) });
  flushSync();
  return { target, c };
}

const checked = (el: HTMLElement) =>
  el.querySelector('[role="radio"][aria-checked="true"]')?.textContent?.trim();

afterEach(() => {
  document.body.innerHTML = '';
  localStorage.clear();
});

describe('TrafficCard', () => {
  it('keeps the range for the next time the page is shown', () => {
    const first = render();
    expect(checked(first.target)).toBe('1 分钟');
    const day = [...first.target.querySelectorAll<HTMLElement>('[role="radio"]')].find(
      (b) => b.textContent?.trim() === '今天',
    );
    day?.click();
    flushSync();
    expect(localStorage.getItem(RANGE_KEY)).toBe('day');
    void unmount(first.c);
    // Shown again, as after leaving the page or reloading the panel.
    const again = render();
    expect(checked(again.target)).toBe('今天');
    void unmount(again.c);
  });
});
