// The one state primitive: a value, a setter and subscribers. React reads it with useStore (useSyncExternalStore);
// a selector must return a stable value for an unchanged state (a field, a primitive, a memoized derivation).
import { useCallback, useSyncExternalStore } from 'react';

export interface Store<T> {
  get(): T;
  set(next: T | ((previous: T) => T)): void;
  subscribe(listener: () => void): () => void;
}

export function createStore<T>(initial: T): Store<T> {
  let value = initial;
  const listeners = new Set<() => void>();
  return {
    get: () => value,
    set(next) {
      const resolved = typeof next === 'function' ? (next as (previous: T) => T)(value) : next;
      if (Object.is(resolved, value)) return;
      value = resolved;
      for (const listener of [...listeners]) listener();
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
}

export function useStore<T>(store: Store<T>): T;
export function useStore<T, S>(store: Store<T>, select: (value: T) => S): S;
export function useStore<T, S>(store: Store<T>, select?: (value: T) => S): T | S {
  const get = useCallback(() => (select ? select(store.get()) : store.get()), [store, select]);
  return useSyncExternalStore(store.subscribe, get, get);
}

/** Memoizes a derivation on the identity of its input (for selectors that build arrays or objects). */
export function memo<A, R>(derive: (input: A) => R): (input: A) => R {
  let last: { input: A; output: R } | null = null;
  return (input) => {
    if (last && Object.is(last.input, input)) return last.output;
    const output = derive(input);
    last = { input, output };
    return output;
  };
}
