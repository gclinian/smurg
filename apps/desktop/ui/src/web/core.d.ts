// The web app's core (crates/smurg-web, src/wasm.rs), built by scripts/build-web-core.mjs. vite.config.ts points this
// name at the built file in the web build and at core-stub.ts everywhere else.
declare module 'smurg-web-core' {
  /** What the page is to do: a word and its values (crates/smurg-web/src/node.rs `Out`). */
  export type CoreOut =
    | ['open', number, string]
    | ['close', number]
    | ['text', number, string]
    | ['binary', number, Uint8Array]
    | ['http', number, string, string, string | null]
    | ['line', string]
    | ['save', string]
    | ['logged-out']
    | ['replaced'];

  export class WebNode {
    constructor(relay: string, userId: string, name: string, email: string, saved: string | undefined, now: number);
    machineId(): string;
    tick(now: number): CoreOut[];
    wake(now: number): CoreOut[];
    line(now: number, line: string): CoreOut[];
    closed(now: number, sock: number): CoreOut[];
    text(now: number, sock: number, text: string): CoreOut[];
    binary(now: number, sock: number, data: Uint8Array): CoreOut[];
    http(now: number, id: number, status: number, body: string): CoreOut[];
  }
  /** Loads the WebAssembly. */
  export default function init(): Promise<unknown>;
}
