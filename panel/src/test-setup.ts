// jsdom lacks ResizeObserver, which `bind:clientWidth` uses.
class ResizeObserverStub {
  observe(): void {}
  unobserve(): void {}
  disconnect(): void {}
}
globalThis.ResizeObserver ??= ResizeObserverStub as unknown as typeof ResizeObserver;

// Existing fixtures assert the Chinese copy. Locale tests override the browser's preferences.
Object.defineProperty(navigator, 'languages', { configurable: true, value: ['zh-CN'] });
