// Stands in for the web app's core where it is not built (the desktop app, the tests).
export class WebNode {
  constructor() {
    throw new Error('the web core is only in the web build (vite --mode web)');
  }
}
export default async function init(): Promise<void> {}
