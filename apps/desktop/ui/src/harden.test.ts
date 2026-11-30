import { describe, expect, it } from 'vitest';
import { freezeWithOverrides } from './harden.ts';

/** A stand-in for `Object.prototype`: the real one is frozen only in the running page (harden-boot.ts). */
function makeProto(): { toString: () => string; label: string } {
  return {
    toString() {
      return 'from the prototype';
    },
    label: 'inherited',
  };
}

describe('freezeWithOverrides', () => {
  it('freezes the prototype: nothing can be added, changed or removed', () => {
    const proto = makeProto();
    freezeWithOverrides(proto);
    expect(Object.isFrozen(proto)).toBe(true);
    expect(() => {
      (proto as Record<string, unknown>).polluted = true;
    }).toThrow(TypeError);
    expect(() => {
      proto.label = 'changed';
    }).toThrow(TypeError);
    expect(() => {
      delete (proto as Partial<typeof proto>).label;
    }).toThrow(TypeError);
    expect(() => Object.defineProperty(proto, 'label', { value: 'redefined' })).toThrow(TypeError);
    expect(proto.label).toBe('inherited');
    expect('polluted' in proto).toBe(false);
  });

  it('lets an inheriting object take its own value for an inherited name', () => {
    const proto = makeProto();
    freezeWithOverrides(proto);
    const child = Object.create(proto) as typeof proto;
    const other = Object.create(proto) as typeof proto;
    child.toString = () => 'my own';
    child.label = 'mine';
    expect(child.toString()).toBe('my own');
    expect(child.label).toBe('mine');
    // An ordinary own property, as a plain assignment makes it.
    expect(Object.getOwnPropertyDescriptor(child, 'label')).toEqual({ value: 'mine', writable: true, enumerable: true, configurable: true });
    // A second assignment goes to the own property.
    child.label = 'mine again';
    expect(child.label).toBe('mine again');
    // Nothing leaked to the prototype or to another object that inherits from it.
    expect(other.label).toBe('inherited');
    expect(other.toString()).toBe('from the prototype');
    expect(proto.label).toBe('inherited');
  });

  it('keeps the plain-freeze failure for a non-extensible object and is harmless when repeated', () => {
    const proto = makeProto();
    freezeWithOverrides(proto);
    freezeWithOverrides(proto);
    const sealed = Object.preventExtensions(Object.create(proto) as typeof proto);
    expect(() => {
      sealed.label = 'no';
    }).toThrow(TypeError);
    expect(sealed.label).toBe('inherited');
  });

  it('leaves getter and setter properties as they are', () => {
    let stored = 1;
    const proto = Object.defineProperty({}, 'n', {
      get: () => stored,
      set: (v: number) => {
        stored = v;
      },
      configurable: true,
    }) as { n: number };
    freezeWithOverrides(proto);
    const child = Object.create(proto) as { n: number };
    child.n = 5;
    expect(stored).toBe(5);
    expect(Object.hasOwn(child, 'n')).toBe(false);
  });
});
