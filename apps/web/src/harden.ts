/**
 * Freezing a prototype without breaking the code that inherits from it.
 *
 * Why freeze: text from other people reaches this page (terminal output, file names, mail, session titles). If a
 * mistake anywhere in the page let such text add or change a property on `Object.prototype`, every object in the page
 * would inherit it (prototype pollution). A frozen `Object.prototype` cannot be changed, so that class of mistake
 * cannot be used.
 *
 * Why not a plain `Object.freeze(Object.prototype)` (which is what Tauri's `freezePrototype` setting does): in
 * JavaScript, assigning `x.toString = f` to an object that only INHERITS `toString` fails when the inherited property
 * is read-only, and a frozen prototype makes all of its properties read-only. xterm.js and Monaco both make such
 * assignments, and with the plain freeze they throw while starting.
 *
 * What this does instead: before freezing, every plain value property of the prototype is replaced by a getter and a
 * setter. The getter returns the original value. The setter runs when code assigns to the name on an object that
 * inherits it, and creates the object's OWN property, exactly what the assignment would have done on an unfrozen
 * prototype. The prototype itself still cannot be changed: assigning on the prototype itself throws, and after the
 * freeze nothing can be added, removed or redefined.
 */
export function freezeWithOverrides(proto: object): void {
  if (Object.isFrozen(proto)) return;
  for (const key of Reflect.ownKeys(proto)) {
    const desc = Reflect.getOwnPropertyDescriptor(proto, key);
    // Properties that already are a getter/setter pair (`__proto__`) keep working as they are once frozen; a property
    // that cannot be redefined is left alone (freezing then makes it read-only, as a plain freeze would).
    if (!desc || !('value' in desc) || !desc.configurable) continue;
    const value: unknown = desc.value;
    Object.defineProperty(proto, key, {
      get() {
        return value;
      },
      set(this: unknown, next: unknown) {
        if (this === proto) throw new TypeError(`Cannot change ${String(key)} of a frozen prototype`);
        // Throws a TypeError for a primitive or a non-extensible object, as the plain assignment does in strict mode.
        Object.defineProperty(this as object, key, { value: next, writable: true, enumerable: true, configurable: true });
      },
      enumerable: desc.enumerable ?? false,
      configurable: false,
    });
  }
  Object.freeze(proto);
}
