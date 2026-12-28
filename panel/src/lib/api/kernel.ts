// What the pages talk to: the control protocol, its methods and events.
import { RpcClient, type RpcOptions } from './rpc';

export interface Kernel {
  readonly rpc: RpcClient;
}

export function createKernel(options: RpcOptions): Kernel {
  return { rpc: new RpcClient(options) };
}
