import { describe, expect, it } from 'vitest';
import { modes } from './config-model';

describe('modes', () => {
  // Rules usually mention only the modes they special-case; the default
  // `rule` mode must stay on offer after switching to one of them.
  const config = {
    rules: [
      { mode: ['direct'], to: 'direct' },
      { all: [{ not: { mode: ['global'] } }], domain_suffix: ['cn'], to: 'direct' },
    ],
  };

  it('keeps the default mode after switching away from it', () => {
    expect(modes(config, 'global')).toEqual(['rule', 'global', 'direct']);
  });

  it('lists the default mode with no rule mentioning any mode', () => {
    expect(modes({ rules: [] }, 'rule')).toEqual(['rule']);
  });
});
