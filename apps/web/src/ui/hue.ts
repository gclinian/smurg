// A colour of its own for each workspace and each person, so that they are told apart at a glance: one of eight
// hues (styles/components.css, `.hue-0` to `.hue-7`), always the same one for the same id.

export const HUES = 8;

/** The hue of an id: a number from 0 to HUES - 1 (FNV-1a over its characters). */
export function hueOf(id: string): number {
  let hash = 0x811c9dc5;
  for (let i = 0; i < id.length; i++) {
    hash ^= id.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193);
  }
  // Mixed once more, so that ids that differ in one character do not land on neighbouring hues.
  hash ^= hash >>> 16;
  hash = Math.imul(hash, 0x85ebca6b);
  hash ^= hash >>> 13;
  return (hash >>> 0) % HUES;
}

/** The class that gives an element the hue of an id. */
export function hueClass(id: string): string {
  return `hue-${hueOf(id)}`;
}

/** The letter shown on a coloured chip: the first of a name, in capitals. */
export function initialOf(name: string): string {
  return ([...name.trim()][0] ?? '?').toUpperCase();
}
