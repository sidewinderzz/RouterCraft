// Reads a zip in the browser: stored and deflated files, which is what every ordinary zip holds.
// What comes out drives a machine, so each file is checked against its checksum and anything
// that doesn't add up is an error, never half a file.
// Pure (no React, no backend) so tests can run it under plain Node.

export type ZipFile = { name: string; bytes: Uint8Array };

const MAX_FILES = 5000;
const MAX_BYTES = 300 * 1024 * 1024;
const UNPACK = "Unpack the zip and open the files in it instead.";

let table: Uint32Array | null = null;
/** The CRC-32 that zips use. */
export function crc32(b: Uint8Array): number {
  if (!table) {
    table = new Uint32Array(256);
    for (let n = 0; n < 256; n++) {
      let c = n;
      for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
      table[n] = c;
    }
  }
  let c = 0xffffffff;
  for (let i = 0; i < b.length; i++) c = table[(c ^ b[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

/** File names are UTF-8 in newer zips and whatever the old PC used in others. */
function nameOf(raw: Uint8Array): string {
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(raw);
  } catch {
    return new TextDecoder("windows-1252").decode(raw);
  }
}

/** Inflates to exactly `size` bytes, and stops as soon as more come out than the zip says. */
async function inflate(raw: Uint8Array, size: number): Promise<Uint8Array | null> {
  const out = new Uint8Array(size);
  let at = 0;
  const reader = new Blob([raw as Uint8Array<ArrayBuffer>]).stream().pipeThrough(new DecompressionStream("deflate-raw")).getReader();
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    if (at + value.length > size) {
      reader.cancel().catch(() => {});
      return null;
    }
    out.set(value, at);
    at += value.length;
  }
  return at === size ? out : null;
}

/** The files of a zip, in the archive's order. Throws an Error that says what is wrong with it. */
export async function unzip(bytes: Uint8Array): Promise<ZipFile[]> {
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  // End of central directory: last 22+ bytes, signature 0x06054b50.
  let eocd = -1;
  for (let i = bytes.length - 22; i >= Math.max(0, bytes.length - 22 - 65535); i--) {
    if (dv.getUint32(i, true) === 0x06054b50) {
      eocd = i;
      break;
    }
  }
  if (eocd < 0) throw new Error("This isn't a zip file, or it is cut off.");
  const count = dv.getUint16(eocd + 10, true);
  let p = dv.getUint32(eocd + 16, true);
  if (count === 0xffff || p === 0xffffffff) throw new Error(`This zip is of a kind for very large files that RouterCraft can't read. ${UNPACK}`);
  if (count > MAX_FILES) throw new Error(`This zip has ${count} files in it. RouterCraft opens zips with up to ${MAX_FILES}.`);
  const damaged = new Error("This zip is damaged. Copy or download it again.");

  type Entry = { name: string; method: number; crc: number; csize: number; size: number; local: number };
  const entries: Entry[] = [];
  let total = 0;
  for (let k = 0; k < count; k++) {
    if (p + 46 > bytes.length || dv.getUint32(p, true) !== 0x02014b50) throw damaged;
    const flags = dv.getUint16(p + 8, true);
    const e: Entry = {
      method: dv.getUint16(p + 10, true),
      crc: dv.getUint32(p + 16, true),
      csize: dv.getUint32(p + 20, true),
      size: dv.getUint32(p + 24, true),
      local: dv.getUint32(p + 42, true),
      name: nameOf(bytes.subarray(p + 46, p + 46 + dv.getUint16(p + 28, true))),
    };
    p += 46 + dv.getUint16(p + 28, true) + dv.getUint16(p + 30, true) + dv.getUint16(p + 32, true);
    if (e.name.endsWith("/")) continue;
    if (flags & 1) throw new Error(`${e.name}: this zip has a password. ${UNPACK}`);
    if (e.csize === 0xffffffff || e.size === 0xffffffff || e.local === 0xffffffff) throw new Error(`This zip is of a kind for very large files that RouterCraft can't read. ${UNPACK}`);
    if (e.method !== 0 && e.method !== 8) throw new Error(`${e.name}: this zip is packed in a way RouterCraft can't read. ${UNPACK}`);
    total += e.size;
    if (total > MAX_BYTES) throw new Error(`This zip unpacks to more than ${MAX_BYTES / 1024 / 1024} MB. ${UNPACK}`);
    entries.push(e);
  }

  const out: ZipFile[] = [];
  for (const e of entries) {
    if (e.local + 30 > bytes.length || dv.getUint32(e.local, true) !== 0x04034b50) throw damaged;
    const start = e.local + 30 + dv.getUint16(e.local + 26, true) + dv.getUint16(e.local + 28, true);
    if (start + e.csize > bytes.length) throw damaged;
    const raw = bytes.subarray(start, start + e.csize);
    // A broken stream makes the browser's inflater throw.
    const data = e.method === 0 ? (e.csize === e.size ? raw : null) : await inflate(raw, e.size).catch(() => null);
    if (!data || crc32(data) !== e.crc) throw new Error(`${e.name} is damaged in this zip. Copy or download the zip again.`);
    out.push({ name: e.name, bytes: data });
  }
  return out;
}
