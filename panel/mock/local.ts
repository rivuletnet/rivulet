// The mock kernel without a connection in between, for tests.
import type { Kernel } from '../src/lib/api/kernel.ts';
import { RpcClient, type ConnectionStatus } from '../src/lib/api/rpc.ts';
import type { Update } from '../src/lib/api/schema.gen.ts';
import type { MockKernel } from './kernel.ts';

export function localKernel(mock: MockKernel): Kernel {
  const opened = new Set<() => void>();
  let off = () => {};
  const listen =
    <F>(to: Set<F>) =>
    (f: F) => {
      to.add(f);
      return () => to.delete(f);
    };
  const statuses = new Set<(s: ConnectionStatus) => void>();
  const updates = new Set<(u: Update) => void>();
  const rpc = {
    attempts: 0,
    call: async (method: never, params: never) => structuredClone(await mock.handle(method, params, 'admin')),
    config: RpcClient.prototype.config,
    state: RpcClient.prototype.state,
    onStatus: listen(statuses),
    onOpen: listen(opened),
    onEvent: listen(updates),
    start: () => {
      off = mock.onEvent((event) => updates.forEach((f) => f({ event })));
      statuses.forEach((f) => f('open'));
      opened.forEach((f) => f());
    },
    stop: () => off(),
  };
  return { rpc: rpc as unknown as Kernel['rpc'] };
}
