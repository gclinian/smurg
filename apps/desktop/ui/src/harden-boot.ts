// Imported FIRST by main.tsx, before any other module of the page runs: `Object.prototype` is frozen for the whole
// page (harden.ts explains why and how). It replaces Tauri's `freezePrototype` setting, which stays off in
// apps/desktop/src-tauri/tauri.conf.json because its plain freeze stops xterm.js and Monaco from starting.
import { freezeWithOverrides } from './harden.ts';

freezeWithOverrides(Object.prototype);
