// Bytes on the local API are standard base64 strings with padding (DESIGN.md section 11, `Base64Bytes`).
// `Uint8Array.fromBase64` / `toBase64` are used where the engine has them; atob/btoa otherwise.

interface Base64Uint8ArrayConstructor {
  fromBase64?: (text: string) => Uint8Array;
}
interface Base64Uint8Array {
  toBase64?: () => string;
}

export function fromBase64(text: string): Uint8Array {
  const native = (Uint8Array as unknown as Base64Uint8ArrayConstructor).fromBase64;
  if (native) return native(text);
  const binary = atob(text);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) out[i] = binary.charCodeAt(i);
  return out;
}

export function toBase64(bytes: Uint8Array): string {
  const native = (bytes as unknown as Base64Uint8Array).toBase64;
  if (native) return native.call(bytes);
  let binary = '';
  const CHUNK = 0x8000;
  for (let i = 0; i < bytes.length; i += CHUNK) binary += String.fromCharCode(...bytes.subarray(i, i + CHUNK));
  return btoa(binary);
}

const encoder = new TextEncoder();
const decoder = new TextDecoder();

export function textToBase64(text: string): string {
  return toBase64(encoder.encode(text));
}

export function base64ToText(text: string): string {
  return decoder.decode(fromBase64(text));
}

export function utf8(text: string): Uint8Array {
  return encoder.encode(text);
}
