import { beforeEach, describe, expect, it } from 'vitest';
import { joinFromAddress, keepJoin, takeJoin } from './links.ts';

const RELAY = 'https://relay.example';
const WS = 'ws_kUCT0YzyckL9Xi0GdrQmYQ';

describe('the addresses that bring a person to a workspace', () => {
  beforeEach(() => {
    sessionStorage.clear();
    window.history.replaceState(null, '', '/');
  });

  it('takes a code, an invite link and a bare id', () => {
    expect(joinFromAddress('https://web.example/?code=BCDF-GHJK', RELAY)).toBe('BCDF-GHJK');
    expect(joinFromAddress(`https://web.example/join/${WS}#k=a&s=b`, RELAY)).toBe(`${RELAY}/join/${WS}#k=a&s=b`);
    expect(joinFromAddress(`https://web.example/join/${WS}`, RELAY)).toBe(WS);
  });

  it('takes nothing else', () => {
    for (const path of ['/', '/?code=', '/?code=a%20b', '/?code=%3Cscript%3E', '/join/x#k=a&s=b', `/join/${WS}/more#k=a`]) {
      expect(joinFromAddress(`https://web.example${path}`, RELAY)).toBeNull();
    }
  });

  it('leaves no secret in the address bar and gives the workspace once', () => {
    window.history.replaceState(null, '', `/join/${WS}?relay=x#k=a&s=b`);
    keepJoin(RELAY);
    expect(window.location.pathname + window.location.search + window.location.hash).toBe('/?relay=x');
    expect(takeJoin()).toBe(`${RELAY}/join/${WS}#k=a&s=b`);
    expect(takeJoin()).toBeNull();
  });
});
