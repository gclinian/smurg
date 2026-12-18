import { describe, expect, it } from 'vitest';
import { HUES, hueClass, hueOf, initialOf } from './hue.ts';

describe('the hue of an id', () => {
  it('is the same for the same id, and within the eight hues', () => {
    for (const id of ['ws_Q2hlY2tvdXRBcHBEZW1vMQ', 'u_mei', '', '工作區']) {
      expect(hueOf(id)).toBe(hueOf(id));
      expect(hueOf(id)).toBeGreaterThanOrEqual(0);
      expect(hueOf(id)).toBeLessThan(HUES);
    }
    expect(hueClass('u_mei')).toBe(`hue-${hueOf('u_mei')}`);
  });

  it('spreads ids over the hues', () => {
    const seen = new Set(Array.from({ length: 64 }, (_, i) => hueOf(`ws_${i}`)));
    expect(seen.size).toBe(HUES);
  });

  it('the letter of a chip is the first of the name, also of a Chinese one', () => {
    expect(initialOf(' checkout-app')).toBe('C');
    expect(initialOf('結帳')).toBe('結');
    expect(initialOf('')).toBe('?');
  });
});
