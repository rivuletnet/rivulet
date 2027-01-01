import { tr } from './locale';
// What the panel does with a conclusion: the page that shows what it is about, and what each
// button the kernel names does here. The kernel names the buttons; the actions are the panel's.
import type { Conclusion, ConclusionButton } from './api/schema.gen';
import type { AppState } from './stores/app.svelte';
import { router, type Page } from './stores/router.svelte';

export interface Target {
  page: Page;
  param?: string;
}

/** The group a node shows in on the nodes page: the conclusion's, else the first that has it. */
function groupOf(app: AppState, c: Conclusion): string | undefined {
  const name = c.object.name;
  if (c.args?.group) return c.args.group;
  const runtime = app.runtime?.groups ?? {};
  return (
    app.groups.find((g) => g.members.includes(name))?.name ??
    Object.keys(runtime).find((g) => runtime[g]?.members?.includes(name))
  );
}

/** Where what a conclusion is about opens; null where the panel has no page for it. */
export function conclusionTarget(app: AppState, c: Conclusion): Target | null {
  switch (c.object.kind) {
    case 'group':
      return { page: 'nodes', param: c.object.name };
    case 'node': {
      const group = groupOf(app, c);
      return { page: 'nodes', ...(group ? { param: group } : {}) };
    }
    case 'subscription':
    case 'rule_set':
      return { page: 'config' };
    case 'endpoint':
      return { page: 'tailscale' };
    default:
      return null;
  }
}

/** Does what a button says. */
export async function runButton(app: AppState, c: Conclusion, button: ConclusionButton): Promise<void> {
  switch (button) {
    case 'open_group': {
      const group = c.object.kind === 'group' ? c.object.name : groupOf(app, c);
      router.go('nodes', group ?? null);
      return;
    }
    case 'login':
      if (c.kind === 'captive_portal') {
        const portal = c.args?.portal;
        if (portal && /^https?:\/\//.test(portal)) window.open(portal, '_blank', 'noopener');
        return;
      }
      router.go('tailscale');
      return;
    case 'temporary_direct':
      await app.run(
        () => app.kernel.rpc.call('captive.bypass', {}),
        tr(
          '临时直连失败',
          'Could not switch to Direct temporarily',
          'Не удалось временно подключиться напрямую',
        ),
      );
      return;
    case 'restore_capture': {
      const way = c.args?.which === 'tun' ? 'tun' : 'system_proxy';
      await app.run(
        () => app.setCapture(way, true),
        tr('恢复接管失败', 'Could not restore traffic capture', 'Не удалось восстановить перехват трафика'),
      );
      return;
    }
    case 'open_rule_set':
    case 'open_subscription':
    case 'open_change':
      router.go('config');
      return;
    case 'retry_managed':
      await app.run(
        () => app.updateManaged(),
        tr('重试失败', 'Retry failed', 'Повторная попытка не удалась'),
      );
      return;
  }
}
