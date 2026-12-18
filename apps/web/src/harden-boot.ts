// Imported FIRST by main.tsx, before any other module of the page runs: `Object.prototype` is frozen for the whole
// page (harden.ts explains why and how). A plain freeze would stop xterm.js and Monaco from starting.
import { freezeWithOverrides } from './harden.ts';

freezeWithOverrides(Object.prototype);
